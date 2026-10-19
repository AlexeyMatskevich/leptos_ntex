//! Server-function registry: the one crate-wide `inventory`-backed map
//! and the public helpers used to query and register entries.

use ntex::http::Method as HttpMethod;
use or_poisoned::OrPoisoned;
use server_fn::{
    Protocol, ServerFn, ServerFnTraitObj,
    middleware::{BoxedService, Layer},
};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, RwLock},
};

use crate::entry::{Refusal, terminating};
use crate::owner::{Bare, Boundary, Stopped, bounded, bounded_body, caught};
use crate::server_fn::handlers::settle_form_redirect;
use crate::server_fn::request::NtexRequest;
use crate::server_fn::response::NtexServerResponse;
use crate::server_fn::websocket::Upgrading;
use bytes::Bytes;
use send_wrapper::SendWrapper;
use server_fn::{error::ServerFnErrorErr, middleware::Service};
use std::{future::Future, pin::Pin};

/// Indexes server functions by their `&'static str` path, so per-request
/// lookup doesn't need to allocate a `String` to build the map key.
/// Multiple methods under the same path are supported by a small `Vec`
/// (typical server-fn apps have one method per path).
pub(crate) type LazyServerFnMap<Req, Res> =
    LazyLock<RwLock<HashMap<&'static str, Vec<(HttpMethod, ServerFnTraitObj<Req, Res>)>>>>;

pub(crate) static REGISTERED_SERVER_FUNCTIONS: LazyServerFnMap<NtexRequest, NtexServerResponse> =
    LazyLock::new(|| {
        let mut map = HashMap::new();
        for obj in server_fn::inventory::iter::<ServerFnTraitObj<NtexRequest, NtexServerResponse>>
            .into_iter()
        {
            let entries = map.entry(obj.path()).or_insert_with(Vec::new);
            // Dedup the inventory pass on `(path, method)` too — NOT just
            // `register_explicit`. Two inventory entries colliding on the same
            // path+method (a duplicate `submit!`, an aliased endpoint) would
            // otherwise accumulate as duplicate `server_fn_paths()` rows and
            // duplicate route registrations, and a later `register_explicit`
            // would replace only the first slot, orphaning the rest.
            upsert(entries, obj.method(), obj.clone());
        }
        RwLock::new(map)
    });

/// Inserts or replaces the entry for `(path, method)` in a path's method Vec,
/// last-writer-wins — the single write-site invariant that keeps both the
/// `inventory` init and [`register_explicit`] from accumulating duplicate
/// `(path, method)` slots. Mirrors the reference `server_fn` axum/actix maps,
/// which key on `(path, method)` and `insert`.
fn upsert(
    entries: &mut Vec<(
        HttpMethod,
        ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    )>,
    method: HttpMethod,
    obj: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
) {
    match entries.iter_mut().find(|(m, _)| *m == method) {
        Some(slot) => slot.1 = obj,
        None => entries.push((method, obj)),
    }
}

/// Explicitly registers a server function with this integration.
///
/// On native targets you normally do not need to call this — the
/// `#[server]` macro emits an `inventory::submit!` entry, and this crate
/// reads the entries of the `inventory` registry as the documentation of
/// [`NtexServerFnBackend`](crate::NtexServerFnBackend) says, so a
/// `#[server(server = NtexServerFnBackend)]` function is registered without
/// this call. Call this function only on platforms where `inventory`
/// does not work (wasm/edge runtimes like Cloudflare Workers or Deno
/// Deploy), or when you need to register a type defined outside the normal
/// macro flow.
pub fn register_explicit<T>()
where
    T: ServerFn<
            Server: server_fn::server::Server<
                T::Error,
                T::InputStreamError,
                T::OutputStreamError,
                Request = NtexRequest,
                Response = NtexServerResponse,
            >,
        > + 'static,
{
    let obj = ServerFnTraitObj::new::<T>(|req| Box::pin(T::run_on_server(req)));
    let method = T::Protocol::METHOD;
    let mut guard = REGISTERED_SERVER_FUNCTIONS.write().or_poisoned();
    let entries = guard.entry(T::PATH).or_default();
    // Idempotent and last-writer-wins via the shared `upsert`: a repeated or
    // explicit registration REPLACES the entry for that `(path, method)`
    // instead of appending a duplicate. Without this, an explicit registration
    // on a native target where `inventory` already populated the map would be
    // dead (the first match wins in `lookup_server_fn`) and `server_fn_paths()`
    // would emit duplicates.
    upsert(entries, method, obj);
}

