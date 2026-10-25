//! Server-function request dispatch: the one builder of the routes of server
//! functions, [`server_fn_route`], behind the catch-all
//! [`handle_server_fns`] / [`handle_server_fns_with_context`] entry points
//! and the routes that `LeptosRoutes` registers for the path of each
//! function, and the settlement of the form redirect of a server function.

use leptos::context::provide_context;
use ntex::http::{
    Payload, Uri,
    header::{self, HeaderValue},
};
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use or_poisoned::OrPoisoned;
use server_fn::{ServerFnTraitObj, middleware::BoxedService};

use crate::config::{PayloadTooLarge, content_length_exceeds, server_fn_config};
use crate::entry::{Admission, Bound, Methods, Refusal, Reply};
use crate::response::ResponseOptions;
use crate::server_fn::registry::{dispatched, lookup_server_fn, server_fn_methods};
use crate::server_fn::request::{NtexRequest, carries_connection};
use crate::server_fn::response::{NtexServerResponse, Redirected};
use crate::server_fn::websocket::Requirement;

/// What the chain of a server function returned. Built only by
/// [`run_chain`].
pub(crate) struct ChainOutput(NtexServerResponse);

impl ChainOutput {
    /// The response that the chain returned.
    pub(crate) fn into_response(self) -> HttpResponse {
        self.0.take()
    }
}

/// Runs `service`, the chain of a server function, for `req`, whose body is
/// `payload`.
async fn run_chain(
    service: &mut BoxedService<NtexRequest, NtexServerResponse>,
    req: HttpRequest,
    payload: Payload,
) -> ChainOutput {
    ChainOutput(service.run(NtexRequest::from((req, payload))).await)
}

/// What the request of a server function and the response of its chain are
/// marked with once the chain returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Marks {
    /// [`websocket::detached`](super::websocket::detached) holds for the
    /// request.
    detached: bool,
    /// [`crate::entry::is_panic_answer`] holds for the response.
    panic_answer: bool,
    /// The request carries [`PayloadTooLarge`].
    overflow: bool,
    /// The requirement that a refused handshake of the request missed.
    requirement: Option<Requirement>,
}

/// How the handler of a server function answers once its chain returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    /// With [`Reply::detached`].
    Detached,
    /// With the response of the chain as it is.
    PanicAnswer,
    /// With [`Refusal::PayloadTooLarge`].
    PayloadTooLarge,
    /// With [`Refusal::Handshake`] of the requirement.
    Handshake(Requirement),
    /// With the response of the chain and the fields of the application.
    Chain,
}

impl Marks {
    /// The marks of `request` and of `output`, what its chain returned.
    fn of(request: &HttpRequest, output: &ChainOutput) -> Self {
        Self {
            detached: super::websocket::detached(request),
            panic_answer: crate::entry::is_panic_answer(&output.0.0),
            overflow: request.extensions().get::<PayloadTooLarge>().is_some(),
            requirement: request.extensions().get::<Requirement>().copied(),
        }
    }

    /// How the handler answers a request with these marks: the first that
    /// holds of a detached request, a panic answer, an overflow and a
    /// refused handshake, in this order, or else the response of the chain.
    fn tail(self) -> Tail {
        match self {
            Self { detached: true, .. } => Tail::Detached,
            Self {
                panic_answer: true, ..
            } => Tail::PanicAnswer,
            Self { overflow: true, .. } => Tail::PayloadTooLarge,
            Self {
                requirement: Some(requirement),
                ..
            } => Tail::Handshake(requirement),
            Self {
                detached: false,
                panic_answer: false,
                overflow: false,
                requirement: None,
            } => Tail::Chain,
        }
    }
}

