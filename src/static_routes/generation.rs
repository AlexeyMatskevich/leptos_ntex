//! The generation task behind one static work entry.

use futures::StreamExt;
use leptos::context::use_context;
use leptos_router::static_routes::RegenerationFn;
use or_poisoned::OrPoisoned;

use super::{
    Permit, RenderTemplate, RenderedRoute, StaticOutcome, StaticResult, StaticRoutePolicy,
    StaticTaskGuard, StaticWork, was_error_status, write_static_route_managed,
};
use crate::owner::ScopedWork;
use crate::response::ResponseOptions;

type Subscriptions = futures::stream::SelectAll<ScopedWork<dyn futures::Stream<Item = ()>>>;

enum Trigger {
    Request,
    Subscription,
}

/// The generation task behind one static work entry: it renders the first
/// template, publishes it or returns it inline, installs the regeneration
/// subscriptions, and renders again for refreshed requests or subscription
/// events until every subscription has ended.
pub(super) struct Generation {
    pub(super) guard: StaticTaskGuard,
    pub(super) policy: Option<StaticRoutePolicy>,
    pub(super) regenerate: Vec<RegenerationFn>,
}

impl Generation {
    pub(super) async fn run(self) {
        let Generation {
            guard,
            policy,
            regenerate,
        } = self;
        // Local variables drop in reverse declaration order on unwind:
        // subscription streams may read their Owner in Drop.
        let mut subscription_owner = None;
        let mut subscription_permit = match policy
            .as_ref()
            .map(|policy| policy.subscribe(regenerate.len()))
            .transpose()
        {
            Ok(permit) => permit,
            Err(error) => {
                finish_static_work(&guard.work, Err(error), true);
                return;
            }
        };
        let mut streams = Subscriptions::new();
        let mut first = true;
        let mut template = {
            let mut state = guard.work.state.lock().or_poisoned();
            state.running = true;
            state
                .requested
                .take()
                .expect("first waiter supplied a render template")
        };
        loop {
            let trigger = if first {
                Trigger::Request
            } else {
                match Self::next_trigger(&guard, &mut streams).await {
                    Some(trigger) => trigger,
                    None => break,
                }
            };
            let render_permit =
                match Self::render_permit(&guard, policy.as_ref(), first, trigger).await {
                    Ok(permit) => permit,
                    Err(RefusedRender::Ended) => break,
                    Err(RefusedRender::Retry) => continue,
                };
            if let Some(next) = guard.work.state.lock().or_poisoned().begin_render() {
                template = next;
            }
            let Some(rendered) =
                Self::render_or_abandon(&guard, &template, regenerate.is_empty()).await
            else {
                break;
            };
            let result = match rendered {
                Err(error) => Err(error),
                Ok((owner, html)) => {
                    let owner = crate::owner::OwnerCleanup::new(owner);
                    let result =
                        Self::publish(&template, &owner, html, policy.clone(), render_permit).await;
                    if first && (policy.is_none() || result.is_ok()) && !regenerate.is_empty() {
                        // Transfer cleanup authority before invoking factories:
                        // if one panics, previously created streams must still
                        // drop before their reactive scope is cleaned up.
                        let owner = subscription_owner.insert(owner);
                        Self::subscribe(owner, &regenerate, &mut subscription_permit, &mut streams);
                    }
                    result
                }
            };
            finish_static_work(&guard.work, result, streams.is_empty());
            first = false;
        }
        drop(streams);
        drop(subscription_owner);
        drop(guard);
    }

    /// Waits for a refreshed request or a regeneration event; `None` ends
    /// the generation because no subscription remains or one has closed.
    async fn next_trigger(guard: &StaticTaskGuard, streams: &mut Subscriptions) -> Option<Trigger> {
        let requested = futures::future::poll_fn(|cx| {
            guard.work.wake.register(cx.waker());
            if guard.work.state.lock().or_poisoned().requested.is_some() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        if streams.is_empty() {
            return None;
        }
        match futures::future::select(Box::pin(requested), Box::pin(streams.next())).await {
            futures::future::Either::Left(_) => Some(Trigger::Request),
            futures::future::Either::Right((Some(()), _)) => Some(Trigger::Subscription),
            futures::future::Either::Right((None, _)) => {
                let mut state = guard.work.state.lock().or_poisoned();
                // A request can register while next() polls the subscription
                // to EOF. Complete accepted work; otherwise close admission
                // before dropping it.
                if state.requested.is_none() {
                    state.terminal = Some(Err("static regeneration subscription ended".into()));
                    return None;
                }
                Some(Trigger::Request)
            }
        }
    }

    /// Takes a render slot. A refusal before the first render ends the
    /// generation; later refusals reject the waiting callers, and a consumed
    /// subscription event retains one refresh with the accepted template
    /// until a slot becomes available.
    async fn render_permit(
        guard: &StaticTaskGuard,
        policy: Option<&StaticRoutePolicy>,
        first: bool,
        trigger: Trigger,
    ) -> Result<Option<Permit>, RefusedRender> {
        let Some(policy) = policy else {
            return Ok(None);
        };
        match policy.render() {
            Ok(permit) => Ok(Some(permit)),
            Err(error) if first => {
                finish_static_work(&guard.work, Err(error), true);
                Err(RefusedRender::Ended)
            }
            Err(error) => {
                let (rejected, waiters) = guard.work.state.lock().or_poisoned().refuse();
                for waiter in waiters {
                    let _ = waiter.send(Err(error.clone()));
                }
                drop(rejected);
                match trigger {
                    Trigger::Request => {
                        guard.work.state.lock().or_poisoned().reopen();
                        Err(RefusedRender::Retry)
                    }
                    Trigger::Subscription => Ok(Some(policy.wait_for_render().await)),
                }
            }
        }
    }

    /// Renders the template. Without subscriptions the render is abandoned,
    /// and the generation ends, once every waiting caller has gone.
    async fn render_or_abandon(
        guard: &StaticTaskGuard,
        template: &RenderTemplate,
        abandonable: bool,
    ) -> Option<RenderedRoute> {
        let render = (template.render)();
        if !abandonable {
            return Some(render.await);
        }
        let abandoned = futures::future::poll_fn(|cx| {
            guard.work.wake.register(cx.waker());
            let mut state = guard.work.state.lock().or_poisoned();
            state.waiters.retain(|waiter| !waiter.is_canceled());
            #[cfg(test)]
            if let Some(observed) = guard.work.abandonment_observer.lock().unwrap().take() {
                let _ = observed.send(());
            }
            if state.waiters.is_empty() {
                state.terminal = Some(Err("static render has no remaining waiters".into()));
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        match futures::future::select(Box::pin(render), Box::pin(abandoned)).await {
            futures::future::Either::Left((rendered, _)) => Some(rendered),
            futures::future::Either::Right(_) => None,
        }
    }

    /// Publishes a successful render, or returns an error render inline.
    async fn publish(
        template: &RenderTemplate,
        owner: &crate::owner::OwnerCleanup,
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
        owner: &crate::owner::OwnerCleanup,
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

enum RefusedRender {
    Ended,
    Retry,
}

fn finish_static_work(work: &StaticWork, result: StaticResult, terminal: bool) {
    let waiters = {
        let mut state = work.state.lock().or_poisoned();
        state.running = false;
        if terminal {
            state.terminal = Some(result.clone());
        }
        std::mem::take(&mut state.waiters)
    };
    for waiter in waiters {
        let _ = waiter.send(result.clone());
    }
}
