//! Server-function request dispatch: the one builder of the routes of server
//! functions, [`server_fn_route`], behind the catch-all
//! [`handle_server_fns`] / [`handle_server_fns_with_context`] entry points
//! and the routes that `leptos_routes_service_with_context` builds for the
//! path of each function, and the settlement of the form redirect of a server function.

use http::Uri;
use ntex::http::{
    Payload,
    header::{self, HeaderValue},
};
use ntex::web::{HttpRequest, HttpResponse, Route, State};
use server_fn::ServerFnTraitObj;

use crate::config::{PayloadTooLarge, server_fn_config};
use crate::entry::{Admission, Bound, Methods, Refusal, Reply, Selector};
use crate::environment::{AppContext, Environment};
use crate::request::{RequestAccessError, ScopeId};
use crate::response::ResponseOptions;
use crate::server_fn::registry::{
    Dispatched, WithinLimit, dispatched, lookup_server_fn, server_fn_methods,
};
use crate::server_fn::request::NtexRequest;
use crate::server_fn::response::{NtexServerResponse, Redirected};
use crate::server_fn::websocket::Requirement;

/// What the chain of a server function returned. Built only by
/// [`run_chain`].
pub(crate) struct ChainOutput(HttpResponse);

impl ChainOutput {
    /// The response that the chain returned.
    pub(crate) fn into_response(self) -> HttpResponse {
        self.0
    }

    /// The fields of the request by which the response that the chain
    /// returned was selected, by the [`FormRedirectRead`] that the response
    /// carries: none without one, `Accept` with one whose `referer` is
    /// `false`, and `Accept` and `Referer` with one whose `referer` is `true`.
    pub(crate) fn selected_by(&self) -> &'static [Selector] {
        match self.0.extensions().get::<FormRedirectRead>() {
            None => &[],
            Some(FormRedirectRead { referer: false }) => &[Selector::Accept],
            Some(FormRedirectRead { referer: true }) => &[Selector::Accept, Selector::Referer],
        }
    }
}

#[cfg(test)]
impl ChainOutput {
    /// What a chain returned as `response`, after [`settle_form_redirect`]
    /// settled it for `settled_for` when that is `Some`.
    pub(crate) fn of(mut response: HttpResponse, settled_for: Option<&HttpRequest>) -> Self {
        if let Some(request) = settled_for {
            settle_form_redirect(&mut response, request);
        }
        Self(response)
    }
}

/// The mark, in the extensions of the response of the service of a server
/// function, that [`settle_form_redirect`] puts on it; `referer` is whether
/// the response carried [`Redirected`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FormRedirectRead {
    pub(super) referer: bool,
}

/// Runs `service`, the chain of a server function, for `req`, with
/// `payload`, the reader of its body, registered in `scope`, and takes its
/// response.
async fn run_chain(
    service: &mut Dispatched,
    within: &WithinLimit,
    scope: ScopeId,
    req: HttpRequest,
    payload: Payload,
) -> Result<ChainOutput, RequestAccessError> {
    let request = NtexRequest::try_new_in(scope, req, payload)?;
    service
        .run(request, within)
        .await
        .try_take()
        .map(ChainOutput)
}

/// What the request of a server function and the response of its chain are
/// marked with once the chain returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Marks {
    /// [`websocket::detached`](super::websocket::detached) holds for the
    /// request.
    detached: bool,
    /// What the chain returned.
    response: Chained,
    /// The request carries [`PayloadTooLarge`].
    overflow: bool,
    /// The requirement that a refused handshake of the request missed.
    requirement: Option<Requirement>,
}

/// What the chain of a server function returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chained {
    Response,
    /// A response for which [`crate::entry::is_panic_answer`] holds.
    PanicAnswer,
    Unavailable(RequestAccessError),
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
    /// With [`Refusal::ValueUnavailable`].
    Unavailable(RequestAccessError),
    /// With the response of the chain and the fields of the application.
    Chain,
}

impl Marks {
    /// The marks of `request` and of `output`, what its chain returned.
    fn of(request: &HttpRequest, output: &Result<ChainOutput, RequestAccessError>) -> Self {
        Self {
            detached: super::websocket::detached(request),
            response: match output {
                Ok(output) if crate::entry::is_panic_answer(&output.0) => Chained::PanicAnswer,
                Ok(_) => Chained::Response,
                Err(error) => Chained::Unavailable(*error),
            },
            overflow: request.extensions().get::<PayloadTooLarge>().is_some(),
            requirement: request.extensions().get::<Requirement>().copied(),
        }
    }

