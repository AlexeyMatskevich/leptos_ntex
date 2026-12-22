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

use crate::request::RequestAccessError;

pub use handlers::{handle_server_fns, handle_server_fns_with_context};
pub use registry::{get_server_fn_service, register_explicit, server_fn_paths};
pub use request::NtexRequest;
pub use response::NtexServerResponse;

/// The `any_spawner::CustomExecutor` impl of the adapter.
///
/// It spawns on `ntex::rt` neither a task of the route walk that the
/// documentation of [`generate_route_list`](crate::generate_route_list)
/// defines, nor a task that the documentation of
/// [`RequestScope`](crate::RequestScope) says is destroyed without being run.
///
/// The tasks that it spawns on `ntex::rt` run on whatever ntex runtime the
/// app was compiled against, so Suspense work and router navigations stay on
/// the same arbiter as the request that triggered them instead of bouncing
/// onto a separate thread pool.
///
/// The rustdoc of [`try_init_executor`](crate::try_init_executor) says what
/// installs this executor, and when. Installation itself does not require a
/// running arbiter; spawning a task on `ntex::rt` does require an active
/// ntex runtime, and the adapter reports as an error a task that ntex refuses
/// when it is spawned.
///
/// A task that it spawns on `ntex::rt` is not tied to the request that
/// spawned it and may run after the response of that request ended.
/// The adapter makes no reactive Owner current in a poll of the task; a
/// future that makes its own Owner current when it is polled, as the future
/// of `leptos::task::spawn` does, runs under that Owner.
///
/// A panic of the task ends the task and is reported once. When the task was
/// spawned in one of the reactive scopes of a request listed below, in the
/// reactive scope of the render of a page of a static route, in the scope of
/// a regeneration function of a static page defined below, or in one of the
/// reactive scopes of the calls of
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// into the application outside the render of a page defined below, the
/// panic also stops that scope while the scope exists. A panic of
/// application code that the adapter calls or polls in one of these scopes
/// stops that scope as well, and is reported once.
///
/// The reactive scopes of a request are the following, each with the values
/// that hold it; the scope exists while one of them holds it, and the
/// documentation of [`RequestScope`](crate::RequestScope) says which closes
/// of the `RequestScope` that it belongs to end it earlier, and which leave
/// it until the process exits:
///
/// - The scope of a page that
///   [`handle_response_inner`](crate::handle_response_inner) renders, or that a
///   route built by one of the `render_app_*` functions, such as
///   [`render_app_to_stream`](crate::render_app_to_stream), renders, or of the
///   shell that a route built by
///   [`file_and_error_handler`](crate::file_and_error_handler) or
///   [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
///   renders: the response while the adapter builds it, and its body while it
///   is sent.
/// - The scope of a dispatch of a server function by the handlers of this
///   crate: the response while the adapter builds it, and its body while it
///   is sent.
/// - The scope of a file that
///   [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
///   serves: the call of its `additional_context` callback.
/// - In each of these scopes, a task of the `Server::spawn` of
///   [`NtexServerFnBackend`] that keeps the scope, until the task ends.
///
/// The destructor of work that a page registered with
/// `SharedContext::defer_stream` and that its render had not begun to await
/// when the scope of the page ended may run after the `on_cleanup` hooks of
/// that scope, when the reactive Owner of the page is no longer current:
/// Leptos destroys such work with the shared context of the page.
///
/// A client that ends or resets the connection of a request over HTTP/1
/// whose head does not have the upgrade flag ends none of these scopes by
/// itself: the adapter does not watch that connection. While the adapter
/// builds the response, the HTTP/1 service of ntex 4.13 does not drop the
/// future of the handler for it, so the work goes on to its answer, as for a
/// client that stays. While the body of the response waits for its next
/// chunk, that service drops the body once it finds the connection no longer
/// active, or once it has read the end of the stream of the client, holds no
/// undecoded byte of the connection and does not keep half-closed
/// connections; while undecoded bytes hold the read backpressure, ntex reads
/// neither that end nor a reset. The rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says when the end or a reset of the connection before the end of the
/// request body drops the work. For a request with the upgrade flag, the
/// rustdoc of `try_into_websocket` of [`NtexRequest`] says when they drop the
/// work of a WebSocket server function.
///
/// Over HTTP/2 the adapter watches neither the stream of a request nor its
/// connection; ntex-h2 4.10, with which the HTTP/2 service of ntex 4.13 serves
/// a connection, decides what ends. That service waits for the handler and
/// sends the body of the response inside the one call that ntex-h2 makes of
/// it for the head of the request. ntex-h2 drops that call once it has
/// decoded a `RST_STREAM` of the client for the stream, and once it fails
/// the streams of the connection, as it does when it finds that the client
/// ended the connection or that the connection failed. With the call it
/// drops the future of the handler while the adapter builds the response,
/// and the body of the response while the body waits for its next chunk or
/// while a chunk of it is written.
///
/// While the write backpressure of ntex-io 4.10
/// ([`IoConfig::set_write_backpressure`](ntex::io::IoConfig::set_write_backpressure))
/// is on for the connection, as when the client does not read the
/// connection, the write of a chunk waits until that backpressure ends, also
/// while the flow-control windows of the client are open, and
/// ntex-dispatcher 4.6 pauses the decoding of the frames of the connection,
/// so a `RST_STREAM` of the client can stay undecoded.
/// [`IoConfig::set_write_timeout`](ntex::io::IoConfig::set_write_timeout),
/// which is off by default, bounds each such wait: when it expires, the body
/// of the response is dropped. While it is off, neither of these limits of
/// ntex-h2 ends such a wait:
/// [`Http2ServiceConfig::set_capacity_timeout`](ntex::http::h2::Http2ServiceConfig::set_capacity_timeout),
/// 5 seconds by default, bounds only the wait of a write for a flow-control
/// window, and ntex-dispatcher 4.6, while the other time limits of ntex-io
/// are at their defaults, takes the timeout of a keep-alive ping that the
/// client does not answer
/// ([`Http2ServiceConfig::set_ping_timeout`](ntex::http::h2::Http2ServiceConfig::set_ping_timeout),
/// 10 seconds by default) only for a connection without a call in flight.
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
/// path of the page among its failures. A stop of that scope after the
/// render reaches neither the publication of the page nor its regeneration.
///
/// The regeneration functions of a static page are called, and their streams
/// polled, under the reactive Owner of the render that installed them, so
/// they read its contexts and register their `on_cleanup` hooks on it. Each
/// function has a scope of its own, though, for the stop above: the scope of
/// a regeneration function, which the call of the function and the polls of
/// its stream run in, and which exists while its stream, or a task of the
/// `Server::spawn` of [`NtexServerFnBackend`] that keeps the scope, holds it;
/// the documentation of [`RequestScope`](crate::RequestScope) says which
/// closes of the `RequestScope` that it belongs to end it earlier, and which
/// leave it until the process exits. A stop of that scope
/// drops the stream, or leaves the function without one when it stops in
/// the call of the function, so its events no longer render the page again,
/// and the other regeneration streams of the page go on. A stop
/// of the scope of the render or of another regeneration function does not
/// stop it. Without a [`StaticRoutePolicy`](crate::StaticRoutePolicy), when
/// the render that installed the regeneration functions of a page published
/// the page, a stop of the scope of one of these functions, or of each of
/// them, in the call of the function leaves what that render hands to
/// `try_generate`, or to the cache miss for which it rendered the page, as it
/// is when each function returns its stream: `try_generate` counts the page
/// among its completed pages. The polls of a task that this
/// executor starts in the scope of a regeneration function run in that scope
/// as well while they run under the Owner of the render, as the polls of the
/// future of `leptos::task::spawn` do; a panic of a task spawned there after
/// the scope ended stops neither the scope of the render nor that of another
/// regeneration function.
///
/// The calls of `try_generate` into the application outside the render of a
/// page run under one reactive Owner, in a scope for its call of the
/// `additional_context` callback and in a scope for each static route whose
/// paths it resolves, in which it resolves them and starts the generation of
/// each of them. When the scope of the call of the callback stops during that
/// call, `try_generate` resolves the paths of no route and lists each static
/// route among its failures; a stop of that scope after the call stops no
/// route. While `try_generate` runs, a stop of the scope of a route makes it
/// list the route, when it has not resolved its paths yet, and each path of
/// the route whose generation it has not waited for, among its failures, as
/// [`StaticGenerationError::failures`](crate::StaticGenerationError::failures)
/// says; the other routes go on.
#[non_exhaustive]
pub struct NtexExecutor;

