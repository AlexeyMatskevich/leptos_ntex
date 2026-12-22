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
///
/// A route of this crate for server functions keeps no function from its own
/// registration: it looks up the function of a request in the registry as the
/// registry is at the time of the request, also after a call of this function
/// that follows the registration of the routes. A route of
/// [`handle_server_fns`](crate::handle_server_fns) or of
/// [`handle_server_fns_with_context`](crate::handle_server_fns_with_context)
/// is registered at a pattern of the application, not at the paths of the
/// functions, so this holds at every path that the route takes. A call of
/// this function registers no route: the rustdoc of
/// [`LeptosRoutes`](crate::LeptosRoutes) says which paths the routes
/// registered for the paths of server functions have.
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
/// of each middleware at its first run with a request that it can read and
/// does not answer with the `413` of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit),
/// and again at its next such run when that wrapping panicked. A panic of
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
/// size `BodySize::Stream`, chunked coding of that head
/// (`ResponseHead::no_chunking`) is turned on, also when the function or its
/// middleware turned it off, unless the status of the response is
/// informational (`1xx`) or `204`, `205` or `304`; for those statuses it
/// stays as the function or its middleware set it. The HTTP/1 encoder of
/// ntex 4.13 uses chunked coding only in a response to a request of HTTP/1.1.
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
/// sections 6.4.1, 15.3.6 and 15.4.5). The HTTP/1 service of ntex 4.13 sends
/// neither the body nor a `Content-Length` or `Transfer-Encoding` line of a
/// response with the status `204` or `304`, and sends a `205` with
/// `Content-Length: 0` and without its body. Under the `Compress` middleware
/// of ntex 4.13, a `205` or a `304` whose body is streamed or has a known
/// length of at least 1 KiB can get a `Content-Encoding`. To keep `Compress`
/// from adding one, a handler puts, with `Response::map_body`,
/// `ResponseBody::Other(Body::Empty)` in place of the body of a `205`, as the
/// function `reset` of the example below does, and
/// `ResponseBody::Other(Body::None)` in place of that of a `304`. A handler
/// returns the answer to a panic, which
/// [`PanicResponse::is_answer`](crate::PanicResponse::is_answer) tells
/// apart, with the status that the documentation of `PanicResponse` gives
/// it, and so with `reset` when that status is `205`, as the function
/// `reset_content` of the example below does.
///
/// A handler is not to return a response of the service with an
/// informational status, which is not the status of a final response (RFC
/// 9110, section 15.2). The HTTP/1 service of ntex 4.13 answers `500` with an
/// empty body in place of such a response other than `101`, and sends a
/// `101` without `Content-Length` and `Transfer-Encoding` lines and serves no
/// next request on its connection.
///
/// The `Compress` middleware of ntex 4.13 decides by the size of a body, not
/// by the variant of `ResponseBody` that holds it (`Encoder::response`), so
/// a `304` whose body `Response::set_body` replaces with `Body::None` gets no
/// `Content-Encoding` from it either. A middleware of the application that
/// wraps the handler can put another body in place of the body that the
/// handler returns; what it hands to ntex is up to that middleware.
///
/// ```
/// use leptos_ntex_unofficial::{NtexRequest, PanicResponse, get_server_fn_service};
/// use ntex::http::{
///     StatusCode,
///     body::{Body, ResponseBody},
/// };
/// use ntex::web::{HttpRequest, HttpResponse, types::Payload};
///
/// async fn reset_content(req: HttpRequest, payload: Payload) -> HttpResponse {
///     let Some(mut service) = get_server_fn_service(req.path(), req.method()) else {
///         return HttpResponse::NotFound().build();
///     };
///     let response = service
///         .run(NtexRequest::from((req, payload.into_inner())))
///         .await
///         .take();
///     if PanicResponse::is_answer(&response) && response.status() != StatusCode::RESET_CONTENT {
///         return response;
///     }
///     reset(response)
/// }
///
/// /// `response` with the status `205` and without its body.
/// fn reset(mut response: HttpResponse) -> HttpResponse {
///     *response.status_mut() = StatusCode::RESET_CONTENT;
///     response.map_body(|_, _| ResponseBody::Other(Body::Empty))
/// }
/// # let response = reset(HttpResponse::Ok().body("content"));
/// # assert_eq!(response.status(), StatusCode::RESET_CONTENT);
/// # assert!(matches!(response.body(), ResponseBody::Other(Body::Empty)));
/// # let _ = reset_content;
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
/// as one over HTTP/2 can, and otherwise the scheme and the host that
/// `HttpRequest::connection_info` gives for it. ntex 4.13 takes them from the
/// request and its `WebAppConfig`, the one given to `App::with_config` or,
/// without that call, the one of the `SharedCfg` of the listener:
///
/// - The scheme is the one of the request target, or the `:scheme` of a
///   request over HTTP/2, when there is one, otherwise
///   `https` after `WebAppConfig::set_secure` and `http` without it.
/// - The host is the host and port of the request target, or of the
///   `:authority` of a request over HTTP/2, when there is one,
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
///   names its path and query. When the scheme of that origin is `http` or
///   `https`, a port that is empty or the decimal number `80` or `443`
///   respectively counts in both authorities as no port. When each byte of
///   the reference that the `Location` names is printable ASCII other than
///   space (`!` to `~`), its first byte is `/` and its second byte, if it has
///   one, is neither `/` nor `\`, the `Location` becomes that reference,
///   without a final `?` that is its only `?`.
/// - Otherwise the `Location` is removed, and the response gets back the
///   status that it had before the first call of `Res::redirect` on it.
///
/// The service leaves the `Location` and the status that a middleware of the
/// function sets on its response, also through `Res::redirect`, as they are.
///
/// For a request whose `Accept` contains `text/html`, `server_fn` 0.8.13
/// gives `Res::redirect` the value that `Req::referer` of [`NtexRequest`]
/// gives it for the request, or `/` when that is none. To a value that is an
/// absolute URL, it first appends after an error of the function the query
/// pairs `__path` and `__err`, which carry the path of the function and its
/// error, and removes these pairs after a success. A value that is a path it
/// gives as it is. So when the function fails, `server_fn` adds these pairs
/// neither to the `/` that it gives without such a value nor to a value that
/// is a path.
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

