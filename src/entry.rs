//! What the adapter does around application code: the installation of
//! `NtexExecutor` on `any_spawner`, the start of application work that
//! does not arrive through a route, the binding of the handlers of its
//! routes, the way from the answer of a handler to the response that ntex
//! sends, and the rule of the header fields that the application sets
//! through `ResponseOptions`.

mod fields;
mod reply;

pub(crate) use fields::{FieldClass, FieldRule, Merge, field_rule, leave_out};
pub(crate) use reply::{Reply, terminating};

use crate::owner::{Life, OnPanic, OwnerContextFuture, Tasks};
use crate::server_fn::NtexExecutor;
use hydration_context::SsrSharedContext;
use leptos::config::LeptosOptions;
use ntex::http::Payload;
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Which executor `any_spawner` runs after [`install`] tried to install
/// `NtexExecutor`.
enum Installed {
    /// `NtexExecutor`, installed by this crate.
    Ours,
    /// An executor installed outside [`install`].
    Foreign,
}

/// Outcome of the one installation attempt made by [`install`].
static EXECUTOR: OnceLock<Installed> = OnceLock::new();

/// Makes at most one attempt per process to install `NtexExecutor` on
/// `any_spawner` and returns the outcome of that attempt on every call.
///
/// The outcome is kept in [`EXECUTOR`]. Once it is known, it is read with
/// [`OnceLock::get`], which never blocks. Which caller runs the attempt is
/// decided by [`OnceLock::get_or_init`].
pub(crate) fn install() -> Result<(), any_spawner::ExecutorError> {
    let installed = EXECUTOR.get().unwrap_or_else(|| {
        EXECUTOR.get_or_init(
            || match any_spawner::Executor::init_custom_executor(NtexExecutor) {
                Ok(()) => Installed::Ours,
                Err(any_spawner::ExecutorError::AlreadySet) => Installed::Foreign,
            },
        )
    });
    match installed {
        Installed::Ours => Ok(()),
        Installed::Foreign => Err(any_spawner::ExecutorError::AlreadySet),
    }
}

/// The precondition of running application code in this process: the
/// executor, installed by [`install`]. Warns once per process when
/// `any_spawner` reports that another executor was installed first.
pub(crate) fn process() {
    static FOREIGN_EXECUTOR: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    if let Err(err) = install() {
        FOREIGN_EXECUTOR.report(crate::diag::Level::Warn, || {
            format!(
                "leptos_ntex_unofficial: an async executor was installed outside this \
                 adapter's initialization path via `any_spawner` (error: {err}). \
                 Leptos async tasks will use that installed executor. Call \
                 `leptos_ntex_unofficial::try_init_executor()` at startup to surface \
                 this error deterministically. See the `Request` wrapper docs for \
                 cross-thread-drop caveats."
            )
        });
    }
}

/// Runs `work`, the route walk of an application, after [`process`], as the
/// documentation of [`generate_route_list`](crate::generate_route_list)
/// describes, and returns its output. `work` runs in a life of its own with
/// [`Tasks::Park`] over a new root Owner with an `SsrSharedContext`; on a
/// panic of `work`, a walk of `()` ends the route collection of
/// `leptos_router` before the life ends.
pub(crate) fn traverse<T>(work: impl FnOnce() -> T) -> T {
    process();
    let walk = Life::root(
        OnPanic::Resume,
        Tasks::Park,
        Some(Arc::new(SsrSharedContext::new())),
    );
    match std::panic::catch_unwind(AssertUnwindSafe(|| walk.enter(work))) {
        Ok(walked) => {
            walk.end();
            walked.unwrap_or_else(|cause| unreachable!("a new life that resumes panics: {cause}"))
        }
        Err(payload) => {
            crate::owner::contained([|| drop(leptos_router::RouteList::generate(|| ()))]);
            walk.end();
            std::panic::resume_unwind(payload)
        }
    }
}

/// Starts application work that does not arrive through a route: calls
/// [`process`], then returns `work` wrapped so that the Owner that is
/// current when one of its polls or its drop begins is current again when
/// that poll or drop ends.
pub(crate) fn start<F: Future>(work: F) -> impl Future<Output = F::Output> {
    process();
    OwnerContextFuture::new(work)
}