/// Starts `task` by [`crate::owner::spawn`] in the place of the caller.
/// `any_spawner` takes no answer from an executor, so a task that ntex
/// refused is reported here.
fn start(task: any_spawner::PinnedLocalFuture<()>) {
    use crate::owner::{Life, Refused, spawn};
    match spawn(task, Life::here()) {
        Ok(()) | Err(Refused::Ending) => {}
        Err(Refused::NoRuntime) => crate::diag::report(crate::diag::Level::Error, || {
            "NtexExecutor did not start a task: no ntex runtime runs on this thread, or the one \
             that runs is stopping"
                .to_owned()
        }),
    }
}

impl any_spawner::CustomExecutor for NtexExecutor {
    fn spawn(&self, fut: any_spawner::PinnedFuture<()>) {
        start(fut);
    }

    fn spawn_local(&self, fut: any_spawner::PinnedLocalFuture<()>) {
        start(fut);
    }

    fn poll_local(&self) {}
}

/// A value of [`NtexExecutor`], named by either of its public paths, can be
/// passed to `any_spawner::Executor::init_custom_executor`:
///
/// ```no_run
/// fn install(
///     root: leptos_ntex_unofficial::NtexExecutor,
///     module: leptos_ntex_unofficial::server_fn::NtexExecutor,
/// ) {
///     let _ = any_spawner::Executor::init_custom_executor(root);
///     let _ = any_spawner::Executor::init_custom_executor(module);
/// }
/// ```
///
/// and code outside this crate can construct it by neither path, either as a
/// unit struct:
///
/// ```compile_fail
/// let _ = any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::NtexExecutor);
/// ```
///
/// ```compile_fail
/// let _ = any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::server_fn::NtexExecutor);
/// ```
///
/// or with braces:
///
/// ```compile_fail
/// let _ = any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::NtexExecutor {});
/// ```
///
/// ```compile_fail
/// let _ = any_spawner::Executor::init_custom_executor(leptos_ntex_unofficial::server_fn::NtexExecutor {});
/// ```
#[cfg(doctest)]
pub struct ExecutorConstruction;

