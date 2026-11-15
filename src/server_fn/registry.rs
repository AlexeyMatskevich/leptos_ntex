//! Server-function registry: the one crate-wide `inventory`-backed map
//! and the public helpers used to query and register entries.

use ntex::http::Method as HttpMethod;
use ntex::web::HttpRequest;
use or_poisoned::OrPoisoned;
use server_fn::{
    ServerFn, ServerFnTraitObj,
    middleware::{BoxedService, Layer},
};
use std::{
    any::TypeId,
    collections::HashMap,
    fmt,
    sync::{Arc, LazyLock, Mutex, RwLock},
};

use crate::entry::{Refusal, terminating};
use crate::owner::{AppHeld, Bare, Boundary, bounded, bounded_body, caught};
use crate::server_fn::handlers::settle_form_redirect;
use crate::server_fn::request::NtexRequest;
use crate::server_fn::response::{NtexServerResponse, unreadable};
use crate::server_fn::websocket::Upgrading;
use bytes::Bytes;
use server_fn::{error::ServerFnErrorErr, middleware::Service};
use std::{future::Future, pin::Pin};

/// A server function as the registry holds it.
type Function = ServerFnTraitObj<NtexRequest, NtexServerResponse>;

/// Where an entry of the registry comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// The `inventory` registry, whose entries do not tell the type of their
    /// function.
    Collected,
    /// [`register_explicit`] of the type of this id.
    Explicit(TypeId),
}

impl Origin {
    /// Whether an entry of this origin that replaces an entry of `held` is
    /// known to hold another function.
    fn is_known_to_differ_from(self, held: Self) -> bool {
        match (held, self) {
            (Self::Collected, Self::Collected) => true,
            (Self::Explicit(held), Self::Explicit(new)) => held != new,
            (Self::Collected, Self::Explicit(_)) | (Self::Explicit(_), Self::Collected) => false,
        }
    }
}

/// The function of one method at a path, and where it comes from.
struct Entry {
    method: HttpMethod,
    function: Function,
    origin: Origin,
}

/// The path and the method at which an entry of another function replaced
/// an entry; its `Display` is the text of the report.
#[must_use]
struct Displaced {
    path: &'static str,
    method: HttpMethod,
}

impl fmt::Display for Displaced {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "two server functions are registered at {} {}; the one registered last serves it",
            self.method, self.path
        )
    }
}

/// The server functions of the adapter, by path and method.
pub(crate) struct Registry(RwLock<HashMap<&'static str, Vec<Entry>>>);

/// The registry of the process, collected from the `inventory` registry.
fn process_registry() -> &'static Registry {
    static COLLECTED: LazyLock<Collected> = LazyLock::new(|| {
        Collected::of(server_fn::inventory::iter::<Function>.into_iter().cloned())
    });
    COLLECTED.registry()
}

/// A registry collected from the `inventory` registry, and the replacements
/// that it has not reported yet.
pub(crate) struct Collected {
    registry: Registry,
    displaced: Mutex<Vec<Displaced>>,
}

impl Collected {
    /// Collects `functions` in the order of their iteration.
    pub(crate) fn of(functions: impl IntoIterator<Item = Function>) -> Self {
        let mut map = HashMap::new();
        let mut displaced = Vec::new();
        for function in functions {
            displaced.extend(put(&mut map, function, Origin::Collected));
        }
        Self {
            registry: Registry(RwLock::new(map)),
            displaced: Mutex::new(displaced),
        }
    }

    /// The registry, after a report of each replacement not reported yet.
    pub(crate) fn registry(&self) -> &Registry {
        let displaced = std::mem::take(&mut *self.displaced.lock().or_poisoned());
        for displaced in &displaced {
            report(displaced);
        }
        &self.registry
    }
}

