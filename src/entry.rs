//! What the adapter does around application code: the installation of
//! `NtexExecutor` on `any_spawner`, the start of application work that
//! does not arrive through a route, the admission of a request to
//! application code, the binding of the handlers of its routes, the methods
//! that its routes take and the resources that hold them, the way
//! from the answer of a handler to the response that ntex sends, and the
//! rule of the header fields that the application sets through
//! `ResponseOptions`.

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
#[cfg(test)]
pub(crate) use reply::UnreadBodyIdle;
pub(crate) use reply::{
    BodyFailed, Reply, RequestBody, Selector, forbids_content, switching_fields, terminating, vary,
};

use crate::files::{Coding, FileRefusal};
use crate::owner::{Life, OwnerContextFuture, Tasks};
use crate::path::RoutePath;
use crate::request::{Request, RequestAccessError, ScopeId, ScopeOfLives};
use crate::routes::NtexPattern;
use crate::server_fn::NtexExecutor;
use crate::server_fn::websocket::{Requirement, SUPPORTED_VERSION};
use futures::future::LocalBoxFuture;
use hydration_context::SsrSharedContext;
use leptos::config::LeptosOptions;
use ntex::http::{Method, Payload, RequestHead, header};
use ntex::web::dev::WebServiceFactory;
use ntex::web::{HttpRequest, HttpResponse, Resource, Route, Scope, State};
use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Which executor `any_spawner` runs after [`installed`] tried to install
/// `NtexExecutor`.
enum Installed {
    /// `NtexExecutor`, installed by this crate.
    Ours,
    /// An executor installed outside [`installed`].
    Foreign,
}

/// Whether a call of [`installed`] made the installation attempt itself.
enum Attempt {
    /// This call made the attempt.
    Made,
    /// Another call made the attempt; this call read its outcome.
    Read,
}

/// Outcome of the one installation attempt made by [`installed`]. The entry
/// that makes the attempt reports another executor: [`install`] by its
/// result, [`process`] by one warning.
static EXECUTOR: OnceLock<Installed> = OnceLock::new();

/// Makes at most one attempt per process to install `NtexExecutor` on
/// `any_spawner` and returns the outcome of that attempt on every call,
/// with whether this call made it.
///
/// The outcome is kept in [`EXECUTOR`]. Once it is known, it is read with
/// [`OnceLock::get`], which never blocks. Which caller runs the attempt is
/// decided by [`OnceLock::get_or_init`].
fn installed() -> (&'static Installed, Attempt) {
    if let Some(installed) = EXECUTOR.get() {
        return (installed, Attempt::Read);
    }
    let mut attempt = Attempt::Read;
    let installed = EXECUTOR.get_or_init(|| {
        attempt = Attempt::Made;
        match any_spawner::Executor::init_custom_executor(NtexExecutor) {
            Ok(()) => Installed::Ours,
            Err(any_spawner::ExecutorError::AlreadySet) => Installed::Foreign,
        }
    });
    (installed, attempt)
}

/// The explicit entry, `try_init_executor`: returns the outcome of
/// [`installed`] to the application.
pub(crate) fn install() -> Result<(), any_spawner::ExecutorError> {
    match installed().0 {
        Installed::Ours => Ok(()),
        Installed::Foreign => Err(any_spawner::ExecutorError::AlreadySet),
    }
}