/// Returns an iterator over the `(path, method)` pairs of every server
/// function that has been registered with this integration.
pub fn server_fn_paths() -> impl Iterator<Item = (&'static str, HttpMethod)> {
    let paths: Vec<_> = REGISTERED_SERVER_FUNCTIONS
        .read()
        .or_poisoned()
        .iter()
        .flat_map(|(path, entries)| entries.iter().map(move |(m, _)| (*path, m.clone())))
        .collect();
    paths.into_iter()
}

pub(crate) fn lookup_server_fn(
    path: &str,
    method: &HttpMethod,
) -> Option<ServerFnTraitObj<NtexRequest, NtexServerResponse>> {
    let guard = REGISTERED_SERVER_FUNCTIONS.read().or_poisoned();
    let entries = guard.get(path)?;
    entries
        .iter()
        .find(|(m, _)| m == method)
        .map(|(_, f)| f.clone())
}

pub(crate) fn server_fn_methods(path: &str) -> Vec<HttpMethod> {
    let mut methods = Vec::new();
    if let Some(entries) = REGISTERED_SERVER_FUNCTIONS.read().or_poisoned().get(path) {
        for (method, _) in entries {
            if !methods.contains(method) {
                methods.push(method.clone());
            }
        }
    }
    methods
}

/// Returns the service of the server function registered at the given path
/// and method, which runs the function with the middlewares attached to it.
///
/// Intended for advanced compositions: a handler of the application that
/// runs the service of a server function itself.
///
/// For a WebSocket server function, the service decides whether it switches the
/// connection by the rule that the rustdoc of `try_into_websocket` of
/// [`NtexRequest`] gives; when it upgrades the connection, it does so before
/// its future completes. Return the response of the service from the handler.
/// When the service does not switch the connection, it does not apply the
/// status and the header fields of the
/// [`ResponseOptions`](crate::ResponseOptions) of the context to the response
/// that it returns; applying them to that response is up to the handler that
/// runs the service, unless that response is the answer to a panic that the
/// next paragraph gives, which
/// [`PanicResponse::is_answer`](crate::PanicResponse::is_answer) tells apart
/// and which the handler returns as it is.
///
/// The service runs the function and its middleware under the reactive Owner
/// and observer that are current where the service is run and its future and
/// the body of its response are polled. It wraps the function in the `layer`
/// of each middleware at its first run, and again at its next run when that
/// wrapping panicked. A panic of application code in a run of the service, in
/// a poll of its future, or in the `size` of the body of its response is
/// reported once, and the future of the service returns the response that
/// [`PanicResponse`](crate::PanicResponse) gives, the answer to a panic. A
/// panic in a poll of that body after the service returned its response is
/// reported once and ends the body with an error. A panic in the destructor
/// of a value of the application that the future of the service holds, when
/// the caller drops that future before or after its first poll, or that the
/// body of its response holds, when the caller drops that body, is reported
/// once and does not leave the drop, and the reactive Owner that was current
/// where the drop began is current again after it.
///
/// The body of the response of the service holds the connection of the
/// request for which the service runs, when that request came over HTTP/1.0
/// or HTTP/1.1, and terminates that connection when a poll of the body yields
/// an error, before it returns the error, also when the handler polls that
/// body itself.
///
/// The head of the response of the service carries no `Transfer-Encoding`
/// and no `Content-Length` line. When the body of that response reports the
/// size `BodySize::Stream`, the chunked coding of that head
/// (`ResponseHead::no_chunking`) is set as follows:
///
/// - for a request of HTTP/1.0, chunked coding is turned off and the
///   connection type of the head is `ConnectionType::Close`;
/// - for a request of HTTP/1.1 or HTTP/2, chunked coding is turned on, also
///   when the function or its middleware turned it off, unless the status of
///   the response is informational (`1xx`) or `204`, `205` or `304`; for
///   those statuses it stays as the function or its middleware set it.
///
/// # Form redirect
///
/// The service runs the function inside a service of its own, inside the
/// middleware of the function. When `Res::redirect` of [`NtexServerResponse`]
/// set the status `302` and a `Location` on the response of the function, as
/// `server_fn` does to send a request whose `Accept` contains `text/html`
/// back to the page of its form, that service settles the redirect before the
/// middleware gets the response. It reads the `Location` against the origin
/// of the request, the scheme and the host that ntex's `ConnectionInfo` gives
/// for it (see the crate-level "Proxy headers" note):
///
/// - A `Location` that begins with `/` names itself; an absolute URI whose
///   scheme and authority equal those of that origin, ignoring ASCII case,
///   names its path and query. When each byte of the reference that the
///   `Location` names is printable ASCII other than space (`!` to `~`), its
///   first byte is `/` and its second byte, if it has one, is neither `/` nor
///   `\`, the `Location` becomes that reference, without a final `?` that is
///   its only `?`.
/// - Otherwise the `Location` is removed, and the response gets back the
///   status that it had before the first call of `Res::redirect` on it.
///
/// The service leaves the `Location` and the status that a middleware of the
/// function sets on its response, also through `Res::redirect`, as they are.
pub fn get_server_fn_service(
    path: &str,
    method: &HttpMethod,
) -> Option<BoxedService<NtexRequest, NtexServerResponse>> {
    crate::entry::process();
    let server_fn = lookup_server_fn(path, method)?;
    let ser = server_fn.clone().boxed().ser;
    Some(BoxedService::new(
        ser,
        Shielded {
            server_fn,
            chain: None,
        },
    ))
}