    /// How the handler answers a request with these marks: the first that
    /// holds of a detached request, a panic answer, an overflow, a refused
    /// handshake and an unavailable response, in this order, or else the
    /// response of the chain.
    fn tail(self) -> Tail {
        match self {
            Self { detached: true, .. } => Tail::Detached,
            Self {
                response: Chained::PanicAnswer,
                ..
            } => Tail::PanicAnswer,
            Self { overflow: true, .. } => Tail::PayloadTooLarge,
            Self {
                requirement: Some(requirement),
                ..
            } => Tail::Handshake(requirement),
            Self {
                response: Chained::Unavailable(error),
                ..
            } => Tail::Unavailable(error),
            Self {
                detached: false,
                response: Chained::Response,
                overflow: false,
                requirement: None,
            } => Tail::Chain,
        }
    }
}

/// [`Refusal::ValueUnavailable`], with a report of `error` for `path`.
fn unavailable_reply(path: &str, error: RequestAccessError) -> Reply {
    crate::diag::report(crate::diag::Level::Error, || {
        format!(
            "the response of the server function at {path} could not be read: {error}; serving 500"
        )
    });
    Reply::refused(Refusal::ValueUnavailable, None)
}

/// Admits the request of `admission`, with `payload`, the reader of its
/// body, to application code, then runs the chain that [`dispatched`] builds
/// for `server_fn` with `within` for it, setting up the reactive Owner, provided contexts and
/// `ResponseOptions`, and answers as [`Marks::tail`] says; when the admission
/// is refused, answers with the reply of that refusal, and when that work
/// stops, with the refusal that [`Refusal::stopped`] gives for the cause of
/// the stop. The service is built
/// after the admission, so the middleware factory of the function runs only
/// for an admitted request.
async fn dispatch_server_fn(
    server_fn: ServerFnTraitObj<NtexRequest, NtexServerResponse>,
    within: WithinLimit,
    admission: Admission,
    payload: Payload,
    additional_context: AppContext<impl FnOnce() + 'static + Send>,
) -> Reply {
    let entered = match admission.enter() {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let mut service = dispatched(server_fn, &within);
    let request = entered.request();
    let req = entered.http().clone();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, Some(entered.scope()));
    let connection = super::websocket::ConnectionScope::new();
    let stop = connection.stop();
    // Registered here rather than when an upgrade is prepared: a report
    // registered on a stopped life gets only the cause that stopped it, and
    // not a panic that came after.
    life.report_stops(move |cause| stop.mark(cause));
    let res_options = ResponseOptions::default();
    let handshake_request = req.clone();
    let scope = entered.scope().id();
    let built = life
        .work({
            let res_options = res_options.clone();
            async move {
                Environment::ServerFn {
                    request,
                    options: res_options,
                    connection,
                }
                .provide(additional_context);
                run_chain(&mut service, &within, scope, req, payload).await
            }
        })
        .await;
    let parts = res_options.commit();
    match built {
        Ok(output) => {
            // This tail also answers an overflow detected while the server
            // function consumed input.
            let reply = match (Marks::of(&handshake_request, &output).tail(), output) {
                (Tail::Detached, _) => Reply::detached(),
                (Tail::PayloadTooLarge, _) => {
                    let limit = server_fn_config(&handshake_request).payload_limit;
                    Reply::refused(Refusal::PayloadTooLarge { limit }, Some(parts))
                }
                (Tail::Handshake(requirement), _) => {
                    Reply::refused(Refusal::Handshake(requirement), Some(parts))
                }
                (Tail::Unavailable(error), _) => unavailable_reply(handshake_request.path(), error),
                (Tail::PanicAnswer, Ok(output)) => Reply::server_fn(output, None),
                (Tail::Chain, Ok(output)) => Reply::server_fn(output, Some(parts)),
                // `Marks::of` gives these tails only for a response.
                (Tail::PanicAnswer | Tail::Chain, Err(error)) => {
                    unavailable_reply(handshake_request.path(), error)
                }
            };
            reply.owned_by(life)
        }
        Err(cause) => Reply::refused(Refusal::stopped(cause), None),
    }
}