/// The precondition of running application code in this process: the
/// executor, installed by [`installed`]. When another executor was installed
/// first, warns if this call made the installation attempt.
pub(crate) fn process() {
    match installed() {
        (Installed::Foreign, Attempt::Made) => {
            crate::diag::report_to_both(crate::diag::Level::Warn, || {
                let err = any_spawner::ExecutorError::AlreadySet;
                format!(
                    "leptos_ntex_unofficial: an async executor was installed outside this \
                     adapter with `any_spawner`, and the attempt of the adapter to install \
                     its own failed (error: {err}). The adapter does not replace that \
                     executor. `leptos_ntex_unofficial::try_init_executor()` returns this \
                     conflict as an `Err`, and the adapter writes this warning only when \
                     another of its calls, not `try_init_executor()`, made the installation \
                     attempt. The rustdoc of `try_init_executor` lists the calls that make \
                     the attempt and describes what follows from another executor."
                )
            });
        }
        (Installed::Foreign, Attempt::Read) | (Installed::Ours, _) => {}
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
        let walk = Life::root(Tasks::Park, Some(Arc::new(SsrSharedContext::new())), None);
        match walk.attempt(work) {
            Ok(walked) => {
                walk.end();
                walked.unwrap_or_else(|cause| unreachable!("a new life is not stopped: {cause}"))
            }
            Err(payload) => {
                crate::owner::contained([|| drop(leptos_router::RouteList::generate(|| ()))]);
                walk.end();
                payload.resume()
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
    /// The application registered no `LeptosOptions`.
    MissingOptions,
    /// The thread of the handler has no open `RequestScope`, or the request
    /// scope of a [`Life`] whose work the handler waited for closed, as
    /// [`Stopped::ScopeClosed`] says.
    ///
    /// [`Stopped::ScopeClosed`]: crate::owner::Stopped::ScopeClosed
    MissingScope,
    /// Application code, or the handler itself, panicked before the adapter
    /// returned the response of the request; the panic was reported where
    /// it was stopped.
    ApplicationPanic,
    /// The route of an `SsrMode` that the adapter does not render.
    UnsupportedSsrMode,
    /// The status of the answer of the application, after what it set
    /// through `ResponseOptions`, is informational (`1xx`).
    InformationalStatus,
    /// No file or page is at the path of the request.
    NotFound,
    /// The lookup of the file at the path of the request is
    /// [`Asset::NotAcceptable`](crate::files::Asset::NotAcceptable).
    NotAcceptable,
    /// The lookup of the file at the path of the request failed, as
    /// [`Asset::Failed`](crate::files::Asset::Failed) says.
    LookupFailed,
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
    /// The method of the request is not one of `allow`, the methods that
    /// the adapter answers at the path of the request: those of the routes
    /// of a resource of [`Unlisted::MethodNotAllowed`], or those that the
    /// route of
    /// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
    /// names in the `Allow` field of the section "Methods" of its
    /// documentation.
    UnlistedMethod { allow: Vec<Method> },
    /// The body of the request exceeds `limit`, the payload limit of
    /// server functions.
    PayloadTooLarge { limit: usize },
    /// The body of the request yielded an error to
    /// [`RequestBody::poll_unread`] while the handler worked.
    BodyFailed,
    /// The WebSocket handshake of the request misses the requirement.
    Handshake(Requirement),
    /// A limit of static generation refused the render of the page.
    Capacity,
    /// Static generation of the page failed, or its stored page could not
    /// be served.
    StaticUnavailable,
    /// A server function returned a response that the handler cannot read.
    ValueUnavailable,
}

impl Refusal {
    /// The refusal of a request whose handler found its reactive scope, or
    /// the boundary of its own code, stopped by `cause`:
    /// [`Refusal::ApplicationPanic`] for [`Stopped::Panicked`], and
    /// [`Refusal::MissingScope`] for [`Stopped::ScopeClosed`].
    ///
    /// [`Stopped::Panicked`]: crate::owner::Stopped::Panicked
    /// [`Stopped::ScopeClosed`]: crate::owner::Stopped::ScopeClosed
    pub(crate) fn stopped(cause: crate::owner::Stopped) -> Self {
        match cause {
            crate::owner::Stopped::Panicked => Self::ApplicationPanic,
            crate::owner::Stopped::ScopeClosed => Self::MissingScope,
        }
    }

    /// The response of this refusal to `req`: the status, header fields and
    /// body of the arm of its variant, and the header field
    /// `Cache-Control: no-store`.
    ///
    /// For [`Refusal::ApplicationPanic`], the response is the one that the
    /// documentation of [`PanicResponse`](crate::PanicResponse) gives, which
    /// tells a status of its response apart by [`reply::informational`],
    /// with [`PanicAnswer`] in its extensions; a response of the registered
    /// `PanicResponse` whose status is not informational is returned as the
    /// function built it, without `Cache-Control: no-store`. For
    /// [`Refusal::Handshake`], the arm is `405` with `Allow: GET` for
    /// [`Requirement::Get`], `400` with the `Sec-WebSocket-Version` that the
    /// adapter supports for [`Requirement::VersionSupported`], and `400`
    /// otherwise, each with [`Requirement::reason`] as its reason phrase.
    pub(crate) fn response(&self, req: &HttpRequest) -> HttpResponse {
        let mut response = match self {
            Self::ApplicationPanic => {
                static INFORMATIONAL: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
                let registered = req
                    .app_value::<crate::PanicResponse>()
                    .and_then(|answer| answer.respond(req).ok())
                    .filter(|response| !reply::informational(response.status(), &INFORMATIONAL));
                let built_by_the_application = registered.is_some();
                let response =
                    registered.unwrap_or_else(|| HttpResponse::InternalServerError().build());
                response.extensions_mut().insert(PanicAnswer);
                if built_by_the_application {
                    return response;
                }
                response
            }
            Self::MissingOptions
            | Self::MissingScope
            | Self::InformationalStatus
            | Self::LookupFailed
            | Self::StaticUnavailable
            | Self::ValueUnavailable => HttpResponse::InternalServerError().build(),
            Self::UnsupportedSsrMode => HttpResponse::InternalServerError()
                .body("This rendering mode is not supported."),
            Self::NotFound => HttpResponse::NotFound().build(),
            Self::NotAcceptable => HttpResponse::NotAcceptable().build(),
            Self::File { refusal, .. } => match refusal {
                FileRefusal::PreconditionFailed => HttpResponse::PreconditionFailed().build(),
                FileRefusal::RangeNotSatisfiable { size } => HttpResponse::RangeNotSatisfiable()
                    .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                    .build(),
                FileRefusal::Unreadable => HttpResponse::InternalServerError().build(),
            },
            Self::UnknownServerFn { path } => HttpResponse::BadRequest().body(format!(
                "Could not find a server function at the route {path}. \
\n\nIt's likely that either\n1. The API prefix you specify in the `#[server]` macro doesn't match the prefix at which your server function handler is mounted, or\n2. You are on a platform that doesn't support automatic server function registration and you need to call register_explicit() on the server function type, somewhere in your `main` function.",
            )),
            Self::MethodNotAllowed {
                path,
                method,
                allow,
            } => HttpResponse::MethodNotAllowed()
                .header(header::ALLOW, allow_field(allow))
                .body(format!(
                    "Server function at route {path} does not accept method {method}."
                )),
            Self::UnlistedMethod { allow } => HttpResponse::MethodNotAllowed()
                .header(header::ALLOW, allow_field(allow))
                .build(),
            Self::BodyFailed => HttpResponse::BadRequest().build(),
            Self::PayloadTooLarge { limit } => HttpResponse::PayloadTooLarge()
                .content_type("text/plain; charset=utf-8")
                .body(format!("payload exceeds limit of {limit} bytes")),
            Self::Handshake(requirement) => {
                let mut response = match requirement {
                    Requirement::Get => {
                        let mut response = HttpResponse::MethodNotAllowed();
                        response.header(header::ALLOW, "GET");
                        response
                    }
                    Requirement::VersionSupported => {
                        let mut response = HttpResponse::BadRequest();
                        response.header(header::SEC_WEBSOCKET_VERSION, SUPPORTED_VERSION);
                        response
                    }
                    Requirement::Http11
                    | Requirement::UpgradeWebsocket
                    | Requirement::ConnectionUpgrade
                    | Requirement::VersionPresent
                    | Requirement::Key
                    | Requirement::Subprotocols
                    | Requirement::ConnectionHandedOver => HttpResponse::BadRequest(),
                };
                response.reason(requirement.reason()).build()
            }
            Self::Capacity => HttpResponse::ServiceUnavailable().build(),
        };
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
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
        LookupFailed,
        PreconditionFailed,
        RangeNotSatisfiable,
        Unreadable,
        UnknownServerFn,
        MethodNotAllowed,
        UnlistedMethod,
        PayloadTooLarge,
        BodyFailed,
        Handshake,
        Capacity,
        StaticUnavailable,
        ValueUnavailable,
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
            Self::LookupFailed => RefusalKind::LookupFailed,
            Self::File { refusal, .. } => match refusal {
                FileRefusal::PreconditionFailed => RefusalKind::PreconditionFailed,
                FileRefusal::RangeNotSatisfiable { .. } => RefusalKind::RangeNotSatisfiable,
                FileRefusal::Unreadable => RefusalKind::Unreadable,
            },
            Self::UnknownServerFn { .. } => RefusalKind::UnknownServerFn,
            Self::MethodNotAllowed { .. } => RefusalKind::MethodNotAllowed,
            Self::UnlistedMethod { .. } => RefusalKind::UnlistedMethod,
            Self::PayloadTooLarge { .. } => RefusalKind::PayloadTooLarge,
            Self::BodyFailed => RefusalKind::BodyFailed,
            Self::Handshake(_) => RefusalKind::Handshake,
            Self::Capacity => RefusalKind::Capacity,
            Self::StaticUnavailable => RefusalKind::StaticUnavailable,
            Self::ValueUnavailable => RefusalKind::ValueUnavailable,
        }
    }
}

#[cfg(test)]
impl RefusalKind {
    /// A refusal of this variant: `/api/f` for a path, `PUT` for a method,
    /// `GET, POST` for the allowed methods of a server function, `GET, HEAD`
    /// for the allowed methods of a resource, `64` for a limit,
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
            Self::LookupFailed => Refusal::LookupFailed,
            Self::PreconditionFailed => file(FileRefusal::PreconditionFailed),
            Self::RangeNotSatisfiable => file(FileRefusal::RangeNotSatisfiable { size: 6 }),
            Self::Unreadable => file(FileRefusal::Unreadable),
            Self::UnknownServerFn => Refusal::UnknownServerFn {
                path: "/api/f".to_owned(),
            },
            Self::MethodNotAllowed => Refusal::MethodNotAllowed {
                path: "/api/f".to_owned(),
                method: Method::PUT,
                allow: vec![Method::GET, Method::POST],
            },
            Self::UnlistedMethod => Refusal::UnlistedMethod {
                allow: vec![Method::GET, Method::HEAD],
            },
            Self::PayloadTooLarge => Refusal::PayloadTooLarge { limit: 64 },
            Self::BodyFailed => Refusal::BodyFailed,
            Self::Handshake => Refusal::Handshake(Requirement::VersionSupported),
            Self::Capacity => Refusal::Capacity,
            Self::StaticUnavailable => Refusal::StaticUnavailable,
            Self::ValueUnavailable => Refusal::ValueUnavailable,
        }
    }
}

