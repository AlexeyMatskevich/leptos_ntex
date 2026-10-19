//! Server-function request dispatch: the per-path handler factory, the
//! catch-all [`handle_server_fns`] / [`handle_server_fns_with_context`]
//! entry points, and the service that settles the form redirect of a server
//! function.

use bytes::Bytes;
use leptos::context::provide_context;
use ntex::http::{
    Payload, Uri,
    header::{self, HeaderValue},
};
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use or_poisoned::OrPoisoned;
use send_wrapper::SendWrapper;
use server_fn::{
    ServerFnTraitObj,
    error::ServerFnErrorErr,
    middleware::{BoxedService, Layer, Service},
};
use std::{future::Future, pin::Pin, sync::Arc};

use crate::config::{PayloadTooLarge, content_length_exceeds, server_fn_config};
use crate::entry::{Refusal, Reply};
use crate::response::ResponseOptions;
use crate::server_fn::registry::{chain, dispatched, server_fn_methods};
use crate::server_fn::request::NtexRequest;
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

/// Runs a prepared [`BoxedService`] for a server function, setting up the
/// reactive Owner, provided contexts and `ResponseOptions`, and answers as
/// [`Marks::tail`] says. Shared between
/// the catchall [`handle_server_fns_with_context`] handler and the per-path
/// [`handle_specific_server_fn_with_context`] handler.
pub(crate) async fn dispatch_server_fn(
    mut service: BoxedService<NtexRequest, NtexServerResponse>,
    req: HttpRequest,
    payload: Payload,
    additional_context: impl FnOnce() + 'static + Send,
) -> Reply {
    let request = match crate::request::scoped_request(&req) {
        Ok(request) => request,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let life = crate::owner::Life::root(
        crate::owner::OnPanic::Contain,
        crate::owner::Tasks::Run,
        None,
    );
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
            // Both registration paths share this tail, including an
            // overflow detected while the server function consumed input.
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

/// The service of a server function that settles the form redirect of its
/// response: the service around the function itself, inside the middleware of
/// the function, that [`chain`] builds. Built only by
/// [`FormRedirects::around`].
pub(crate) struct FormRedirects(BoxedService<NtexRequest, NtexServerResponse>);

impl FormRedirects {
    /// `service`, the service of a server function itself, inside a
    /// [`FormRedirects`].
    pub(crate) fn around(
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

/// Settles the redirect that `Res::redirect` set on `response`, the response
/// of the service of a server function for `request`, by the rule of the
/// section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service): the mark of
/// `Res::redirect` is [`Redirected`], the reference that the rule keeps is the
/// one that [`same_origin_location`] returns, and the status that it gives
/// back is [`Redirected::replaced`].
fn settle_form_redirect(response: &mut NtexServerResponse, request: &HttpRequest) {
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

/// Returns an ntex [`Route`] bound to a single, pre-resolved server
/// function — skipping the per-request `HashMap` lookup that
/// [`handle_server_fns_with_context`] performs. Used by
/// [`LeptosRoutes::leptos_routes_with_context`](crate::LeptosRoutes::leptos_routes_with_context)
/// at registration time so every server-fn endpoint closes over its own
/// [`ServerFnTraitObj`] and middleware list.
///
/// The middleware factory is invoked once at registration and the result
/// is cached behind an [`Arc`] — cheap to clone per request (one atomic
/// increment), no per-request `Vec` allocation for the layer list.
pub(crate) fn handle_specific_server_fn_with_context<Err>(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    additional_context: impl Fn() + 'static + Clone + Send,
) -> Route<Err>
where
    Err: ErrorRenderer,
{
    crate::entry::process();
    let method = server_fn.method();
    let middleware: Arc<[Arc<dyn Layer<NtexRequest, NtexServerResponse>>]> =
        server_fn.middleware().into();
    let server_fn = Arc::new(server_fn);

    crate::entry::route::<Err, _, _>(move |req: HttpRequest, payload| {
        let server_fn = server_fn.clone();
        let middleware = middleware.clone();
        let additional_context = additional_context.clone();
        async move {
            let limit = server_fn_config(&req).payload_limit;
            // Preflight: reject oversize bodies declared up-front
            // via Content-Length without reading any of the body.
            if content_length_exceeds(&req, limit) {
                return Reply::refused(Refusal::PayloadTooLarge { limit }, None);
            }
            let service = chain((*server_fn).clone(), &middleware);
            dispatch_server_fn(service, req, payload, additional_context).await
        }
    })
    .method(method)
}

/// Consumes a request body that no server function will read, bounded by the
/// configured payload limit.
///
/// ntex closes the connection after a response whose request body was left
/// unread. Bytes the client is still sending then sit unread in the socket,
/// so that close becomes a reset which can overtake the response; a client
/// posting to an unknown endpoint would never see its `400`. Draining first
/// lets the connection close in order. A body beyond the limit is abandoned
/// and ntex closes the connection as for any oversized request.
async fn drain_payload(mut payload: Payload, limit: usize) {
    use futures::StreamExt;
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
///   the refusal of the requirement that the handshake missed, whose reason
///   phrase names that requirement, in place of that response.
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
    crate::entry::process();
    crate::entry::route(move |req: HttpRequest, payload| {
        let additional_context = additional_context.clone();
        async move {
            let limit = server_fn_config(&req).payload_limit;
            if content_length_exceeds(&req, limit) {
                return Reply::refused(Refusal::PayloadTooLarge { limit }, None);
            }
            if let Some(service) = dispatched(req.path(), req.method()) {
                dispatch_server_fn(service, req, payload, additional_context).await
            } else {
                drain_payload(payload, limit).await;
                let allow = server_fn_methods(req.path());
                let path = req.path().to_owned();
                let refusal = if allow.is_empty() {
                    Refusal::UnknownServerFn { path }
                } else {
                    Refusal::MethodNotAllowed {
                        path,
                        method: req.method().clone(),
                        allow,
                    }
                };
                Reply::refused(refusal, None)
            }
        }
    })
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
