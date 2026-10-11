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
use server_fn::{error::FromServerFnError, server::Server};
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
/// spawning work does require an active ntex runtime.
pub struct NtexExecutor;

impl any_spawner::CustomExecutor for NtexExecutor {
    fn spawn(&self, fut: any_spawner::PinnedFuture<()>) {
        ntex::rt::spawn(crate::owner::OwnerContextFuture::from_pin(fut));
    }

    fn spawn_local(&self, fut: any_spawner::PinnedLocalFuture<()>) {
        ntex::rt::spawn(crate::owner::OwnerContextFuture::from_pin(fut));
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
/// of the regeneration function was dropped.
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
        match crate::owner::Life::current() {
            Some(life) => {
                ntex::rt::spawn(life.hold(future));
            }
            None => {
                ntex::rt::spawn(crate::owner::OwnerContextFuture::new(future));
            }
        }
        Ok(())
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
