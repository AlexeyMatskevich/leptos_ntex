//! The generation task behind one static work.

use futures::{
    StreamExt,
    future::{Either, select},
};
use leptos::context::use_context;
use leptos_router::static_routes::RegenerationFn;
use or_poisoned::OrPoisoned;

use super::work::{Begin, Closed, Rendered, StreamEnd, TaskSeat};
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
    template: RenderTemplate,
    regenerate: Vec<RegenerationFn>,
    policy: Option<StaticRoutePolicy>,
    first: bool,
    /// A render of this generation published the page.
    page_published: bool,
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
            template,
            regenerate,
            policy,
            first: true,
            page_published: false,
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
            let page_published = self.page_published;
            self.page_published |= matches!(result, Ok(StaticOutcome::Published));
            self.seat.deliver(Rendered {
                result,
                page_published,
            })?;
        }
    }

    /// Waits until the work wants a render, passing subscription events to
    /// the work. A stream that ends tells the work through its [`StreamEnd`].
    async fn wanted(&mut self) -> Result<(), Closed> {
        let wanted = std::future::poll_fn(|cx| self.seat.poll_wanted(cx));
        match select(std::pin::pin!(wanted), self.streams.next()).await {
            Either::Left((wanted, _)) => wanted,
            Either::Right((Some(()), _)) => self.seat.subscription_fired(),
            Either::Right((None, _)) => std::future::poll_fn(|cx| self.seat.poll_wanted(cx)).await,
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
            Self::subscribe(owner, &self.regenerate, &self.seat, &mut self.streams)?;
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

    /// Installs the regeneration streams in the generation's reactive scope,
    /// each with the marker that ends its share of the work.
    fn subscribe(
        owner: &OwnerCleanup,
        regenerate: &[RegenerationFn],
        seat: &TaskSeat,
        streams: &mut Subscriptions,
    ) -> Result<(), Closed> {
        use leptos::prelude::GetUntracked;
        // Leptos 0.8.13 RawParamsMap is an alias of this public ArcMemo type.
        // Keep this integration lookup aligned with ResolvedStaticPath::build
        // when updating Leptos.
        let Some(params) = owner
            .owner()
            .use_context_bidirectional::<leptos::prelude::ArcMemo<leptos_router::params::ParamsMap>>()
        else {
            return seat.no_streams_installed();
        };
        let params = params.get_untracked();
        let ends = seat.streams_installed()?;
        streams.extend(regenerate.iter().zip(ends).map(|(regenerate, end)| {
            // The factory itself runs in the generation's scope: it may read
            // context provided during the render.
            owner.owner().with(|| {
                let stream = Ending {
                    stream: regenerate(&params),
                    _end: end,
                };
                ScopedWork::from_pin(
                    Box::pin(stream) as std::pin::Pin<Box<dyn futures::Stream<Item = ()>>>
                )
            })
        }));
        Ok(())
    }
}

/// A regeneration stream with its share of the work. Fields drop in
/// declaration order: the stream's unit returns after the stream is dropped.
struct Ending<S> {
    stream: S,
    _end: StreamEnd,
}

impl<S: futures::Stream<Item = ()> + Unpin> futures::Stream for Ending<S> {
    type Item = ();
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        std::pin::Pin::new(&mut self.stream).poll_next(cx)
    }
}