/// The service that the handlers of this crate dispatch for the server
/// function registered at `path` and `method`: [`chain`] of the function and
/// its middleware.
pub(crate) fn dispatched(
    path: &str,
    method: &HttpMethod,
) -> Option<BoxedService<NtexRequest, NtexServerResponse>> {
    let server_fn = lookup_server_fn(path, method)?;
    let middleware = server_fn.middleware();
    Some(chain(server_fn, &middleware))
}

/// The service of [`get_server_fn_service`]: [`chain`] of `server_fn` and its
/// middleware, built at the first run that gets that far, inside the
/// boundary of [`Shielded::run`].
struct Shielded {
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    chain: Option<BoxedService<NtexRequest, NtexServerResponse>>,
}

impl Service<NtexRequest, NtexServerResponse> for Shielded {
    /// Runs the chain under the Owner and the observer of its caller, in
    /// [`caught`], [`bounded`] and [`bounded_body`] at
    /// [`Boundary::Service`]; when one of them returns `Err`, the response
    /// is that of [`Refusal::ApplicationPanic`]. The response goes out
    /// through [`terminating`].
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(ServerFnErrorErr) -> Bytes,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        let request = req.0.0.clone();
        let Self { server_fn, chain } = self;
        let run = caught(Bare::Caller, Boundary::Service, || {
            chain
                .get_or_insert_with(|| {
                    let middleware = server_fn.middleware();
                    self::chain(server_fn.clone(), &middleware)
                })
                .run(req)
        })
        .map(|run| bounded(Bare::Caller, Boundary::Service, run));
        Box::pin(SendWrapper::new(async move {
            let answered = match run {
                Ok(run) => run.await.and_then(|response| {
                    bounded_body(Bare::Caller, Boundary::Service, response.take())
                }),
                Err(stopped) => Err(stopped),
            };
            let response = answered
                .unwrap_or_else(|Stopped::Panicked| Refusal::ApplicationPanic.response(&request));
            NtexServerResponse::from(terminating(&request, response))
        }))
    }
}

/// Builds the service that runs `server_fn` with `middleware`: the service of
/// the function inside [`FormRedirects`], with each layer of `middleware`
/// wrapped around the service built so far, in the order of the list, so the
/// first layer is the innermost, and `Upgrading` of `super::websocket` around
/// all of them.
pub(crate) fn chain(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    middleware: &[Arc<dyn Layer<NtexRequest, NtexServerResponse>>],
) -> BoxedService<NtexRequest, NtexServerResponse> {
    let service = middleware.iter().fold(
        FormRedirects::around(server_fn.boxed()),
        |service, layer| layer.layer(service),
    );
    Upgrading::around(service)
}

/// The service of a server function that settles the form redirect of its
/// response: the service around the function itself, inside the middleware of
/// the function, that [`chain`] builds. Built only by
/// [`FormRedirects::around`], which is private to this module; [`chain`]
/// places it.
struct FormRedirects(BoxedService<NtexRequest, NtexServerResponse>);

impl FormRedirects {
    /// `service`, the service of a server function itself, inside a
    /// [`FormRedirects`].
    fn around(
        service: BoxedService<NtexRequest, NtexServerResponse>,
    ) -> BoxedService<NtexRequest, NtexServerResponse> {
        BoxedService::new(service.ser, Self(service))
    }
}

impl Service<NtexRequest, NtexServerResponse> for FormRedirects {
    /// Runs the inner service and returns its response after
    /// [`settle_form_redirect`].
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(ServerFnErrorErr) -> Bytes,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        let request = req.0.0.clone();
        let run = self.0.run(req);
        Box::pin(SendWrapper::new(async move {
            let mut response = run.await;
            settle_form_redirect(&mut response, &request);
            response
        }))
    }
}