/// The server-function backend used by `#[server]` macros to target the
/// ntex integration.
///
/// Pass this as the `server = leptos_ntex_unofficial::NtexServerFnBackend`
/// argument on the `#[server]` attribute so that the server function is
/// dispatched through the ntex runtime.
///
/// Name this backend on every `#[server]` function of the binary. The
/// handlers of this crate find the server function of a request among the
/// functions of [`register_explicit`] and the entries that the `inventory`
/// registry of `server_fn` holds for the request and response types of this
/// backend, and server_fn 0.8.13 keeps one registry for all pairs of
/// request and response types (its `inventory::Collect` implementation for
/// `ServerFnTraitObj`). This crate therefore reads the entry of a function
/// of another backend as an entry of this one, and a request to the path of
/// that function calls it through the types of this backend, which is
/// undefined behavior. The functions of another Leptos server integration
/// linked into the same binary are in that registry too, so such a binary
/// is not supported.
/// server_fn_macro 0.8.12, which expands `#[server]`, gives a function a
/// backend of the `axum` or the `actix` module of `server_fn` in place of the
/// backend that `server =` names when its `ssr` feature and one of its
/// `axum`, `actix` and `generic` features are enabled.
///
/// The handlers of this crate run a function of this backend without a check
/// of authentication, of a CSRF token or of the `Origin` field; the rustdoc of
/// [`LeptosRoutes`](crate::LeptosRoutes) says where the application makes
/// these checks.
///
/// A task that the backend's `Server::spawn` starts in one of the reactive
/// scopes of a request that [`NtexExecutor`] lists, while a static route
/// renders a page, or while
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// calls the `additional_context` callback or resolves the paths of a static
/// route outside the render of a page runs inside the reactive scope of that
/// request, render, call or route. A task that it
/// starts in the scope of a regeneration function of a static page that
/// [`NtexExecutor`] defines runs under the reactive Owner of the render that
/// installed the function, inside the scope of the function. The task keeps
/// its scope, with its contexts and `on_cleanup` hooks, until the task ends
/// or the [`RequestScope`](crate::RequestScope) that the scope belongs to
/// ends it, as the documentation of `RequestScope` says, also after the
/// response was completed or dropped, `try_generate` returned or the stream
/// of the regeneration function was dropped. When the ntex runtime of the
/// thread stops while the task waits, under Neon and under Tokio alike, it
/// destroys the future of the task, and the reactive scope that the task
/// keeps ends while the requests of the scope of that thread can still be
/// read. A task of the
/// route walk that the documentation of
/// [`generate_route_list`](crate::generate_route_list) defines goes as that
/// documentation says. A panic of any other task that `Server::spawn` started
/// outside the scopes above ends the task and is reported once.
/// `Server::spawn` returns an error for a task that ntex refuses when it is
/// spawned, as ntex-rt 4.12 does when no runtime runs on the calling thread.
///
/// A panic of the task while it keeps one of the reactive scopes that
/// [`NtexExecutor`] names, or the scope of a regeneration function that it
/// defines, is reported once and stops that scope, and [`NtexExecutor`] says
/// what sees the stop.
///
/// When a panic stops the reactive scope of a request that the task keeps,
/// the task is cancelled: its future is dropped at the next poll of the task
/// without being polled, and a task whose future was not polled yet does not
/// run. When a scope closed in the root future of a System, as the
/// documentation of [`RequestScope`](crate::RequestScope) names it, ends the
/// reactive scope of a request while the task keeps that scope and waits
/// after a poll, the task is cancelled too: its future is dropped without
/// being polled again.
/// A panic in a call or a poll of application code that the adapter makes
/// in that scope stops it, including the poll of another task that
/// keeps it; [`NtexExecutor`] says when a panic of a task that it spawned in
/// the scope does. A task whose future was not polled yet when a panic of
/// application code stops the reactive scope of the render of a page of a
/// static route, a scope of the calls of `try_generate` into the application
/// or the scope of a regeneration function, which [`NtexExecutor`] defines,
/// while the task keeps that scope, does not run.
///
/// In a dispatch of a WebSocket server function by the handlers of this crate,
/// the tasks spawned through `Server::spawn` are cancelled when the connection
/// that `try_into_websocket` of [`NtexRequest`] prepared for the handshake of
/// that dispatch is released while the ntex runtime of its thread runs: for
/// example when the service of the function
/// drops that connection and returns its response without the upgrade, when the
/// client leaves before the answer, and when the task of an upgraded connection
/// stops waiting for the function after the exchange of messages ended, which
/// the rustdoc of `try_into_websocket` states. Detecting a transport disconnect
/// can be delayed while the input of the function stays full. The rustdoc of
/// `try_into_websocket` also states how a panic in the reactive scope of such
/// a dispatch, and the close of a `RequestScope` that ends that reactive
/// scope, change the Close frame of its upgraded connection.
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
                    _ = scope.cancelled().fuse() => {},
                    _ = future.fuse() => {},
                }
            } else {
                future.await;
            }
        };
        let started = match crate::owner::Life::current() {
            Some(life) => {
                let held = life.hold(future);
                crate::owner::spawn(Box::pin(held.map(|_| ())), Some(life.place()))
            }
            None => crate::owner::spawn(Box::pin(future), crate::owner::Life::here()),
        };
        started.map_err(|refused| {
            let text = match refused {
                crate::owner::Refused::Ending => {
                    "Server::spawn did not start the task: it was called while the adapter ends a \
                     reactive scope on this thread"
                }
                crate::owner::Refused::NoRuntime => {
                    "Server::spawn did not start the task: no ntex runtime runs on this thread, \
                     or the one that runs is stopping"
                }
            };
            Error::from_server_fn_error(ServerFnErrorErr::ServerError(text.to_owned()))
        })
    }
}

/// Decomposes an ntex request and its payload into a [`NtexRequest`] (which
/// owns the payload so the server-fn runtime can consume it) and a clone of
/// the request head for your own inspection (headers, method, URI, app
/// state, etc.).
///
/// Because ntex's [`HttpRequest`] already represents the head and is cheap
/// to clone (it is internally reference-counted), this is a simple
/// convenience.
///
/// # Errors
///
/// The error of [`NtexRequest::try_new`].
///
/// ```no_run
/// use ntex::http::Payload;
/// use ntex::web::HttpRequest;
/// use leptos_ntex_unofficial::{RequestAccessError, generate_request_and_parts};
///
/// fn example(req: HttpRequest, payload: Payload) -> Result<(), RequestAccessError> {
///     let (server_fn_req, head) = generate_request_and_parts(req, payload)?;
///     let _ = head.headers().get("authorization");
///     // pass `server_fn_req` to the server-fn runtime
///     drop(server_fn_req);
///     Ok(())
/// }
/// ```
pub fn generate_request_and_parts(
    req: HttpRequest,
    payload: Payload,
) -> Result<(NtexRequest, HttpRequest), RequestAccessError> {
    let head = req.clone();
    Ok((NtexRequest::try_new(req, payload)?, head))
}
