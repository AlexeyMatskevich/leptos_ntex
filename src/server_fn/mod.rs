//! Ntex-backed server-function runtime.
//!
//! Hosts the ntex-specific [`server_fn::server::Server`] backend
//! ([`NtexServerFnBackend`]), the [`any_spawner::CustomExecutor`]
//! implementation ([`NtexExecutor`]), the request/response newtypes,
//! and the public registry + dispatcher helpers.

pub(crate) mod handlers;
pub(crate) mod registry;
pub(crate) mod request;
pub(crate) mod response;
pub(crate) mod websocket;

use ntex::http::Payload;
use ntex::web::HttpRequest;
use server_fn::{
    error::{FromServerFnError, ServerFnErrorErr},
    server::Server,
};
use std::future::Future;

pub use handlers::{handle_server_fns, handle_server_fns_with_context};
pub use registry::{get_server_fn_service, register_explicit, server_fn_paths};
pub use request::NtexRequest;
pub use response::NtexServerResponse;

/// `any_spawner::CustomExecutor` impl that delegates task spawning to
/// `ntex::rt`.
///
/// This makes Leptos's reactive tasks run on whatever ntex runtime the app
/// was compiled against (tokio / compio / default neon), so Suspense work
/// and router navigations stay on the same arbiter as the request that
/// triggered them instead of bouncing onto a separate thread pool.
///
/// Installed automatically from [`generate_route_list`](crate::generate_route_list)
/// and friends. Installation itself does not require a running arbiter;
/// spawning work does require an active ntex runtime, except for the tasks of
/// the route walk that the documentation of
/// [`generate_route_list`](crate::generate_route_list) defines.
///
/// Any other task spawned through it is not tied to the request that spawned
/// it and may run after the response of that request ended.
/// The adapter polls the task without making a reactive Owner current; a
/// future that makes its own Owner current when it is polled, as the future
/// of `leptos::task::spawn` does, runs under that Owner.
///
/// A panic of the task ends the task and is reported once. When the task was
/// spawned in one of the reactive scopes of a request listed below, in the
/// reactive scope of the render of a page of a static route, or in the
/// reactive scope of the calls of
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// into the application outside the render of a page, the panic also stops
/// that scope while the scope exists.
///
/// The reactive scopes of a request are the following, each with the values
/// that hold it; the scope exists while one of them holds it:
///
/// - The scope of a page that
///   [`handle_response_inner`](crate::handle_response_inner),
///   [`render_app_async_with_context`](crate::render_app_async_with_context)
///   or
///   [`render_app_to_stream_with_context`](crate::render_app_to_stream_with_context)
///   renders, or of the shell that
///   [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
///   renders: the response while the adapter builds it, and its body while
///   it is sent.
/// - The scope of a dispatch of a server function by the handlers of this
///   crate: the response while the adapter builds it, and its body while it
///   is sent.
/// - The scope of a file that
///   [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
///   serves: the call of its `additional_context` callback.
/// - In each of these scopes, a task of the `Server::spawn` of
///   [`NtexServerFnBackend`] that keeps the scope, until the task ends.
///
/// What holds the scope when it stops sees the stop:
///
/// - While the adapter builds the response, the request is answered with
///   the response that [`PanicResponse`](crate::PanicResponse) gives.
/// - While the body of the response is sent, the body ends with an error,
///   after the headers.
/// - A task of `Server::spawn` that keeps the scope is cancelled, as
///   [`NtexServerFnBackend`] says.
/// - When only such tasks hold the scope, the answer stays as it is.
///
/// While the static generation of a page renders it, a stop of the scope of
/// that render fails the render: each cache miss that waits for the
/// generation is answered with the response that
/// [`PanicResponse`](crate::PanicResponse) gives, and `try_generate` lists the
/// path of the page among its failures. While `try_generate` runs, a stop of
/// the scope of its calls into the application makes it list each static
/// route whose paths it has not resolved yet, and each path whose generation
/// it has not waited for, among its failures, as
/// [`StaticGenerationError::failures`](crate::StaticGenerationError::failures)
/// says.
pub struct NtexExecutor;

// `any_spawner` takes no answer from an executor, so a task that
// `crate::owner::spawn` refuses is only destroyed, as that function says.
impl any_spawner::CustomExecutor for NtexExecutor {
    fn spawn(&self, fut: any_spawner::PinnedFuture<()>) {
        let _refused = crate::owner::spawn(fut, crate::owner::Life::current().as_ref());
    }

    fn spawn_local(&self, fut: any_spawner::PinnedLocalFuture<()>) {
        let _refused = crate::owner::spawn(fut, crate::owner::Life::current().as_ref());
    }

    fn poll_local(&self) {}
}