impl Registry {
    /// Writes the function `T` as [`register_explicit`] says.
    pub(crate) fn register<T>(&self)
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
        let function = ServerFnTraitObj::new::<T>(|req| Box::pin(T::run_on_server(req)));
        let origin = Origin::Explicit(TypeId::of::<T>());
        let displaced = put(&mut self.0.write().or_poisoned(), function, origin);
        if let Some(displaced) = displaced {
            report(&displaced);
        }
    }

    /// The `(path, method)` pairs of the entries.
    pub(crate) fn paths(&self) -> Vec<(&'static str, HttpMethod)> {
        self.0
            .read()
            .or_poisoned()
            .iter()
            .flat_map(|(path, entries)| {
                entries
                    .iter()
                    .map(move |entry| (*path, entry.method.clone()))
            })
            .collect()
    }

    /// The function of the entry for `path` and `method`.
    fn lookup(&self, path: &str, method: &HttpMethod) -> Option<Function> {
        let guard = self.0.read().or_poisoned();
        let entries = guard.get(path)?;
        entries
            .iter()
            .find(|entry| entry.method == *method)
            .map(|entry| entry.function.clone())
    }

    /// The methods of the entries for `path`.
    fn methods(&self, path: &str) -> Vec<HttpMethod> {
        let mut methods = Vec::new();
        if let Some(entries) = self.0.read().or_poisoned().get(path) {
            for entry in entries {
                if !methods.contains(&entry.method) {
                    methods.push(entry.method.clone());
                }
            }
        }
        methods
    }
}

/// The one write of a registry: puts `function` at its path and method, in
/// place of the entry there; gives them when that entry is known to hold
/// another function.
fn put(
    map: &mut HashMap<&'static str, Vec<Entry>>,
    function: Function,
    origin: Origin,
) -> Option<Displaced> {
    let path = function.path();
    let method = function.method();
    let entries = map.entry(path).or_default();
    let entry = Entry {
        method: method.clone(),
        function,
        origin,
    };
    match entries.iter_mut().find(|held| held.method == method) {
        Some(held) => {
            let displaced = origin
                .is_known_to_differ_from(held.origin)
                .then_some(Displaced { path, method });
            *held = entry;
            displaced
        }
        None => {
            entries.push(entry);
            None
        }
    }
}

/// Reports `displaced` as an error through [`crate::diag::report`]. The caller
/// holds no lock or initialization of a registry: this runs a `tracing`
/// subscriber of the application.
fn report(displaced: &Displaced) {
    let message = || displaced.to_string();
    #[cfg(test)]
    crate::checkpoint::noted(
        crate::checkpoint::Observed::ServerFnDisplaced,
        crate::checkpoint::Key::path(std::path::Path::new(displaced.path)),
        message,
    );
    crate::diag::report(crate::diag::Level::Error, message);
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
///
/// The function registered last for a path and method serves them. When this
/// call replaces a function of another type that this function registered,
/// the adapter reports one error that names the method and the path. Calling
/// it again with the same type, or replacing a function of the `inventory`
/// registry, is not reported: an entry of that registry does not tell the type
/// of its function. Two `#[server]` declarations of one path and method are
/// reported once, at the first use of the registry, and the one that
/// `inventory` yields last serves them.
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
    process_registry().register::<T>();
}

/// Returns an iterator over the `(path, method)` pairs of every server
/// function that has been registered with this integration.
pub fn server_fn_paths() -> impl Iterator<Item = (&'static str, HttpMethod)> {
    process_registry().paths().into_iter()
}

pub(crate) fn lookup_server_fn(path: &str, method: &HttpMethod) -> Option<Function> {
    process_registry().lookup(path, method)
}