/// The value of the `Allow` field of a response that allows `allow`: the
/// methods, in their order, separated by `, `.
fn allow_field(allow: &[Method]) -> String {
    allow
        .iter()
        .map(Method::as_str)
        .collect::<Vec<_>>()
        .join(", ")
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

/// The `LeptosOptions` that the application registered as a value of its
/// `WebAppConfig`, read with `HttpRequest::app_value` of `req`.
///
/// Without them the result is [`Refusal::MissingOptions`], and the first
/// such result in a process writes an error about it.
pub(crate) fn options(req: &HttpRequest) -> Result<LeptosOptions, Refusal> {
    static MISSING: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    req.app_value::<LeptosOptions>().cloned().ok_or_else(|| {
        MISSING.report(crate::diag::Level::Error, || {
            "leptos_ntex_unofficial: no `LeptosOptions` in the application configuration, so \
             the routes of this adapter that read them answer 500; register them with \
             `App::with_config(WebAppConfig::new().set_value(options))`"
                .to_owned()
        });
        Refusal::MissingOptions
    })
}

/// A request to a route of [`route`] that its handler has not yet admitted
/// to application code. The handler reads the native request through
/// [`Admission::http`] for what it decides before it needs application
/// code, and admits the request with [`Admission::enter`] where it needs
/// it. Only [`route`] makes one.
pub(crate) struct Admission {
    http: HttpRequest,
}

impl Admission {
    /// The native request.
    pub(crate) fn http(&self) -> &HttpRequest {
        &self.http
    }

    /// Admits the request to application code with [`enter`].
    ///
    /// # Errors
    ///
    /// The refusal of [`enter`].
    pub(crate) fn enter(self) -> Result<Entered, Refusal> {
        enter(&self.http)
    }
}

/// A request admitted to application code: [`process`] ran, and the native
/// request is registered in the request scope of its thread. Only [`enter`]
/// makes one.
pub(crate) struct Entered {
    http: HttpRequest,
    request: Request,
    scope: ScopeOfLives,
}

impl Entered {
    /// The native request.
    pub(crate) fn http(&self) -> &HttpRequest {
        &self.http
    }

    /// The request registered for application code.
    pub(crate) fn request(&self) -> Request {
        self.request.clone()
    }

    /// The request scope in which [`enter`] registered the request, as a
    /// life of the adapter that belongs to it holds it.
    pub(crate) fn scope(&self) -> ScopeOfLives {
        self.scope.clone()
    }

    /// The URL that the Leptos router of a page of the request reads, by
    /// [`PageUrl::of`](crate::render::PageUrl::of).
    ///
    /// # Errors
    ///
    /// [`Refusal::NotFound`] when `PageUrl::of` refuses the request.
    pub(crate) fn url(&self) -> Result<crate::render::PageUrl, Refusal> {
        crate::render::PageUrl::of(&self.http).map_err(|_| Refusal::NotFound)
    }
}

/// Admits `req` to application code: calls [`process`], then registers `req`
/// in the request scope that is current on this thread after
/// [`ensure_scope`](crate::request::ensure_scope).
///
/// # Errors
///
/// [`Refusal::MissingScope`] when no scope is open on this thread after
/// [`ensure_scope`](crate::request::ensure_scope); the cause is reported
/// once per process, by [`report_missing_scope`].
#[allow(
    clippy::disallowed_methods,
    reason = "the adapter registers the request of a handler here"
)]
pub(crate) fn enter(req: &HttpRequest) -> Result<Entered, Refusal> {
    process();
    crate::request::ensure_scope();
    match Request::try_new_in(None, req) {
        Ok((request, scope)) => Ok(Entered {
            http: req.clone(),
            request,
            scope,
        }),
        Err(error) => {
            report_missing_scope(&error);
            Err(Refusal::MissingScope)
        }
    }
}