/// An answer that the adapter gives in place of the answer of a handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The state of the application holds no `LeptosOptions`.
    MissingOptions,
    /// Application code, or the handler itself, panicked before the
    /// response existed; the panic was reported where it was stopped.
    ApplicationPanic,
}

impl Refusal {
    /// The response of this refusal to `req`: for
    /// [`Refusal::ApplicationPanic`], the response that the documentation of
    /// [`PanicResponse`](crate::PanicResponse) gives, with [`PanicAnswer`] in
    /// its extensions; otherwise `500` with an empty body.
    pub(crate) fn response(self, req: &HttpRequest) -> HttpResponse {
        match self {
            Self::ApplicationPanic => {
                let response = req
                    .app_state::<crate::PanicResponse>()
                    .and_then(|answer| answer.respond(req).ok())
                    .unwrap_or_else(|| HttpResponse::InternalServerError().finish());
                response.extensions_mut().insert(PanicAnswer);
                response
            }
            Self::MissingOptions => HttpResponse::InternalServerError().finish(),
        }
    }
}

/// The mark, in the extensions of a response, of the response of
/// [`Refusal::ApplicationPanic`]. The head of the response keeps it when its
/// body is replaced.
#[derive(Debug, Clone, Copy)]
struct PanicAnswer;

/// Whether `response` is the response of [`Refusal::ApplicationPanic`].
pub(crate) fn is_panic_answer(response: &HttpResponse) -> bool {
    response.extensions().contains::<PanicAnswer>()
}

/// The `LeptosOptions` that the application registered with `App::state`,
/// read from the state that ntex resolves for `req`.
///
/// Without them the result is [`Refusal::MissingOptions`], and the first
/// such result in a process writes an error about it.
pub(crate) fn options(req: &HttpRequest) -> Result<LeptosOptions, Refusal> {
    static MISSING: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    req.app_state::<LeptosOptions>().cloned().ok_or_else(|| {
        MISSING.report(crate::diag::Level::Error, || {
            "leptos_ntex_unofficial: no `LeptosOptions` in the application state, so \
             the routes of this adapter that read them answer 500; register them with \
             `App::state(options)`"
                .to_owned()
        });
        Refusal::MissingOptions
    })
}

/// Builds a route of the adapter that answers each request with `handler`,
/// through [`serve`].
///
/// The handler receives the request and its body. A handler that does not
/// read the body is to hold it until its reply is ready; `route` does not
/// hold the body for it.
pub(crate) fn route<Err, H, Fut>(handler: H) -> Route<Err>
where
    Err: ErrorRenderer,
    H: Fn(HttpRequest, Payload) -> Fut + 'static,
    Fut: Future<Output = Reply> + 'static,
{
    let handler = Rc::new(handler);
    bind(move |req, payload| {
        let handler = Rc::clone(&handler);
        serve(req, payload, move |req, payload| handler(req, payload))
    })
}

/// Answers `req`, whose body is `payload`, with the reply of `handler`,
/// which [`Reply::finish`] makes the response that ntex sends. `handler`
/// and [`Reply::finish`] run in [`guarded`](crate::owner::guarded): when
/// they panic, the answer is the reply of [`Refusal::ApplicationPanic`].
pub(crate) fn serve<Fut>(
    req: HttpRequest,
    payload: Payload,
    handler: impl FnOnce(HttpRequest, Payload) -> Fut,
) -> impl Future<Output = HttpResponse>
where
    Fut: Future<Output = Reply>,
{
    let request = req.clone();
    let answer = crate::owner::guarded(move || async move {
        let reply = handler(req.clone(), payload).await;
        reply.finish(&req)
    });
    async move {
        answer
            .await
            .unwrap_or_else(|crate::owner::Stopped::Panicked| {
                Reply::refused(Refusal::ApplicationPanic).finish(&request)
            })
    }
}

/// Hands `handler` to ntex.
#[allow(
    clippy::disallowed_methods,
    reason = "the routes of the adapter hand their handlers to ntex here"
)]
fn bind<Err, H, Fut>(handler: H) -> Route<Err>
where
    Err: ErrorRenderer,
    H: Fn(HttpRequest, Payload) -> Fut + 'static,
    Fut: Future<Output = HttpResponse> + 'static,
{
    Route::<Err>::new().to(
        move |req: HttpRequest, payload: ntex::web::types::Payload| {
            handler(req, payload.into_inner())
        },
    )
}
