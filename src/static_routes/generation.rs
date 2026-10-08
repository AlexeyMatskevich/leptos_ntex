//! The generation task behind one static work.

use futures::{
    StreamExt,
    future::{Either, select},
};
use leptos::context::use_context;
use leptos_router::static_routes::RegenerationFn;
use or_poisoned::OrPoisoned;

use super::work::{Begin, Closed, TaskSeat};
use super::{
    Permit, RenderTemplate, RenderedRoute, StaticOutcome, StaticResult, StaticRoutePolicy,
    was_error_status, write_static_route_managed,
};
use crate::owner::{OwnerCleanup, ScopedWork};
use crate::response::ResponseOptions;

type Subscriptions = futures::stream::SelectAll<ScopedWork<dyn futures::Stream<Item = ()>>>;

/// The generation task behind one static work: it renders while the work
/// wants a render, publishes the render or returns it inline, and installs
/// the regeneration subscriptions after its first render. The work decides
/// when a render begins and when the work ends.
pub(super) struct Generation {
    // Fields drop in declaration order: subscription streams may read their
    // Owner in Drop, and the seat ends the work after everything else.
    streams: Subscriptions,
    subscription_owner: Option<OwnerCleanup>,
    subscription_permit: Option<Permit>,
    template: RenderTemplate,
    regenerate: Vec<RegenerationFn>,
    policy: Option<StaticRoutePolicy>,
    first: bool,
    seat: TaskSeat,
}

impl Generation {
    pub(super) fn new(
        seat: TaskSeat,
        policy: Option<StaticRoutePolicy>,
        regenerate: Vec<RegenerationFn>,
        template: RenderTemplate,
    ) -> Self {
        Self {
            streams: Subscriptions::new(),
            subscription_owner: None,
            subscription_permit: None,
            template,
            regenerate,
            policy,
            first: true,
            seat,
        }
    }

    /// Runs until the work ends.
    pub(super) async fn run(mut self) -> Closed {
        match self.drive().await {
            Err(closed) => closed,
            Ok(never) => match never {},
        }
    }

    async fn drive(&mut self) -> Result<std::convert::Infallible, Closed> {
        self.subscription_permit = match self
            .policy
            .as_ref()
            .map(|policy| policy.subscribe(self.regenerate.len()))
            .transpose()
        {
            Ok(permit) => permit,
            Err(error) => return Err(self.seat.subscriptions_refused(error)),
        };
        loop {
            self.wanted().await?;
            let Begin::Render { callbacks } =
                std::future::poll_fn(|cx| self.seat.poll_begin(cx)).await?
            else {
                continue;
            };
            if let Some(callbacks) = callbacks {
                self.template = *callbacks;
            }
            let Some(rendered) = self.render().await? else {
                continue;
            };
            let result = self.publish(rendered).await?;
            self.seat.deliver(result)?;
        }
    }

    /// Waits until the work wants a render, passing subscription events
    /// and the end of the subscriptions to the work.
    async fn wanted(&mut self) -> Result<(), Closed> {
        loop {
            let wanted = std::future::poll_fn(|cx| self.seat.poll_wanted(cx));
            match select(std::pin::pin!(wanted), self.streams.next()).await {
                Either::Left((wanted, _)) => return wanted,
                Either::Right((Some(()), _)) => return self.seat.subscription_fired(),
                Either::Right((None, _)) => self.seat.subscriptions_ended()?,
            }
        }
    }

    /// Renders the template; `None` when the render was given up and
    /// destroyed while its slot still belonged to the work.
    async fn render(&mut self) -> Result<Option<RenderedRoute>, Closed> {
        let render = (self.template.render)();
        let abandoned = std::future::poll_fn(|cx| self.seat.poll_abandoned(cx));
        match select(render, std::pin::pin!(abandoned)).await {
            Either::Left((rendered, _)) => Ok(Some(rendered)),
            Either::Right((abandoned, render)) => {
                abandoned?;
                drop(render);
                self.seat.render_dropped()?;
                Ok(None)
            }
        }
    }

    /// Publishes a successful render, or returns an error render inline,
    /// and installs the regeneration streams after the first render.
    async fn publish(&mut self, rendered: RenderedRoute) -> Result<StaticResult, Closed> {
        let first = std::mem::replace(&mut self.first, false);
        let (owner, html) = match rendered {
            Ok(rendered) => rendered,
            Err(error) => return Ok(Err(error)),
        };
        let owner = OwnerCleanup::new(owner);
        let render_slot = self.seat.take_render_slot()?;
        let result = Self::write(
            &self.template,
            &owner,
            html,
            self.policy.clone(),
            render_slot,
        )
        .await;
        if first && (self.policy.is_none() || result.is_ok()) && !self.regenerate.is_empty() {
            // Transfer cleanup authority before invoking factories:
            // if one panics, previously created streams must still
            // drop before their reactive scope is cleaned up.
            let owner = self.subscription_owner.insert(owner);
            Self::subscribe(
                owner,
                &self.regenerate,
                &mut self.subscription_permit,
                &mut self.streams,
            );
            if !self.streams.is_empty() {
                self.seat.subscriptions_installed()?;
            }
        }
        Ok(result)
    }

    /// Writes a successful render, or returns an error render inline.
    async fn write(
        template: &RenderTemplate,
        owner: &OwnerCleanup,
        html: String,
        policy: Option<StaticRoutePolicy>,
        render_permit: Option<Permit>,
    ) -> StaticResult {
        let parts = owner.owner().with(use_context::<ResponseOptions>);
        if was_error_status(owner.owner()) {
            return Ok(StaticOutcome::Inline {
                html,
                parts: parts.map(|parts| parts.0.read().or_poisoned().clone()),
            });
        }
        write_static_route_managed(
            &template.options,
            parts,
            template.artifact.clone(),
            html,
            policy,
            render_permit,
        )
        .await
        .map(|()| StaticOutcome::Published)
    }

    /// Installs the regeneration streams in the generation's reactive scope.
    fn subscribe(
        owner: &OwnerCleanup,
        regenerate: &[RegenerationFn],
        subscription_permit: &mut Option<Permit>,
        streams: &mut Subscriptions,
    ) {
        use leptos::prelude::GetUntracked;
        // Leptos 0.8.13 RawParamsMap is an alias of this public ArcMemo type.
        // Keep this integration lookup aligned with ResolvedStaticPath::build
        // when updating Leptos.
        let Some(params) = owner
            .owner()
            .use_context_bidirectional::<leptos::prelude::ArcMemo<leptos_router::params::ParamsMap>>()
        else {
            return;
        };
        let params = params.get_untracked();
        streams.extend(regenerate.iter().map(|regenerate| {
            let permit = subscription_permit.as_mut().map(Permit::split_one);
            // The factory itself runs in the generation's scope: it may read
            // context provided during the render.
            owner.owner().with(|| {
                let stream = regenerate(&params).map(move |event| {
                    let _permit = &permit;
                    event
                });
                ScopedWork::from_pin(
                    Box::pin(stream) as std::pin::Pin<Box<dyn futures::Stream<Item = ()>>>
                )
            })
        }));
    }
}