/// Reports the runtime misconfiguration behind a [`RequestAccessError`] once
/// per process, through [`ReportOnce`](crate::diag::ReportOnce).
///
/// [`enter`] and [`work_without_scope`] share the one report, and whichever
/// meets the misconfiguration first makes it, so its text names the outcome
/// of both.
fn report_missing_scope(error: &RequestAccessError) {
    static REPORT: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    REPORT.report(crate::diag::Level::Error, || {
        format!(
            "leptos_ntex cannot serve requests: {error}. Outside a running ntex System the \
             adapter opens no request scope itself: open a `RequestScope` on this thread around \
             the work that serves requests or generates static pages; requests that need one \
             are answered with 500, and static paths are not generated without one"
        )
    });
}

/// The request scope that owns the static work started on this thread: the
/// scope that [`executor_scope`](crate::request::executor_scope) finds.
///
/// # Errors
///
/// The error of [`executor_scope`](crate::request::executor_scope).
pub(crate) fn work_scope() -> Result<ScopeId, RequestAccessError> {
    crate::request::executor_scope()
}

/// Reports `error`, the reason why static work found no request scope on its
/// thread to own it, by [`report_missing_scope`].
pub(crate) fn work_without_scope(error: &RequestAccessError) {
    report_missing_scope(error);
}