pub(crate) use within::WithinLimit;

/// [`WithinLimit`], in a module of its own so that no code outside it makes
/// one but [`WithinLimit::of`].
mod within {
    use super::{HttpRequest, Refusal};
    use crate::config::{content_length_exceeds, server_fn_config};

    /// Evidence that the declared length of the body of a request does not
    /// exceed the payload limit of server functions; only
    /// [`WithinLimit::of`] makes one, and the chain of a function is built
    /// and run only with one.
    pub(crate) struct WithinLimit(());

    impl WithinLimit {
        /// The evidence for `req`, or [`Refusal::PayloadTooLarge`] with the
        /// limit of `server_fn_config(req)` when `content_length_exceeds(req,
        /// limit)`.
        pub(crate) fn of(req: &HttpRequest) -> Result<Self, Refusal> {
            let limit = server_fn_config(req).payload_limit;
            if content_length_exceeds(req, limit) {
                Err(Refusal::PayloadTooLarge { limit })
            } else {
                Ok(Self(()))
            }
        }
    }
}

/// The chain of a server function that [`dispatched`] built.
pub(crate) struct Dispatched(BoxedService<NtexRequest, NtexServerResponse>);

impl Dispatched {
    /// Runs the chain for `request`.
    pub(crate) fn run(
        &mut self,
        request: NtexRequest,
        _: &WithinLimit,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        self.0.run(request)
    }
}

/// [`chain`] of `server_fn` and the middleware that its middleware factory
/// gives at this call.
pub(crate) fn dispatched(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    _: &WithinLimit,
) -> Dispatched {
    let middleware = server_fn.middleware();
    Dispatched(chain(server_fn, &middleware))
}

/// The service of [`get_server_fn_service`]: the chain of `server_fn` that
/// [`dispatched`] builds at the first run that gets that far, inside the
/// boundary of [`Shielded::run`], and held in an [`AppHeld`].
struct Shielded {
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    chain: AppHeld<Option<Dispatched>>,
}

impl Service<NtexRequest, NtexServerResponse> for Shielded {
    /// Runs the chain under the Owner and the observer of its caller, or
    /// takes the refusal of [`WithinLimit::of`], in [`caught`] at
    /// [`Boundary::Service`], which takes `req` on every path and destroys
    /// it for a refusal; the future of the chain runs in [`bounded`] and the
    /// body of its response in [`bounded_body`], and an `Err` of any of them
    /// gives the response of [`Refusal::ApplicationPanic`]. The future builds
    /// every response but an unavailable one and sends it out through
    /// [`terminating`].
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
        let started = caught(Bare::Caller, Boundary::Service, || {
            match head.with(WithinLimit::of) {
                Ok(Ok(within)) => Ok(Ok(chain
                    .get_or_insert_with(|| dispatched(server_fn.clone(), &within))
                    .run(req, &within))),
                Ok(Err(refusal)) => {
                    drop(req);
                    Ok(Err(refusal))
                }
                Err(error) => {
                    drop(req);
                    Err(error)
                }
            }
        });
        let started = match started {
            Ok(Ok(started)) => Ok(started.map(|run| bounded(Bare::Caller, Boundary::Service, run))),
            Ok(Err(error)) => return unreadable(error),
            Err(stopped) => Err(stopped),
        };
        Box::pin(async move {
            let ended = match started {
                Ok(Ok(run)) => run.await.map(Ok),
                Ok(Err(refusal)) => Ok(Err(refusal)),
                Err(stopped) => Err(stopped),
            };
            head.with(|request| {
                let answered = match ended {
                    Ok(Ok(response)) => match response.try_take() {
                        Ok(response) => bounded_body(Bare::Caller, Boundary::Service, response),
                        Err(error) => return NtexServerResponse::unavailable(error),
                    },
                    Ok(Err(refusal)) => Ok(refusal.response(request)),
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
fn chain(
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
