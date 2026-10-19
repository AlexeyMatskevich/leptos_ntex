//! What the adapter does around application code: the installation of
//! `NtexExecutor` on `any_spawner`, the start of application work that
//! does not arrive through a route, the binding of the handlers of its
//! routes, the way from the answer of a handler to the response that ntex
//! sends, and the rule of the header fields that the application sets
//! through `ResponseOptions`.

/// Declares an enum whose variants have no fields, and, for
/// specifications, `ALL`: its variants, in the order of the declaration.
macro_rules! enumerated {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident,)+
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $($(#[$variant_meta])* $variant,)+
        }

        #[cfg(test)]
        impl $name {
            /// The variants, in the order of the declaration.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

mod fields;
mod reply;

use fields::{FieldClass, FieldRule, field_rule, merge};
pub(crate) use reply::{Reply, forbids_content, switching_fields, terminating};

use crate::files::{Coding, FileRefusal};
use crate::owner::{Life, OnPanic, OwnerContextFuture, Tasks};
use crate::server_fn::NtexExecutor;
use crate::server_fn::websocket::Requirement;
use hydration_context::SsrSharedContext;
use leptos::config::LeptosOptions;
use ntex::http::{Method, Payload, header};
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
/// `leptos_router` before the life ends. The life, from its creation to its
/// end, runs in [`exclusive`](crate::routes::walk_gate::exclusive).
pub(crate) fn traverse<T>(work: impl FnOnce() -> T) -> T {
    process();
    crate::routes::walk_gate::exclusive(|| {
        let walk = Life::root(
            OnPanic::Resume,
            Tasks::Park,
            Some(Arc::new(SsrSharedContext::new())),
        );
        match std::panic::catch_unwind(AssertUnwindSafe(|| walk.enter(work))) {
            Ok(walked) => {
                walk.end();
                walked
                    .unwrap_or_else(|cause| unreachable!("a new life that resumes panics: {cause}"))
            }
            Err(payload) => {
                crate::owner::contained([|| drop(leptos_router::RouteList::generate(|| ()))]);
                walk.end();
                std::panic::resume_unwind(payload)
            }
        }
    })
}

/// Starts application work that does not arrive through a route: returns
/// `work` in an [`OwnerContextFuture`] whose first poll calls [`process`]
/// before it polls `work`.
pub(crate) fn start<F: Future>(work: F) -> impl Future<Output = F::Output> {
    OwnerContextFuture::new(async move {
        process();
        work.await
    })
}

/// An answer that the adapter gives in place of the answer of a handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The state of the application holds no `LeptosOptions`.
    MissingOptions,
    /// The thread of the handler has no open `RequestScope`.
    MissingScope,
    /// Application code, or the handler itself, panicked before the
    /// response existed; the panic was reported where it was stopped.
    ApplicationPanic,
    /// The route of an `SsrMode` that the adapter does not render.
    UnsupportedSsrMode,
    /// The status of the answer of the application, after what it set
    /// through `ResponseOptions`, is informational (`1xx`).
    InformationalStatus,
    /// No file or page is at the path of the request.
    NotFound,
    /// The request refuses each coding in which the file at its path is
    /// stored.
    NotAcceptable,
    /// The evaluation of the file at the path of the request, chosen as
    /// `coding` says, against the conditions and the range of the request
    /// ended in `refusal`.
    File {
        refusal: FileRefusal,
        coding: Coding,
    },
    /// No server function is registered at `path`.
    UnknownServerFn { path: String },
    /// The server functions at `path`, which take the methods of `allow`,
    /// do not take `method`.
    MethodNotAllowed {
        path: String,
        method: Method,
        allow: Vec<Method>,
    },
    /// The body of the request exceeds `limit`, the payload limit of
    /// server functions.
    PayloadTooLarge { limit: usize },
    /// The WebSocket handshake of the request misses the requirement.
    Handshake(Requirement),
    /// A limit of static generation refused the render of the page.
    Capacity,
    /// Static generation of the page failed, or its stored page could not
    /// be served.
    StaticUnavailable,
}

impl Refusal {
    /// The response of this refusal to `req`: for
    /// [`Refusal::ApplicationPanic`], the response that the documentation of
    /// [`PanicResponse`](crate::PanicResponse) gives, which tells a status
    /// of its response apart by [`reply::informational`], with
    /// [`PanicAnswer`] in its extensions; for [`Refusal::Handshake`], the
    /// refusal of [`Requirement::refusal`]; otherwise the status, header
    /// fields and body of the arm of its variant.
    pub(crate) fn response(&self, req: &HttpRequest) -> HttpResponse {
        match self {
            Self::ApplicationPanic => {
                static INFORMATIONAL: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
                let response = req
                    .app_state::<crate::PanicResponse>()
                    .and_then(|answer| answer.respond(req).ok())
                    .unwrap_or_else(|| HttpResponse::InternalServerError().finish());
                let response = if reply::informational(response.status(), &INFORMATIONAL) {
                    drop(response);
                    HttpResponse::InternalServerError().finish()
                } else {
                    response
                };
                response.extensions_mut().insert(PanicAnswer);
                response
            }
            Self::MissingOptions
            | Self::MissingScope
            | Self::InformationalStatus
            | Self::StaticUnavailable => HttpResponse::InternalServerError().finish(),
            Self::UnsupportedSsrMode => HttpResponse::InternalServerError()
                .body("This rendering mode is not supported."),
            Self::NotFound => HttpResponse::NotFound().finish(),
            Self::NotAcceptable => HttpResponse::NotAcceptable().finish(),
            Self::File { refusal, .. } => match refusal {
                FileRefusal::PreconditionFailed => HttpResponse::PreconditionFailed().finish(),
                FileRefusal::RangeNotSatisfiable { size } => HttpResponse::RangeNotSatisfiable()
                    .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                    .finish(),
                FileRefusal::MalformedRequest => HttpResponse::BadRequest().finish(),
                FileRefusal::Unreadable => HttpResponse::InternalServerError().finish(),
            },
            Self::UnknownServerFn { path } => HttpResponse::BadRequest().body(format!(
                "Could not find a server function at the route {path}. \
\n\nIt's likely that either\n1. The API prefix you specify in the `#[server]` macro doesn't match the prefix at which your server function handler is mounted, or\n2. You are on a platform that doesn't support automatic server function registration and you need to call register_explicit() on the server function type, somewhere in your `main` function.",
            )),
            Self::MethodNotAllowed {
                path,
                method,
                allow,
            } => {
                let allow = allow
                    .iter()
                    .map(Method::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                HttpResponse::MethodNotAllowed()
                    .header(header::ALLOW, allow)
                    .body(format!(
                        "Server function at route {path} does not accept method {method}."
                    ))
            }
            Self::PayloadTooLarge { limit } => HttpResponse::PayloadTooLarge()
                .content_type("text/plain; charset=utf-8")
                .body(format!("payload exceeds limit of {limit} bytes")),
            Self::Handshake(requirement) => requirement.refusal(),
            Self::Capacity => HttpResponse::ServiceUnavailable().finish(),
        }
    }
}

#[cfg(test)]
enumerated! {
    /// The variant of a [`Refusal`], without its fields.
    pub(crate) enum RefusalKind {
        MissingOptions,
        MissingScope,
        ApplicationPanic,
        UnsupportedSsrMode,
        InformationalStatus,
        NotFound,
        NotAcceptable,
        PreconditionFailed,
        RangeNotSatisfiable,
        MalformedRequest,
        Unreadable,
        UnknownServerFn,
        MethodNotAllowed,
        PayloadTooLarge,
        Handshake,
        Capacity,
        StaticUnavailable,
    }
}

#[cfg(test)]
impl Refusal {
    /// The variant of this refusal.
    pub(crate) fn kind(&self) -> RefusalKind {
        match self {
            Self::MissingOptions => RefusalKind::MissingOptions,
            Self::MissingScope => RefusalKind::MissingScope,
            Self::ApplicationPanic => RefusalKind::ApplicationPanic,
            Self::UnsupportedSsrMode => RefusalKind::UnsupportedSsrMode,
            Self::InformationalStatus => RefusalKind::InformationalStatus,
            Self::NotFound => RefusalKind::NotFound,
            Self::NotAcceptable => RefusalKind::NotAcceptable,
            Self::File { refusal, .. } => match refusal {
                FileRefusal::PreconditionFailed => RefusalKind::PreconditionFailed,
                FileRefusal::RangeNotSatisfiable { .. } => RefusalKind::RangeNotSatisfiable,
                FileRefusal::MalformedRequest => RefusalKind::MalformedRequest,
                FileRefusal::Unreadable => RefusalKind::Unreadable,
            },
            Self::UnknownServerFn { .. } => RefusalKind::UnknownServerFn,
            Self::MethodNotAllowed { .. } => RefusalKind::MethodNotAllowed,
            Self::PayloadTooLarge { .. } => RefusalKind::PayloadTooLarge,
            Self::Handshake(_) => RefusalKind::Handshake,
            Self::Capacity => RefusalKind::Capacity,
            Self::StaticUnavailable => RefusalKind::StaticUnavailable,
        }
    }
}

#[cfg(test)]
impl RefusalKind {
    /// A refusal of this variant: `/api/f` for a path, `PUT` for a method,
    /// `GET, POST` for the allowed methods, `64` for a limit,
    /// [`Requirement::VersionSupported`] for a requirement, `6` for the size
    /// of a file and [`Coding::NotNegotiated`] for its coding.
    pub(crate) fn sample(self) -> Refusal {
        let file = |refusal| Refusal::File {
            refusal,
            coding: Coding::NotNegotiated,
        };
        match self {
            Self::MissingOptions => Refusal::MissingOptions,
            Self::MissingScope => Refusal::MissingScope,
            Self::ApplicationPanic => Refusal::ApplicationPanic,
            Self::UnsupportedSsrMode => Refusal::UnsupportedSsrMode,
            Self::InformationalStatus => Refusal::InformationalStatus,
            Self::NotFound => Refusal::NotFound,
            Self::NotAcceptable => Refusal::NotAcceptable,
            Self::PreconditionFailed => file(FileRefusal::PreconditionFailed),
            Self::RangeNotSatisfiable => file(FileRefusal::RangeNotSatisfiable { size: 6 }),
            Self::MalformedRequest => file(FileRefusal::MalformedRequest),
            Self::Unreadable => file(FileRefusal::Unreadable),
            Self::UnknownServerFn => Refusal::UnknownServerFn {
                path: "/api/f".to_owned(),
            },
            Self::MethodNotAllowed => Refusal::MethodNotAllowed {
                path: "/api/f".to_owned(),
                method: Method::PUT,
                allow: vec![Method::GET, Method::POST],
            },
            Self::PayloadTooLarge => Refusal::PayloadTooLarge { limit: 64 },
            Self::Handshake => Refusal::Handshake(Requirement::VersionSupported),
            Self::Capacity => Refusal::Capacity,
            Self::StaticUnavailable => Refusal::StaticUnavailable,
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
/// hold the body for it. The route holds the handler in an
/// [`AppHeld`](crate::owner::AppHeld).
pub(crate) fn route<Err, H, Fut>(handler: H) -> Route<Err>
where
    Err: ErrorRenderer,
    H: Fn(HttpRequest, Payload) -> Fut + 'static,
    Fut: Future<Output = Reply> + 'static,
{
    let handler = Rc::new(crate::owner::AppHeld::new(handler));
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
                Reply::refused(Refusal::ApplicationPanic, None).finish(&request)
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