/// Why [`enter_synthetic`] gave no request.
#[derive(Debug)]
pub(crate) enum NotEntered {
    /// The route of the page is not a target of a request.
    Target,
    /// The request could not be registered in the scope that owns the
    /// render.
    Scope(RequestAccessError),
}

/// The request that a static render of `route` observes, which
/// [`static_render_request`](crate::synthetic::static_render_request)
/// builds, registered in `owner`, the request scope that owns the render,
/// whichever scope is current on this thread; with it, that scope as a life
/// of the adapter that belongs to it holds it, and the URL that the Leptos
/// router reads for it, [`PageUrl::new`](crate::render::PageUrl::new) of
/// `route` and the query of that request.
///
/// # Errors
///
/// [`NotEntered::Target`] when `static_render_request` refuses `route`;
/// [`NotEntered::Scope`] when `owner` is not open on this thread.
#[allow(
    clippy::disallowed_methods,
    reason = "the adapter registers the request of a static render here"
)]
pub(crate) fn enter_synthetic(
    owner: ScopeId,
    route: &RoutePath,
) -> Result<(Request, ScopeOfLives, crate::render::PageUrl), NotEntered> {
    let synthetic =
        crate::synthetic::static_render_request(route).map_err(|_| NotEntered::Target)?;
    let url = crate::render::PageUrl::new(route, synthetic.query_string());
    let (request, scope) =
        Request::try_new_in(Some(owner), &synthetic).map_err(NotEntered::Scope)?;
    Ok((request, scope, url))
}

/// The methods of a request that a route of the adapter takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Methods {
    /// `GET` and `HEAD`, which the same handler answers.
    GetAndHead,
    /// The one method.
    Only(Method),
    /// Every method: the handler answers each method itself.
    Any,
}