/// The server-function backend used by `#[server]` macros to target the
/// ntex integration.
///
/// Pass this as the `server = leptos_ntex_unofficial::NtexServerFnBackend`
/// argument on the `#[server]` attribute so that the server function is
/// dispatched through the ntex runtime.
///
/// A task that the backend's `Server::spawn` starts while
/// [`handle_response_inner`](crate::handle_response_inner) renders a page,
/// while [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
/// renders its shell or serves a file, in a dispatch of a server function by
/// the handlers of this crate, while a static route renders a page, while
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// calls the `additional_context` callback outside the render of a page, or
/// while a regeneration function of a static page is called runs inside the
/// reactive scope of that request, render or call. It keeps that scope, with
/// its contexts and `on_cleanup` hooks, until the task ends, also after the
/// response was completed or dropped, `try_generate` returned or the stream
/// of the regeneration function was dropped. A task of the route walk that
/// the documentation of [`generate_route_list`](crate::generate_route_list)
/// defines goes as that documentation says. A panic of any other task that
/// `Server::spawn` started outside the reactive scopes above ends the task
/// and is reported once.
///
/// A panic of the task while it keeps one of the reactive scopes that
/// [`NtexExecutor`] names is reported once and stops that scope, and
/// [`NtexExecutor`] says what sees the stop.
///
/// When a panic stops the reactive scope of a request that the task keeps,
/// the task is cancelled: its future is dropped at the next poll of the task
/// without being polled, and a task whose future was not polled yet does not
/// run. A panic in a call or a poll of application code that the adapter
/// makes in that scope stops it, including the poll of another task that
/// keeps it; [`NtexExecutor`] says when a panic of a task that it spawned in
/// the scope does.
///
/// In a dispatch of a WebSocket server function by the handlers of this
/// crate, the tasks spawned through `Server::spawn` are cancelled when the
/// connection that `try_into_websocket` of [`NtexRequest`] prepared for the
/// handshake of that dispatch is released: for example when the function or
/// its middleware answers the handshake over HTTP, when the client leaves
/// before the answer, and when an upgraded connection stops exchanging
/// messages. Detecting a transport disconnect can be delayed while input is
/// paused.
pub struct NtexServerFnBackend;

impl<Error, InputStreamError, OutputStreamError> Server<Error, InputStreamError, OutputStreamError>
    for NtexServerFnBackend
where
    Error: FromServerFnError + Send + Sync,
    InputStreamError: FromServerFnError + Send + Sync,
    OutputStreamError: FromServerFnError + Send + Sync,
{
    type Request = NtexRequest;
    type Response = NtexServerResponse;

    fn spawn(future: impl Future<Output = ()> + Send + 'static) -> Result<(), Error> {
        use futures::FutureExt;
        let scope = leptos::context::use_context::<websocket::ConnectionScope>();
        let future = async move {
            if let Some(scope) = scope {
                futures::pin_mut!(future);
                futures::select_biased! {
                    _ = scope.cancelled.fuse() => {},
                    _ = future.fuse() => {},
                }
            } else {
                future.await;
            }
        };
        let started = match crate::owner::Life::current() {
            Some(life) => {
                let held = life.hold(future);
                crate::owner::spawn(
                    Box::pin(async move {
                        let _ = held.await;
                    }),
                    Some(&life),
                )
            }
            None => crate::owner::spawn(Box::pin(future), None),
        };
        started.map_err(|crate::owner::Refused| {
            Error::from_server_fn_error(ServerFnErrorErr::ServerError(
                "Server::spawn did not start the task: it was called while the adapter ends a \
                 reactive scope on this thread"
                    .to_owned(),
            ))
        })
    }
}

/// Decomposes an ntex request and its payload into a [`NtexRequest`] (which
/// owns the payload so the server-fn runtime can consume it) and a clone of
/// the request head for your own inspection (headers, method, URI, app
/// state, etc.).
///
/// Mirrors the `leptos_axum::generate_request_and_parts` helper. Because
/// ntex's [`HttpRequest`] already represents the head and is cheap to clone
/// (it is internally reference-counted), this is a simple convenience.
///
/// ```no_run
/// use ntex::http::Payload;
/// use ntex::web::HttpRequest;
/// use leptos_ntex_unofficial::generate_request_and_parts;
///
/// fn example(req: HttpRequest, payload: Payload) {
///     let (server_fn_req, head) = generate_request_and_parts(req, payload);
///     let _ = head.headers().get("authorization");
///     // pass `server_fn_req` to the server-fn runtime
///     drop(server_fn_req);
/// }
/// ```
pub fn generate_request_and_parts(
    req: HttpRequest,
    payload: Payload,
) -> (NtexRequest, HttpRequest) {
    let head = req.clone();
    (NtexRequest::from((req, payload)), head)
}