/// Settles the redirect that `Res::redirect` set on `response`, the response
/// of the service of a server function for `request`, by the rule of the
/// section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service): the mark of
/// `Res::redirect` is [`Redirected`], the reference that the rule keeps is the
/// one that [`same_origin_location`] returns for the [`Origin`] of `request`,
/// and the status that it gives back is [`Redirected::replaced`]. It marks
/// `response` with a [`FormRedirectRead`] whose `referer` is whether
/// `response` carried [`Redirected`].
pub(super) fn settle_form_redirect(response: &mut HttpResponse, request: &HttpRequest) {
    let redirected = response.extensions_mut().remove::<Redirected>();
    response.extensions_mut().insert(FormRedirectRead {
        referer: redirected.is_some(),
    });
    let Some(Redirected { replaced }) = redirected else {
        return;
    };
    let origin = Origin::of(request);
    let target = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| same_origin_location(origin.as_ref(), value));
    match target {
        Some(target) => {
            response
                .headers_mut()
                .insert(header::LOCATION, without_an_empty_query(target));
        }
        None => {
            response.headers_mut().remove(header::LOCATION);
            *response.status_mut() = replaced;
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

/// The origin of a request against which the form redirect reads an
/// absolute `Location`, by the section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service).
struct Origin {
    scheme: String,
    host: String,
}

impl Origin {
    /// `None` when `request` has more than one `Host` field line; otherwise
    /// the scheme and the host that ntex's `ConnectionInfo` gives for it.
    fn of(request: &HttpRequest) -> Option<Self> {
        if request.headers().get_all(header::HOST).nth(1).is_some() {
            return None;
        }
        let connection = request.connection_info();
        Some(Self {
            scheme: connection.scheme().to_owned(),
            host: connection.host().to_owned(),
        })
    }
}

/// Returns, unchanged, the reference that the `Location` value `value` names
/// against `origin`, when [`origin_relative`] accepts it; a value that names
/// no reference, or whose reference `origin_relative` refuses, gives `None`.
///
/// The first item of the section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service) gives the reference
/// that a value names; an absolute URI names none without an `origin`, and its
/// path and query are those that [`Uri`] reads.
fn same_origin_location(origin: Option<&Origin>, value: &HeaderValue) -> Option<HeaderValue> {
    let value = crate::field::text(value)?;
    if value.starts_with('/') {
        return origin_relative(value);
    }

    let origin = origin?;
    let uri = value.parse::<Uri>().ok()?;
    let scheme = uri.scheme_str()?;
    let authority = uri.authority()?.as_str();
    let default = default_port(&origin.scheme);
    if !scheme.eq_ignore_ascii_case(&origin.scheme)
        || !without_the_port(authority, default)
            .eq_ignore_ascii_case(without_the_port(&origin.host, default))
    {
        return None;
    }
    origin_relative(uri.path_and_query()?.as_str())
}

/// The default port of `scheme`, in any ASCII case: `80` for `http`, `443`
/// for `https`, and none for another scheme.
fn default_port(scheme: &str) -> Option<&'static str> {
    if scheme.eq_ignore_ascii_case("http") {
        Some("80")
    } else if scheme.eq_ignore_ascii_case("https") {
        Some("443")
    } else {
        None
    }
}

/// `authority` without its last `:` and the port after it, when that port is
/// empty or the decimal number `default`; otherwise `authority`.
fn without_the_port<'a>(authority: &'a str, default: Option<&str>) -> &'a str {
    match (authority.rsplit_once(':'), default) {
        (Some((rest, port)), Some(default))
            if port.bytes().all(|byte| byte.is_ascii_digit())
                && (port.is_empty() || port.trim_start_matches('0') == default) =>
        {
            rest
        }
        _ => authority,
    }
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