impl Methods {
    /// The methods of the route of a Leptos route listed for `method`:
    /// [`Methods::GetAndHead`] for `GET`, and [`Methods::Only`] the method
    /// otherwise.
    pub(crate) fn of(method: leptos_router::Method) -> Self {
        match method {
            leptos_router::Method::Get => Self::GetAndHead,
            method => Self::Only(crate::render::ntex_method(method)),
        }
    }

    /// The methods listed by this value, in their order; `None` for
    /// [`Methods::Any`].
    fn listed(&self) -> Option<Vec<Method>> {
        match self {
            Self::GetAndHead => Some(vec![Method::GET, Method::HEAD]),
            Self::Only(method) => Some(vec![method.clone()]),
            Self::Any => None,
        }
    }
}

/// The guard of a route of the adapter: it takes a request
/// whose method is one of its methods.
struct Listed(Vec<Method>);

impl ntex::web::guard::Guard for Listed {
    fn check(&self, request: &RequestHead) -> bool {
        self.0.contains(&request.method)
    }
}

/// The guard of a resource of [`Unlisted::ToFallback`]: it takes a request
/// whose method is one of its methods, and adds its methods to the end of
/// the [`Passed`] in the extensions of a request that it does not take.
struct ListedOrPassed(Vec<Method>);

impl ntex::web::guard::Guard for ListedOrPassed {
    fn check(&self, request: &RequestHead) -> bool {
        if self.0.contains(&request.method) {
            return true;
        }
        let mut extensions = request.extensions_mut();
        match extensions.get_mut::<Passed>() {
            Some(Passed(passed)) => passed.extend(self.0.iter().cloned()),
            None => {
                extensions.insert(Passed(self.0.clone()));
            }
        }
        false
    }
}

/// The guard of an [`NtexPattern`] against the paths that it misreads.
enum ReadAsWritten {
    /// Of a resource.
    Resource(NtexPattern),
    /// Of a scope.
    Prefix(NtexPattern),
}

impl ReadAsWritten {
    /// Of a resource; `None` when it takes every request.
    fn resource(pattern: &NtexPattern) -> Option<Self> {
        pattern
            .can_misread()
            .then(|| Self::Resource(pattern.clone()))
    }

    /// Of a scope; `None` when it takes every request.
    fn prefix(pattern: &NtexPattern) -> Option<Self> {
        pattern.can_misread().then(|| Self::Prefix(pattern.clone()))
    }
}

impl ntex::web::guard::Guard for ReadAsWritten {
    fn check(&self, request: &RequestHead) -> bool {
        let path = request.uri.path().as_str();
        match self {
            Self::Resource(pattern) => !pattern.resource_misreads(path),
            Self::Prefix(pattern) => !pattern.prefix_misreads(path),
        }
    }
}

/// The methods that the guards of the resources of [`Unlisted::ToFallback`]
/// that did not take a request added to its extensions: the methods of each
/// such guard, once for each time that a router of ntex asked it about the
/// request, in the order in which it asked. A router of ntex may ask one
/// guard about one request more than once.
struct Passed(Vec<Method>);

/// The methods of the [`Passed`] in the extensions of `req`, in their
/// order; none when it has no [`Passed`].
pub(crate) fn passed(req: &HttpRequest) -> Vec<Method> {
    req.extensions()
        .get::<Passed>()
        .map(|Passed(passed)| passed.clone())
        .unwrap_or_default()
}

/// A route of the adapter and the methods of a request that it takes.
pub(crate) struct Bound<St: State, In> {
    methods: Methods,
    route: Route<St, In>,
}

impl<St: State, In: 'static> Bound<St, In> {
    /// The route, with a guard that takes the methods of
    /// [`Methods::listed`], or without a guard of a method for
    /// [`Methods::Any`].
    pub(crate) fn into_route(self) -> Route<St, In> {
        match self.methods.listed() {
            Some(listed) => self.route.guard(Listed(listed)),
            None => self.route,
        }
    }
}

/// What a resource of [`resource`] does with a request whose method no
/// route of the resource takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unlisted {
    /// The resource does not take the request: the router that holds the
    /// resource goes on as though its pattern did not match the path of the
    /// request. Its guard adds the methods that its routes take to the
    /// [`Passed`] in the extensions of the request, which
    /// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
    /// reads.
    ToFallback,
    /// The resource answers the request with [`Refusal::UnlistedMethod`],
    /// whose `allow` holds the methods that its routes take.
    MethodNotAllowed,
}