/// Admits the request of `admission`, whose body is `payload`, to
/// application code, then runs the service of [`dispatched`] for
/// `server_fn` for it, setting up the reactive Owner, provided contexts and
/// `ResponseOptions`, and answers as [`Marks::tail`] says; when the admission
/// is refused, answers with the reply of that refusal. The service is built
/// after the admission, so the middleware factory of the function runs only
/// for an admitted request.
async fn dispatch_server_fn(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    admission: Admission,
    payload: Payload,
    additional_context: impl FnOnce() + 'static + Send,
) -> Reply {
    let entered = match admission.enter() {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let mut service = dispatched(server_fn);
    let request = entered.request();
    let req = entered.http().clone();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None);
    let built = life
        .work(async move {
            provide_context(request);
            provide_context(super::websocket::ConnectionScope::new());
            let res_options = ResponseOptions::default();
            provide_context(res_options.clone());
            additional_context();

            let handshake_request = req.clone();
            let output = run_chain(&mut service, req, payload).await;
            let parts = || std::mem::take(&mut *res_options.0.write().or_poisoned());
            // This tail also answers an overflow detected while the server
            // function consumed input.
            match Marks::of(&handshake_request, &output).tail() {
                Tail::Detached => Reply::detached(),
                Tail::PanicAnswer => Reply::server_fn(output, None),
                Tail::PayloadTooLarge => {
                    let limit = server_fn_config(&handshake_request).payload_limit;
                    Reply::refused(Refusal::PayloadTooLarge { limit }, Some(parts()))
                }
                Tail::Handshake(requirement) => {
                    Reply::refused(Refusal::Handshake(requirement), Some(parts()))
                }
                Tail::Chain => Reply::server_fn(output, Some(parts())),
            }
        })
        .await;
    match built {
        Ok(reply) => reply.owned_by(life),
        Err(crate::owner::Stopped::Panicked) => Reply::refused(Refusal::ApplicationPanic, None),
    }
}

/// Settles the redirect that `Res::redirect` set on `response`, the response
/// of the service of a server function for `request`, by the rule of the
/// section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service): the mark of
/// `Res::redirect` is [`Redirected`], the reference that the rule keeps is the
/// one that [`same_origin_location`] returns, and the status that it gives
/// back is [`Redirected::replaced`].
pub(super) fn settle_form_redirect(response: &mut NtexServerResponse, request: &HttpRequest) {
    let Some(Redirected { replaced }) = response.0.extensions_mut().remove::<Redirected>() else {
        return;
    };
    let target = {
        let connection = request.connection_info();
        response
            .0
            .headers()
            .get(header::LOCATION)
            .and_then(|value| same_origin_location(connection.scheme(), connection.host(), value))
    };
    match target {
        Some(target) => {
            response
                .0
                .headers_mut()
                .insert(header::LOCATION, without_an_empty_query(target));
        }
        None => {
            response.0.headers_mut().remove(header::LOCATION);
            *response.0.status_mut() = replaced;
        }
    }
}

/// `reference` without its last byte when that byte is its only `?`.
fn without_an_empty_query(reference: HeaderValue) -> HeaderValue {
    let bytes = reference.as_bytes();
    match bytes.iter().position(|byte| *byte == b'?') {
        Some(at) if at + 1 == bytes.len() => {
            HeaderValue::from_bytes(&bytes[..at]).unwrap_or(reference)
        }
        _ => reference,
    }
}

/// Returns, unchanged, the reference that the `Location` value `value` names
/// against the origin of the connection, given by `conn_scheme` and
/// `conn_host`, when [`origin_relative`] accepts it; a value that names no
/// reference, or whose reference `origin_relative` refuses, gives `None`.
///
/// The first item of the section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service) gives the reference
/// that a value names; the path and query of an absolute URI are those that
/// [`Uri`] reads.
fn same_origin_location(
    conn_scheme: &str,
    conn_host: &str,
    value: &HeaderValue,
) -> Option<HeaderValue> {
    let value = value.to_str().ok()?;
    if value.starts_with('/') {
        return origin_relative(value);
    }

    let uri = value.parse::<Uri>().ok()?;
    let scheme = uri.scheme_str()?;
    let authority = uri.authority()?.as_str();
    if !scheme.eq_ignore_ascii_case(conn_scheme) || !authority.eq_ignore_ascii_case(conn_host) {
        return None;
    }
    origin_relative(uri.path_and_query()?.as_str())
}

/// Returns `reference`, unchanged, as a header value when its bytes meet the
/// condition on the bytes of a reference that the first item of the section
/// "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service) gives; otherwise
/// `None`.
///
/// Against an `http` base, the `url` crate, a parser of the WHATWG URL
/// Standard, resolves `//host`, `/\host` and `/<TAB>/host` to another origin.
fn origin_relative(reference: &str) -> Option<HeaderValue> {
    let bytes = reference.as_bytes();
    let printable = bytes.iter().all(|byte| (b'!'..=b'~').contains(byte));
    let rooted = bytes.first() == Some(&b'/') && !matches!(bytes.get(1), Some(b'/' | b'\\'));
    if printable && rooted {
        HeaderValue::from_str(reference).ok()
    } else {
        None
    }
}