pub(crate) fn server_fn_methods(path: &str) -> Vec<HttpMethod> {
    process_registry().methods(path)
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
/// of each middleware at its first run with a request that it can read, and
/// again at its next such run when that wrapping panicked. A panic of
/// application code in a run of the service, in a poll of its future, or in
/// the `size` of the body of its response is reported once, and the future of
/// the service returns the response that
/// [`PanicResponse`](crate::PanicResponse) gives, the answer to a panic,
/// unless it cannot read the request, as the next paragraph says. A panic in
/// a poll of that body after the service returned its response is reported
/// once and ends the body with an error. A panic in the destructor of a value
/// of the application that the future of the service holds, when the caller
/// drops that future before or after its first poll, or that the body of its
/// response holds, when the caller drops that body, is reported once and does
/// not leave the drop, and the reactive Owner that was current where the drop
/// began is current again after it.
///
/// The service reads the request when it is run, and its future reads the
/// request again, with the response that the function and its middleware
/// returned, once they have returned that response or stopped with such a
/// panic. When one of these reads fails, on another thread or after the scope
/// of the request closed, the response of the service is unavailable:
/// [`NtexServerResponse::try_take`] of it returns the error.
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
/// # Status and body
///
/// The section "Status" of the documentation of
/// [`ResponseOptions`](crate::ResponseOptions) gives how the handlers of
/// this crate send a response whose status, set through `ResponseOptions`
/// or given by the evaluation of a stored file, is `204`, `205` or `304`,
/// and what they answer in place of a response to which the rules of that
/// section give an informational status (`1xx`).
///
/// The service returns the response of the function with its body, and the
/// response of the middleware of the function with the status and the body
/// that the middleware gave it, also when that status is `204`, `205`, `304`
/// or `103`. When the service answers a panic of application code, it returns
/// the response that the documentation of
/// [`PanicResponse`](crate::PanicResponse) gives, with the body of that
/// response also when its status is `204`, `205` or `304`.
///
/// The handler that runs the service decides the status with which it
/// returns a response of the service, after the service returns it. A
/// response with the status `204`, `205` or `304` has no content (RFC 9110,
/// sections 6.4.1, 15.3.6 and 15.4.5). Before a handler returns, with the
/// status `204` or `304`, a response of the service, it is to put
/// `ResponseBody::Other(Body::None)` in place of the body of that response
/// with `Response::map_body`. Before a handler returns, with the status
/// `205`, a response of the service, it is to put
/// `ResponseBody::Other(Body::Empty)` in place of the body of that response
/// with `Response::map_body`. The function `without_content` of the example
/// below does both. A handler returns the answer to a panic, which
/// [`PanicResponse::is_answer`](crate::PanicResponse::is_answer) tells
/// apart, with the status that the documentation of `PanicResponse` gives
/// it, and so with `without_content` when that status is `204`, `205` or
/// `304`, as the function `no_content` of the example below does. A handler
/// is not to return a response of the service with an informational status,
/// which is not the status of a final response (RFC 9110, section 15.2).
///
/// `Response::set_body` of ntex 3.12.3 puts the body that it is given in
/// `ResponseBody::Body`. When the `Compress` middleware of ntex 3.12.3 has
/// chosen a content coding for a response, which it does not for a response
/// with the status `101` or `204` or with a `Content-Encoding` field, it
/// hands `ResponseBody::Other(Body::None)` and
/// `ResponseBody::Other(Body::Empty)` on as they are and puts any other body,
/// `ResponseBody::Body` among them, inside its encoder (`Encoder::response`).
/// A middleware of the application that wraps the handler can put another
/// body in place of the body that the handler returns; what it hands to ntex
/// is up to that middleware.
///
/// In the following, a response of the service has a body of known length
/// when the handler set its status on a response of the function whose
/// body has a known length, or when the middleware of the function or the
/// `PanicResponse` of the answer to a panic gave it its status and a body of
/// known length. Over HTTP/1.1, the HTTP/1 service of ntex 3.12.3 sends a
/// response of the service that a handler of the application, with no
/// middleware of the application around it, returns with its body as follows:
///
/// - With the status `204` and a body of known length, the head carries
///   neither `Content-Length` nor `Transfer-Encoding`, and the bytes of the
///   body follow the head. A client that sent its next request on the same
///   connection reads those bytes where the status line of the response to
///   that request is to begin.
/// - With the status `304` and a body of known length, the head carries a
///   `Content-Length` of the length of the body, and the bytes of the body
///   follow the head. A client that sent its next request on the same
///   connection reads those bytes where the status line of the response to
///   that request is to begin, since a `304` has no body whatever its
///   `Content-Length` (RFC 9112, section 6.3).
/// - With the status `205` and a body of known length, the head carries a
///   `Content-Length` of the length of the body, and a client that sent its
///   next request on the same connection reads the bytes of the body that
///   follow the head as the content of the `205`.
/// - With the status `101` or `103` that the handler set on the streamed
///   body of the function, or the status `103` that the middleware of the
///   function gave its streamed body without turning chunked coding off, the
///   head carries `Transfer-Encoding: chunked`, which a server must not send
///   in a response with an informational status (RFC 9112, section 6.1), and
///   the chunks of the body follow the head up to the last chunk.
///
/// Over HTTP/1.1, when a handler of the application, with no middleware of
/// the application around it, sets the status `204` or `304` on the response
/// of the function and puts `ResponseBody::Other(Body::None)` in place of its
/// body of known length with `Response::map_body`, the HTTP/1 service of
/// ntex 3.12.3 sends a head that carries neither `Content-Length` nor
/// `Transfer-Encoding`, and the response to the next request on the
/// connection follows that head at once. Over HTTP/1.1, when a handler of the
/// application, with no middleware of the application around it, sets the
/// status `205` on the response of the function and puts
/// `ResponseBody::Other(Body::Empty)` in place of its body of known length
/// with `Response::map_body`, the HTTP/1 service of ntex 3.12.3 sends a head
/// that carries `Content-Length: 0`, and the response to the next request on
/// the connection follows that head at once.
///
/// ```
/// use leptos_ntex_unofficial::{NtexRequest, PanicResponse, get_server_fn_service};
/// use ntex::http::{
///     StatusCode,
///     body::{Body, ResponseBody},
/// };
/// use ntex::web::{HttpRequest, HttpResponse, types::Payload};
///
/// async fn no_content(req: HttpRequest, payload: Payload) -> HttpResponse {
///     let Some(mut service) = get_server_fn_service(req.path(), req.method()) else {
///         return HttpResponse::NotFound().build();
///     };
///     let response = service
///         .run(NtexRequest::from((req, payload.into_inner())))
///         .await
///         .take();
///     if PanicResponse::is_answer(&response) {
///         let status = response.status();
///         return match status.as_u16() {
///             204 | 205 | 304 => without_content(response, status),
///             _ => response,
///         };
///     }
///     without_content(response, StatusCode::NO_CONTENT)
/// }
///
/// /// `response` with `status`, which is `204`, `205` or `304`, and
/// /// without its body.
/// fn without_content(mut response: HttpResponse, status: StatusCode) -> HttpResponse {
///     *response.status_mut() = status;
///     let body = if status == StatusCode::RESET_CONTENT {
///         Body::Empty
///     } else {
///         Body::None
///     };
///     response.map_body(|_, _| ResponseBody::Other(body))
/// }
/// # for (status, empty) in [(204, false), (205, true), (304, false)] {
/// #     let status = StatusCode::from_u16(status).unwrap();
/// #     let response = without_content(HttpResponse::Ok().body("content"), status);
/// #     assert_eq!(response.status(), status);
/// #     match response.body() {
/// #         ResponseBody::Other(Body::Empty) => assert!(empty),
/// #         ResponseBody::Other(Body::None) => assert!(!empty),
/// #         _ => panic!("the body of {status} is not ResponseBody::Other"),
/// #     }
/// # }
/// # let _ = no_content;
/// ```
///
/// # Form redirect
///
/// The service runs the function inside a service of its own, inside the
/// middleware of the function. When `Res::redirect` of [`NtexServerResponse`]
/// set the status `302` and a `Location` on the response of the function, as
/// `server_fn` does to send a request whose `Accept` contains `text/html`
/// back to the page of its form, that service settles the redirect before the
/// middleware gets the response. It reads the `Location` against the origin
/// of the request: none when the request has more than one `Host` field line,
/// and otherwise the scheme and the host that `HttpRequest::connection_info`
/// gives for it. ntex 4.8 takes them from the request and its `WebAppConfig`,
/// the one given to `App::with_config` or, without that call, the one of the
/// `SharedCfg` of the listener:
///
/// - The scheme is the one of the request target when it has one, otherwise
///   `https` after `WebAppConfig::set_secure` and `http` without it.
/// - The host is the host and port of the request target when it has them,
///   otherwise the `Host` value when it is a `host[:port]`, otherwise the host
///   of the configuration: `localhost:8080`, or the one given to
///   `WebAppConfig::set_host`.
/// - `Forwarded`, `X-Forwarded-Proto` and `X-Forwarded-Host` take part only
///   when `WebAppConfig::set_forwarded` gave a policy that trusts them, and
///   then come first.
///
/// The `Location` is then settled:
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
            chain: AppHeld::new(None),
        },
    ))
}