/// A resource of the patterns of `pattern` whose routes are `routes`, each
/// with the guard of [`Bound::into_route`], in their order, and which does
/// with a request whose method no route takes what `unlisted` says. When a
/// route of `routes` is of [`Methods::Any`], the resource takes a request of
/// every method, whatever `unlisted` says. It has the guard that
/// [`ReadAsWritten::resource`] gives for `pattern`, when it gives one.
#[allow(clippy::disallowed_methods)]
pub(crate) fn resource<St: State, In: 'static>(
    pattern: &NtexPattern,
    routes: Vec<Bound<St, In>>,
    unlisted: Unlisted,
) -> impl WebServiceFactory<St, In> + use<St, In> {
    let listed = routes
        .iter()
        .map(|bound| bound.methods.listed())
        .collect::<Option<Vec<_>>>()
        .map(|lists| {
            let mut allow = Vec::new();
            for method in lists.into_iter().flatten() {
                if !allow.contains(&method) {
                    allow.push(method);
                }
            }
            allow
        });
    let mut routes: Vec<Route<St, In>> = routes.into_iter().map(Bound::into_route).collect();
    let mut resource = Resource::new(pattern.patterns());
    // Before the guard of the methods, which records them in the `Passed`
    // of a request that it does not take.
    if let Some(guard) = ReadAsWritten::resource(pattern) {
        resource = resource.guard(guard);
    }
    let resource = match (listed, unlisted) {
        (None, _) => resource,
        (Some(listed), Unlisted::ToFallback) => resource.guard(ListedOrPassed(listed)),
        (Some(allow), Unlisted::MethodNotAllowed) => {
            routes.push(unlisted_method(allow).into_route());
            resource
        }
    };
    resource.route(routes)
}

/// A scope of the patterns of `pattern`, with the guard that
/// [`ReadAsWritten::prefix`] gives for it, when it gives one.
#[allow(clippy::disallowed_methods)]
pub(crate) fn scope<St: State, In: 'static>(pattern: &NtexPattern) -> Scope<St, In> {
    let scope = Scope::new(pattern.patterns());
    match ReadAsWritten::prefix(pattern) {
        Some(guard) => scope.guard(guard),
        None => scope,
    }
}

/// The route that answers each request with [`Refusal::UnlistedMethod`]
/// of `allow`.
fn unlisted_method<St: State, In: 'static>(allow: Vec<Method>) -> Bound<St, In> {
    plain_route(Methods::Any, move |_, ()| {
        let allow = allow.clone();
        async move { Reply::refused(Refusal::UnlistedMethod { allow }, None) }
    })
}

/// What the handler of a route of the adapter receives of the body of its
/// request, which the route decides when it is built: the type of the
/// second argument of the handler.
pub(crate) trait BodyUse: Sized + 'static {
    /// What the handler receives of `body`, before the first poll of its
    /// work.
    fn given(body: &RequestBody) -> Self;
}

/// The handler reads the body: it receives the reader of
/// [`RequestBody::reader`].
impl BodyUse for Payload {
    fn given(body: &RequestBody) -> Self {
        body.reader()
    }
}

/// The handler does not read the body: it receives nothing of it.
impl BodyUse for () {
    fn given(_: &RequestBody) -> Self {}
}

/// Builds a route of the adapter for `methods` whose handler runs
/// application code.
///
/// When the route is built, [`process`] runs, then
/// [`registration_scope`](crate::request::registration_scope), which panics
/// as its rustdoc says, then `setup`, which gives the handler. Each request
/// is answered through [`plain_route`]: the handler receives it as an
/// [`Admission`], with what the [`BodyUse`] `B` gives of its body.
pub(crate) fn route<St, In, B, H, Fut>(methods: Methods, setup: impl FnOnce() -> H) -> Bound<St, In>
where
    St: State,
    In: 'static,
    B: BodyUse,
    H: Fn(Admission, B) -> Fut + 'static,
    Fut: Future<Output = Reply> + 'static,
{
    process();
    crate::request::registration_scope();
    let handler = setup();
    plain_route(methods, move |http, given| {
        handler(Admission { http }, given)
    })
}

/// The handler of a route of the adapter, with the type of its future erased.
type Handler<B> = Box<dyn Fn(HttpRequest, B) -> LocalBoxFuture<'static, Reply>>;