/// Answers the request of `admission`, with `payload`, the reader of its
/// body, for the server function that the path of `key` and the method of
/// the request name in the registry, read for this request.
///
/// Before the admission: `413` when the declared length of the body exceeds
/// the payload limit; when no function is registered at that path and
/// method, the answer is [`Refusal::MethodNotAllowed`] with the methods of
/// the functions at that path, or [`Refusal::UnknownServerFn`] when there
/// are none. Otherwise the answer is that of [`dispatch_server_fn`].
async fn serve_server_fn(
    admission: Admission,
    payload: Payload,
    key: ServerFnKey,
    additional_context: AppContext<impl FnOnce() + 'static + Send>,
) -> Reply {
    let req = admission.http();
    let within = match WithinLimit::of(req) {
        Ok(within) => within,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let path = key.path(req);
    if let Some(server_fn) = lookup_server_fn(path, req.method()) {
        return dispatch_server_fn(server_fn, within, admission, payload, additional_context).await;
    }
    let path = path.to_owned();
    let method = req.method().clone();
    drop(payload);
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
/// for [`Methods::Any`] with a handler that runs [`serve_server_fn`] under
/// `key`, with a clone of `additional_context`.
pub(crate) fn server_fn_route<St, In>(
    key: ServerFnKey,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
) -> Bound<St, In>
where
    St: State,
    In: 'static,
{
    crate::entry::route(Methods::Any, move || {
        move |admission: Admission, payload: Payload| {
            serve_server_fn(admission, payload, key, additional_context.clone())
        }
    })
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
/// web::server(async |_: &()| {
///     NtexApp::new().route("/api/{tail}*", handle_server_fns())
/// })
/// .bind(("127.0.0.1", 3000), ntex::SharedCfg::default())?
/// .run();
/// # Ok(())
/// # }
/// ```
///
/// The route neither authenticates a request nor checks a CSRF token or the
/// `Origin` field; the rustdoc of [`LeptosRoutes`](crate::LeptosRoutes) says
/// where the application makes these checks.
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
/// The section "Provided context types" of
/// [the guide on the runtime](crate::guide::runtime) says which contexts the
/// server function has.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn handle_server_fns<St, In>() -> Route<St, In>
where
    St: State,
    In: 'static,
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
/// handler answers `405 Method Not Allowed` with an `Allow` field that lists
/// the methods of the functions registered at that path, or, when there is
/// none, `400 Bad Request` with a diagnostic. ntex answers some requests with
/// `400` before the route, as [`guide::proxy_headers`](crate::guide::proxy_headers)
/// says. A function registered for `GET` does not run for a `HEAD` request to
/// its path. The rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says what the route does with the body of a request that nothing reads,
/// and what it answers when that body fails before its handler answered.
/// The handler evaluates the
/// `#[middleware]` expressions of a function anew for each request that it
/// dispatches to the function, and not for a request that it answers with
/// `500` because no request scope is open on its thread.
///
/// The handler gives no response for a request whose connection switched
/// protocols, or for a request that ntex flagged as an upgrade and whose
/// function the adapter dropped before its service returned, as the rustdoc
/// of `NtexRequest::try_into_websocket` says. For the other requests for
/// which the service of the function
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
/// - When [`NtexServerResponse::try_take`] of that response returns an
///   error, the handler answers `500` with an empty body and reports it.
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
/// The route neither authenticates a request nor checks a CSRF token or the
/// `Origin` field; the rustdoc of [`LeptosRoutes`](crate::LeptosRoutes) says
/// where the application makes these checks.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn handle_server_fns_with_context<St, In>(
    additional_context: impl Fn() + 'static + Clone + Send,
) -> Route<St, In>
where
    St: State,
    In: 'static,
{
    server_fn_route(
        ServerFnKey::RequestPath,
        AppContext::new(additional_context),
    )
    .into_route()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;

    // ----- same_origin_location: values of each form ----------------------
    // The rule is the rustdoc of `same_origin_location` and `origin_relative`;
    // `handlers_location_specs.rs` checks the references that
    // `same_origin_location` emits, over the space that its module doc gives.
    // The origin is fixed at `http://example.test:8080`.
    fn example_origin() -> Origin {
        Origin {
            scheme: "http".to_owned(),
            host: "example.test:8080".to_owned(),
        }
    }

    fn same_origin(value: &str) -> Option<String> {
        same_origin_location(
            Some(&example_origin()),
            &HeaderValue::from_str(value).unwrap(),
        )
        .map(|value| crate::tests::support::http::value_text(&value))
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

            when the_value_has_userinfo {
                let value = "http://user@example.test:8080/form";
                to is_rejected { equal(None) }
            }

            when the_value_is_not_a_uri {
                let value = "http://[::1/form";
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
                // Scheme and authority compare ignoring ASCII case: a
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

            when the_value_is_a_path_with_a_character_outside_ascii {
                let value = "/caf\u{e9}";
                to is_rejected { equal(None) }
            }

            when the_value_is_a_same_origin_absolute_uri_with_a_character_outside_ascii {
                let value = "http://example.test:8080/caf\u{e9}";
                to is_rejected { equal(None) }
            }
        }
    }

    // A `HeaderValue` that is not UTF-8 cannot be built from a `&str`, so the
    // leaf below builds it from bytes.
    fn same_origin_from_header(value: HeaderValue) -> Option<String> {
        same_origin_location(Some(&example_origin()), &value)
            .map(|value| crate::tests::support::http::value_text(&value))
    }

    lets_expect! {
        expect(same_origin_from_header(value.clone())) as the_same_origin_location_header_decode {
            // 0xFA is a byte that a header value allows and that is not ASCII.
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

#[cfg(test)]
#[path = "handlers_origin_specs.rs"]
mod origin_specs;