/// The registry path by which a route of [`server_fn_route`] looks up the
/// server function of a request.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ServerFnKey {
    /// The path that the route was registered for, whatever the path of the
    /// request, so the route also serves below the prefix of a scope.
    Registered(&'static str),
    /// The path of the request.
    RequestPath,
}

impl ServerFnKey {
    /// The registry path of `request` under this key.
    fn path(self, request: &HttpRequest) -> &str {
        match self {
            Self::Registered(path) => path,
            Self::RequestPath => request.path(),
        }
    }
}

/// Answers the request of `admission`, whose body is `payload`, for the
/// server function that the path of `key` and the method of the request
/// name in the registry, read for this request.
///
/// Before the admission: `413` when the declared length of the body exceeds
/// the payload limit; when no function is registered at that path and
/// method, the answer, after [`drain_payload`] returned for the request and
/// its body, is [`Refusal::MethodNotAllowed`] with the methods of the
/// functions at that path, or [`Refusal::UnknownServerFn`] when there are
/// none. Otherwise the answer is that of [`dispatch_server_fn`].
async fn serve_server_fn(
    admission: Admission,
    payload: Payload,
    key: ServerFnKey,
    additional_context: impl FnOnce() + 'static + Send,
) -> Reply {
    let req = admission.http();
    let limit = server_fn_config(req).payload_limit;
    if content_length_exceeds(req, limit) {
        return Reply::refused(Refusal::PayloadTooLarge { limit }, None);
    }
    let path = key.path(req);
    if let Some(server_fn) = lookup_server_fn(path, req.method()) {
        return dispatch_server_fn(server_fn, admission, payload, additional_context).await;
    }
    let path = path.to_owned();
    let method = req.method().clone();
    drain_payload(req, payload, limit).await;
    let allow = server_fn_methods(&path);
    let refusal = if allow.is_empty() {
        Refusal::UnknownServerFn { path }
    } else {
        Refusal::MethodNotAllowed {
            path,
            method,
            allow,
        }
    };
    Reply::refused(refusal, None)
}

/// The route of server functions: built by [`entry::route`](crate::entry::route)
/// for [`Methods::Any`](crate::entry::Methods::Any), it answers each request
/// with [`serve_server_fn`] under `key`, with a clone of
/// `additional_context`.
pub(crate) fn server_fn_route<Err>(
    key: ServerFnKey,
    additional_context: impl Fn() + 'static + Clone + Send,
) -> Bound<Err>
where
    Err: ErrorRenderer,
{
    crate::entry::route(Methods::Any, move || {
        move |admission: Admission, payload| {
            serve_server_fn(admission, payload, key, additional_context.clone())
        }
    })
}