/// Builds a route of the adapter for `methods` that answers each request
/// with `handler`, through [`serve`], with the body of the request of
/// [`RequestBody::of_route`].
///
/// The handler receives the request and what the [`BodyUse`] `B` gives of
/// its body. The route holds the handler in an
/// [`AppHeld`](crate::owner::AppHeld).
pub(crate) fn plain_route<St, In, B, H, Fut>(methods: Methods, handler: H) -> Bound<St, In>
where
    St: State,
    In: 'static,
    B: BodyUse,
    H: Fn(HttpRequest, B) -> Fut + 'static,
    Fut: Future<Output = Reply> + 'static,
{
    let handler: Handler<B> = Box::new(move |req, given| Box::pin(handler(req, given)));
    Bound {
        methods,
        route: held(Rc::new(crate::owner::AppHeld::new(handler))),
    }
}

/// The route of [`plain_route`] for `handler`; one function for each
/// `St`, `In` and `B`, whichever the handler.
fn held<St: State, In: 'static, B: BodyUse>(
    handler: Rc<crate::owner::AppHeld<Handler<B>>>,
) -> Route<St, In> {
    bind(move |req, payload| {
        let handler = Rc::clone(&handler);
        let body = RequestBody::of_route(&req, payload);
        serve(req, body, move |req, given| handler(req, given))
    })
}

/// The future of [`answer`] of `req`, `body` and `handler` inside
/// [`diag::request`](crate::diag::request) of `req`.
pub(crate) fn serve<B, Fut>(
    req: HttpRequest,
    body: RequestBody,
    handler: impl FnOnce(HttpRequest, B) -> Fut,
) -> impl Future<Output = HttpResponse>
where
    B: BodyUse,
    Fut: Future<Output = Reply>,
{
    crate::diag::request(&req.clone(), answer(req, body, handler))
}

/// Answers `req`, whose body is `body`, with the reply of `handler`, called
/// with `req` and what the [`BodyUse`] `B` gives of `body`, which it takes
/// before the first poll of the returned future, and which
/// [`Reply::finish`] makes the response that ntex sends.
/// `handler` and [`Reply::finish`] run in
/// [`guarded`](crate::owner::guarded), inside
/// [`RequestBody::while_unread`] of `body`, and then
/// [`RequestBody::discard`] of `body` runs; once it returned,
/// [`RequestBody::read_once_released`] of `body` runs, given the connection
/// of `req`, and the response is returned. The answer is the reply of [`Refusal::ApplicationPanic`] when
/// `handler` or [`Reply::finish`] panic, when
/// [`RequestBody::while_unread`] gives [`BodyFailed::Panicked`], or when
/// [`RequestBody::discard`] returns `Err`; otherwise, when
/// [`RequestBody::while_unread`] gives [`BodyFailed::Errored`], it is the
/// reply of [`Refusal::BodyFailed`].
fn answer<B, Fut>(
    req: HttpRequest,
    body: RequestBody,
    handler: impl FnOnce(HttpRequest, B) -> Fut,
) -> impl Future<Output = HttpResponse>
where
    B: BodyUse,
    Fut: Future<Output = Reply>,
{
    let given = B::given(&body);
    let request = req.clone();
    let exit = body;
    let answer = crate::owner::guarded(move || async move {
        let reply = handler(req.clone(), given).await;
        reply.finish(&req)
    });
    async move {
        let answered = exit.while_unread(answer).await;
        let discarded = exit.discard().await;
        exit.read_once_released(request.io().cloned());
        let refusal = match (answered, discarded) {
            (Ok(Ok(response)), Ok(())) => return response,
            (Ok(Err(cause)), _) => Refusal::stopped(cause),
            (Err(BodyFailed::Panicked), _) => Refusal::ApplicationPanic,
            (_, Err(cause)) => Refusal::stopped(cause),
            (Err(BodyFailed::Errored), Ok(())) => Refusal::BodyFailed,
        };
        Reply::refused(refusal, None).finish(&request)
    }
}

/// Hands `handler` to ntex.
#[allow(
    clippy::disallowed_methods,
    reason = "the routes of the adapter hand their handlers to ntex here"
)]
fn bind<St, In, H, Fut>(handler: H) -> Route<St, In>
where
    St: State,
    In: 'static,
    H: Fn(HttpRequest, Payload) -> Fut + 'static,
    Fut: Future<Output = HttpResponse> + 'static,
{
    Route::<St, In>::new().to(
        move |req: HttpRequest, payload: ntex::web::types::Payload| {
            handler(req, payload.into_inner())
        },
    )
}