/// The service that the handlers of this crate dispatch for `server_fn`:
/// [`chain`] of the function and the middleware that its middleware factory
/// gives at this call.
pub(crate) fn dispatched(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
) -> BoxedService<NtexRequest, NtexServerResponse> {
    let middleware = server_fn.middleware();
    chain(server_fn, &middleware)
}

/// The service of [`get_server_fn_service`]: [`chain`] of `server_fn` and its
/// middleware, built at the first run that gets that far, inside the
/// boundary of [`Shielded::run`], and held in an [`AppHeld`].
struct Shielded {
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    chain: AppHeld<Option<BoxedService<NtexRequest, NtexServerResponse>>>,
}

impl Service<NtexRequest, NtexServerResponse> for Shielded {
    /// Runs the chain under the Owner and the observer of its caller, in
    /// [`caught`], [`bounded`] and [`bounded_body`] at
    /// [`Boundary::Service`]; when one of them returns `Err`, the response
    /// is that of [`Refusal::ApplicationPanic`]. The response goes out
    /// through [`terminating`]. A request or a response that it cannot read
    /// gives an unavailable response.
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(ServerFnErrorErr) -> Bytes,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        let head = match req.beside(HttpRequest::clone) {
            Ok(head) => head,
            Err(error) => return unreadable(error),
        };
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
        Box::pin(async move {
            let ran = match run {
                Ok(run) => run.await,
                Err(stopped) => Err(stopped),
            };
            head.with(|request| {
                let answered = match ran.map(NtexServerResponse::try_take) {
                    Ok(Ok(response)) => bounded_body(Bare::Caller, Boundary::Service, response),
                    Ok(Err(error)) => return NtexServerResponse::unavailable(error),
                    Err(stopped) => Err(stopped),
                };
                let response =
                    answered.unwrap_or_else(|cause| Refusal::stopped(cause).response(request));
                NtexServerResponse::of(terminating(request, response))
            })
            .unwrap_or_else(NtexServerResponse::unavailable)
        })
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
    /// [`settle_form_redirect`]; a request that it cannot read gives an
    /// unavailable response.
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(ServerFnErrorErr) -> Bytes,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        let head = match req.beside(HttpRequest::clone) {
            Ok(head) => head,
            Err(error) => return unreadable(error),
        };
        let run = self.0.run(req);
        Box::pin(async move {
            let mut response = run.await;
            match head
                .with(|request| response.with_mut(|native| settle_form_redirect(native, request)))
            {
                Ok(_) => response,
                Err(error) => NtexServerResponse::unavailable(error),
            }
        })
    }
}

#[cfg(test)]
#[path = "registry_specs.rs"]
mod specs;