/// Disposes of `payload`, the body of `request` that no handler will read.
///
/// When [`carries_connection`] holds for `request`, it returns without
/// polling `payload`. Otherwise it reads `payload`, drops what it reads, and
/// returns once `payload` ends, once it yields an error, or once the bytes it
/// yielded exceed `limit`, the payload limit of server functions.
///
/// ntex closes the connection after a response whose request body was left
/// unread. Bytes the client is still sending then sit unread in the socket,
/// so that close becomes a reset which can overtake the response; a client
/// posting to an unknown endpoint would never see its `400`. Draining first
/// lets the connection close in order. A body beyond the limit is abandoned
/// and ntex closes the connection as for any oversized request.
///
/// ntex 3.12.3 sets the upgrade flag of the head of a WebSocket handshake,
/// which declares no body, and gives the rest of the connection to the
/// handler as its body; reading that body would hold the answer until the
/// body ends, yields an error or exceeds `limit`.
pub(crate) async fn drain_payload(request: &HttpRequest, mut payload: Payload, limit: usize) {
    use futures::StreamExt;
    if carries_connection(request) {
        return;
    }
    let mut seen = 0usize;
    while let Some(chunk) = payload.next().await {
        match chunk {
            Ok(bytes) => {
                seen = seen.saturating_add(bytes.len());
                if seen > limit {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Returns an ntex [`Route`] that dispatches requests to the registered
/// server functions.
///
/// This can be mounted once at a wildcard path matching the API prefix:
///
/// ```no_run
/// use ntex::web::{self, App as NtexApp};
/// use leptos_ntex_unofficial::handle_server_fns;
///
/// # fn main() -> std::io::Result<()> {
/// web::server(|| async {
///     NtexApp::new().route("/api/{tail}*", handle_server_fns())
/// })
/// .bind(("127.0.0.1", 3000))?
/// .run();
/// # Ok(())
/// # }
/// ```
///
/// # Routing pattern
///
/// Register with the ntex tail pattern **`/{tail}*`**, not actix-web's
/// `/{tail:.*}`. In ntex, `{name:.*}` matches only a *single* path segment, so
/// `/api/{tail:.*}` would `404` any server-function endpoint whose path
/// contains a slash. `{tail}*` is ntex's cross-segment tail match. See
/// [`file_and_error_handler`](crate::file_and_error_handler) for the same rule
/// on the file fallback.
///
/// ## Provided Context Types
/// - [`ResponseOptions`](crate::ResponseOptions)
/// - [`Request`](crate::Request)
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(level = "trace", fields(error), skip_all)
)]
pub fn handle_server_fns<Err>() -> Route<Err>
where
    Err: ErrorRenderer,
{
    handle_server_fns_with_context(|| {})
}

/// Variant of [`handle_server_fns`] that injects additional values into the
/// reactive context before dispatching the server function.
///
/// Headers supplied through [`ResponseOptions`] also reach a rejected WebSocket
/// handshake or a payload overflow detected after context setup. Those
/// adapter-generated errors retain their status and handshake version
/// advertisement; the rustdoc of [`ResponseOptions`] gives which of these
/// headers they carry. The rustdoc of `try_into_websocket` of [`NtexRequest`]
/// gives which of them the `101` of a WebSocket upgrade carries. Rejections
/// before dispatch (including a declared oversized `Content-Length`) do not run
/// `additional_context`.
///
/// The route takes every method. When a request declares no body longer than
/// the payload limit of [`LeptosServerFnConfig`](crate::LeptosServerFnConfig)
/// and no server function is registered at its path and its method, the
/// handler consumes the body of the request, as far as that limit, unless the
/// head of the request has the upgrade flag that
/// [`RequestHead::upgrade`](ntex::http::RequestHead::upgrade) reads, and answers
/// `405 Method Not Allowed` with an `Allow` field that lists the methods of
/// the functions registered at that path, or, when there is none,
/// `400 Bad Request` with a diagnostic. The handler evaluates the
/// `#[middleware]` expressions of a function anew for each request that it
/// dispatches to the function, and not for a request that it answers with
/// `500` because no request scope is open on its thread.
///
/// The handler gives no response for a request whose connection switched
/// protocols, or for a request that ntex flagged as an upgrade and whose
/// connection ntex reported disconnected before the service of the function
/// returned. For the other requests for which the service of the function
/// returned a response in a dispatch of this handler, it answers by the first
/// of these that holds:
///
/// - When a server-function middleware of the function runs the service of
///   [`get_server_fn_service`](crate::get_server_fn_service) and returns the
///   answer to a panic that its documentation gives, the handler answers
///   with that response as it is, without the `ResponseOptions` of the
///   context.
/// - When it detected a payload overflow in that dispatch, the handler answers
///   `413` in place of that response.
/// - When a call of `try_into_websocket` for the request, or a clone of it,
///   returned an error in that dispatch, the handler answers the handshake with
///   the refusal of the requirement that the handshake missed, in place of
///   that response.
/// - Otherwise the handler answers with that response, whose status and header
///   fields the `ResponseOptions` of the context change as the rustdoc of
///   [`ResponseOptions`] gives.
///
/// The service of the function that the handler runs settles the form redirect
/// of `server_fn` by the rule that the section "Form redirect" of the rustdoc
/// of [`get_server_fn_service`](crate::get_server_fn_service) gives.
///
/// If your server functions expect some piece of context, make sure to
/// provide it both here and in
/// [`LeptosRoutes::leptos_routes_with_context`](crate::LeptosRoutes::leptos_routes_with_context)
/// (or whichever rendering method you use). During SSR, server functions
/// are called by the rendering method, while subsequent calls from the
/// client are handled by this server function handler — both paths need
/// to see the same context.
///
/// # Proxy headers
///
/// The service of the function takes the origin of the request for its form
/// redirect from ntex's `ConnectionInfo`, which trusts `Forwarded` /
/// `X-Forwarded-Host` / `X-Forwarded-Proto`. Behind a reverse proxy, strip any
/// client-supplied forwarding headers and set trusted values at the proxy
/// before the request reaches ntex (see the crate-level "Proxy headers" note).
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(level = "trace", fields(error), skip_all)
)]
pub fn handle_server_fns_with_context<Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
) -> Route<Err>
where
    Err: ErrorRenderer,
{
    server_fn_route(ServerFnKey::RequestPath, additional_context).into_route()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;

    // ----- same_origin_location: values of each form ----------------------
    // The rule is the rustdoc of `same_origin_location` and `origin_relative`;
    // `handlers_location_specs.rs` checks the references that
    // `same_origin_location` emits, over the space that its module doc gives.
    // The connection origin is fixed at `http://example.test:8080`.
    fn same_origin(value: &str) -> Option<String> {
        same_origin_location(
            "http",
            "example.test:8080",
            &HeaderValue::from_str(value).unwrap(),
        )
        .and_then(|v| v.to_str().ok().map(str::to_owned))
    }

    lets_expect! {
        expect(same_origin(value)) as the_same_origin_location {
            let value = "/dashboard";

            to keeps_an_origin_relative_path { equal(Some("/dashboard".to_string())) }

            when the_value_is_the_bare_root {
                let value = "/";
                to stays_same_origin { equal(Some("/".to_string())) }
            }

            when the_value_is_protocol_relative {
                let value = "//evil.test/steal";
                to is_rejected_as_cross_origin { equal(None) }
            }

            when the_value_is_backslash_prefixed {
                // Browsers fold `\` to `/`, so `/\evil.test` is really
                // `//evil.test` — the guard must NOT pass it as same-origin.
                let value = "/\\evil.test/steal";
                to is_rejected_like_a_protocol_relative_url { equal(None) }
            }

            when the_value_is_a_same_origin_absolute_uri {
                let value = "http://example.test:8080/form?x=1";
                to is_reduced_to_its_path_and_query {
                    equal(Some("/form?x=1".to_string()))
                }
            }

            when the_value_targets_a_different_host {
                let value = "http://evil.test/form";
                to is_rejected { equal(None) }
            }

            when the_value_uses_a_different_scheme {
                let value = "https://example.test:8080/form";
                to is_rejected { equal(None) }
            }

            when the_value_is_a_bare_origin_with_no_path {
                // A bare origin has the path "/".
                let value = "http://example.test:8080";
                to defaults_to_root { equal(Some("/".to_string())) }
            }

            when the_value_uses_a_different_case_but_same_origin {
                // `eq_ignore_ascii_case` on both scheme and authority: a
                // mixed-case scheme/host must still be recognized as the
                // same origin as the lowercase connection tuple.
                let value = "HTTP://Example.Test:8080/form";
                to is_still_treated_as_same_origin {
                    equal(Some("/form".to_string()))
                }
            }

            when the_value_is_a_scheme_less_relative_reference {
                // No leading `/` and no scheme: `scheme_str()` returns `None`
                // for a relative reference, so this must fail closed rather
                // than being treated as same-origin by default.
                let value = "evil.test/path";
                to is_rejected { equal(None) }
            }

            when the_value_is_a_javascript_scheme_uri {
                // A `javascript:` URI is not an absolute URI of the origin of
                // the connection.
                let value = "javascript:alert(1)";
                to is_rejected { equal(None) }
            }
        }
    }

    // A bare (non-UTF-8) `HeaderValue` cannot be built from a `&str`, so the
    // invalid-UTF-8 leaf below constructs the fixture directly rather than
    // reusing the `same_origin(value: &str)` helper.
    fn same_origin_from_header(value: HeaderValue) -> Option<String> {
        same_origin_location("http", "example.test:8080", &value)
            .and_then(|v| v.to_str().ok().map(str::to_owned))
    }

    lets_expect! {
        expect(same_origin_from_header(value.clone())) as the_same_origin_location_header_decode {
            // 0xFA is a legal header byte that is not visible ASCII, so `to_str()` fails.
            let value = HeaderValue::from_bytes(b"hello\xfa").unwrap();

            to is_rejected_as_unparseable { equal(None) }
        }
    }
}

#[cfg(test)]
#[path = "handlers_specs.rs"]
mod specs;

#[cfg(test)]
#[path = "handlers_location_specs.rs"]
mod location_specs;

#[cfg(test)]
#[path = "handlers_redirect_specs.rs"]
mod redirect_specs;
