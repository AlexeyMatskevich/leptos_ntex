//! Configuration knobs for the server-function dispatcher and helpers
//! of its payload limit.

use crate::owner::AppHeld;
use ntex::http::header;
use ntex::web::{HttpRequest, HttpResponse};
use std::sync::Arc;

/// Default maximum payload size enforced by
/// [`NtexRequest`](crate::NtexRequest) for server-function requests — buffered
/// and streaming HTTP request bodies, and each server-function WebSocket
/// message (2 MiB).
///
/// Override per-app by registering a [`LeptosServerFnConfig`] as a value of
/// the application's [`WebAppConfig`](ntex::web::WebAppConfig).
pub const DEFAULT_PAYLOAD_LIMIT: usize = 2 * 1024 * 1024;

/// Default channel buffer size for the incoming / outgoing WebSocket
/// mpsc channels used by server-function websockets (2048 messages).
///
/// Override per-app via [`LeptosServerFnConfig::ws_channel_buffer`].
pub const DEFAULT_WS_CHANNEL_BUFFER: usize = 2048;

/// Tunables for the server-function dispatcher.
///
/// Register it with
/// `App::with_config(WebAppConfig::new().set_value(config))` to override the
/// built-in defaults per application. Missing configuration falls back to
/// [`DEFAULT_PAYLOAD_LIMIT`] and [`DEFAULT_WS_CHANNEL_BUFFER`]. Each call of
/// [`App::with_config`](ntex::web::App::with_config) replaces the
/// configuration of the call before it, so the values that the adapter reads
/// go into one `WebAppConfig`.
///
/// ```no_run
/// use ntex::web::{App as NtexApp, WebAppConfig};
/// use leptos_ntex_unofficial::{handle_server_fns, LeptosServerFnConfig};
///
/// # fn example() {
/// let _app = NtexApp::default()
///     .with_config(WebAppConfig::new().set_value(LeptosServerFnConfig {
///         payload_limit: 8 * 1024 * 1024, // 8 MiB
///         ws_channel_buffer: 512,
///         ws_subprotocol: Some("graphql-ws"),
///     }))
///     .route("/api/{tail}*", handle_server_fns());
/// # }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct LeptosServerFnConfig {
    /// Maximum accepted body size in bytes for a server-function request.
    /// The route of `handle_server_fns`, of `handle_server_fns_with_context`
    /// or of the path of a server function among the routes of
    /// `leptos_routes_service*`, `LeptosRoutes` and `register_leptos_routes`,
    /// and the service that
    /// [`get_server_fn_service`](crate::get_server_fn_service) returns,
    /// answer a request that reaches them with `413`, before the
    /// `#[middleware]` expressions of the server function are evaluated, when
    /// the first value of its `Content-Length` declares more than this limit
    /// or is not text that `u64::from_str` reads. The
    /// HTTP/1 service of ntex 4.8 answers a request whose `Content-Length` is
    /// not a number of decimal digits within the range of `u64` with `400`
    /// before any route runs. ntex-h2 4.5, with which the HTTP/2 service of
    /// ntex 4.8 serves a connection, checks the first `content-length` value
    /// of a request whose header block it accepts as the start of a stream,
    /// and resets the stream with `RST_STREAM` and `PROTOCOL_ERROR` before any
    /// route runs, so the client receives no status, when that value is not
    /// at most 19 decimal digits, or when its digits give a number other than
    /// zero and the `HEADERS` frame that opens the request has the
    /// `END_STREAM` flag; it reads an empty first `content-length` value as
    /// zero and hands that request on to the HTTP/2 service.
    /// Buffered and streaming input also fail when
    /// the accumulated bytes exceed the limit. A route of server functions
    /// returns `413` if it observes that failure before returning the response.
    ///
    /// A streaming function may return a response before consuming its input.
    /// Once the dispatcher has returned that response, a later input failure
    /// remains a stream error even if no response bytes have reached the client.
    /// If propagated through the response body, it terminates an HTTP/1
    /// connection without replacing the response with `413`; the client may
    /// receive no response bytes or an incomplete original response. HTTP/2
    /// retains ntex's native stream-error handling.
    ///
    /// The same limit also bounds each message that the exchange of a
    /// server-function WebSocket connection takes from the client (a single
    /// frame, or a reassembled fragmented message); the rustdoc of
    /// `NtexRequest::try_into_websocket` states the close code of a frame
    /// that the exchange refuses.
    ///
    /// The routes that the functions of this crate build, and the future that
    /// [`handle_response_inner`](crate::handle_response_inner) returns, leave
    /// two bodies as they are, as the last paragraph gives: the body that the
    /// HTTP/2 service of ntex 4.8 makes for a request
    /// ([`Payload::H2`](ntex::http::Payload::H2)), and the body of a request
    /// whose head has the upgrade flag that
    /// [`RequestHead::upgrade`](ntex::http::RequestHead::upgrade) reads. They
    /// read every other body as this paragraph gives, under the same limit,
    /// such as the body of a request over HTTP/1 without that flag, or a
    /// stream that a middleware of the application put in place of the body
    /// of a request without that flag, over HTTP/1 or HTTP/2. The route of
    /// `handle_server_fns`, of `handle_server_fns_with_context` or of the path
    /// of a server function among the routes of `leptos_routes_service*`,
    /// `LeptosRoutes` and `register_leptos_routes` hands the reader of that
    /// body to the service of the function, with what that service makes of
    /// it; the other routes and that future hand it to no handler. While a
    /// reader holds the body, the body is not read for the route. Otherwise
    /// the route, or that future, reads what is left of the body and drops it:
    ///
    /// - while its handler works;
    /// - before it hands the head of its response to ntex, when no reader
    ///   holds the body once its handler answered;
    /// - after its handler answered while a reader held the body, once that
    ///   reader is dropped before the end of the body.
    ///
    /// It stops at the end of the body or at an error of it; once the bytes of
    /// the body that the reader and the route took exceed this limit; and once
    /// the body has given no piece for 5 seconds after the route found none
    /// waiting. It does not read a body whose declared `Content-Length`
    /// exceeds this limit. When it stops at an error of the body before the
    /// handler answered, it drops the work of the handler and answers
    /// `400 Bad Request` with an empty body; the sections "Status" and
    /// "Header fields" of the rustdoc of
    /// [`ResponseOptions`](crate::ResponseOptions) give what that answer
    /// takes of them.
    /// For the body that the HTTP/1 service of ntex 4.8 handed to the route,
    /// the end or a reset of the connection before the end of the body is
    /// such an error while the route reads the body; at any other point it
    /// does not drop the work, as the rustdoc of
    /// [`NtexExecutor`](crate::NtexExecutor) says.
    /// When it stops, for this limit or for the 5 seconds without a piece,
    /// before the end of the body that the HTTP/1 service of ntex 4.8 handed
    /// to the route, or does not read that body for its declared
    /// `Content-Length`, that service closes the connection after the
    /// response unless it had already decoded that body to its end; a read
    /// that reaches the end of the body does not make it close the connection.
    /// It closes it by the graceful shutdown of ntex-io 4.7, which the
    /// `shutdown_timeout` of the `IoConfig` of the server bounds, as the
    /// rustdoc of
    /// [`IoConfig::set_shutdown_timeout`](ntex::io::IoConfig::set_shutdown_timeout)
    /// says.
    /// A client that is still sending that body when the service closes the
    /// connection may get a reset of the connection in place of its orderly
    /// end, and then may read the response in part or not at all.
    ///
    /// The route of `handle_server_fns`, of `handle_server_fns_with_context`
    /// or of the path of a server function among the routes of
    /// `leptos_routes_service*`, `LeptosRoutes` and `register_leptos_routes`
    /// hands out each of the two bodies that the routes leave as they are,
    /// unchanged, as its reader. The routes that the functions of this crate
    /// build, and that future, drop such a body without a poll of it when no
    /// reader took it. No route and no future of this crate reads what a
    /// reader left of such a body, and none of them drops the work of its
    /// handler for an error of it.
    pub payload_limit: usize,
    /// Buffer size for the WebSocket mpsc channels used by streaming
    /// server functions. Larger values allow bursts at the cost of
    /// memory; smaller values apply stronger backpressure upstream.
    ///
    /// This counts messages, not bytes. Each of the two channels of a
    /// connection has one sender, so it holds up to this buffer + 1 messages.
    /// Of the messages of the client that the task of a connection has
    /// decoded and the function has not taken from its input stream, the
    /// connection therefore holds up to the buffer + 2: those of the incoming
    /// channel and one more that its task holds for that channel, each of at
    /// most [`payload_limit`](Self::payload_limit) bytes. With the defaults,
    /// [`DEFAULT_WS_CHANNEL_BUFFER`] and [`DEFAULT_PAYLOAD_LIMIT`], that is up
    /// to 2050 messages of up to 2 MiB each. Whoever configures the
    /// application bounds that input with these two settings. They do not
    /// bound the memory of a connection in bytes: the fragmented message that
    /// the connection is assembling, the messages of the outgoing channel,
    /// whose sizes the application chooses, the current output message and
    /// ntex/socket buffers use additional memory. The rustdoc of
    /// `NtexRequest::try_into_websocket` gives how far the task of a
    /// connection reads the client ahead of the function.
    ///
    /// ```
    /// use leptos_ntex_unofficial::{DEFAULT_PAYLOAD_LIMIT, DEFAULT_WS_CHANNEL_BUFFER};
    ///
    /// assert_eq!(DEFAULT_WS_CHANNEL_BUFFER + 2, 2050);
    /// assert_eq!(DEFAULT_PAYLOAD_LIMIT, 2 * 1024 * 1024);
    /// ```
    ///
    /// A value larger than the largest buffer that a futures channel accepts,
    /// `(usize::MAX >> 2) - 1`, is taken as that largest buffer.
    pub ws_channel_buffer: usize,
    /// Subprotocol echoed in the `Sec-WebSocket-Protocol` response
    /// header during WebSocket upgrade. `None` negotiates no
    /// subprotocol (the default; matches bare `ws://` clients). An invalid
    /// configured token, including an empty string, or a protocol not offered
    /// by the client also negotiates no subprotocol.
    ///
    /// For dynamic per-request selection — e.g. picking the first
    /// subprotocol the client advertises that the server supports —
    /// read [`ntex::web::ws::subprotocols`] inside a custom WebSocket
    /// handler instead of going through
    /// [`handle_server_fns`](crate::handle_server_fns).
    pub ws_subprotocol: Option<&'static str>,
}

impl LeptosServerFnConfig {
    /// Creates a config initialized with the crate defaults.
    ///
    /// This is equivalent to [`Default::default`], but is easier to use in
    /// builder-style app wiring:
    ///
    /// ```no_run
    /// use leptos_ntex_unofficial::LeptosServerFnConfig;
    ///
    /// let config = LeptosServerFnConfig::new()
    ///     .with_payload_limit(8 * 1024 * 1024)
    ///     .with_ws_channel_buffer(512)
    ///     .with_ws_subprotocol("graphql-ws");
    /// ```
    pub const fn new() -> Self {
        Self {
            payload_limit: DEFAULT_PAYLOAD_LIMIT,
            ws_channel_buffer: DEFAULT_WS_CHANNEL_BUFFER,
            ws_subprotocol: None,
        }
    }

    /// Sets the maximum accepted server-function payload size in bytes — for
    /// buffered and streaming HTTP request bodies and for WebSocket messages
    /// (see [`payload_limit`](Self::payload_limit)).
    pub const fn with_payload_limit(mut self, payload_limit: usize) -> Self {
        self.payload_limit = payload_limit;
        self
    }

    /// Sets [`ws_channel_buffer`](Self::ws_channel_buffer), the buffer size of
    /// the WebSocket channels of streaming server functions.
    pub const fn with_ws_channel_buffer(mut self, ws_channel_buffer: usize) -> Self {
        self.ws_channel_buffer = ws_channel_buffer;
        self
    }

    /// Sets the WebSocket subprotocol this adapter may echo during
    /// upgrade if the client offered the same value.
    pub const fn with_ws_subprotocol(mut self, ws_subprotocol: &'static str) -> Self {
        self.ws_subprotocol = Some(ws_subprotocol);
        self
    }
}

impl Default for LeptosServerFnConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// The response that the adapter sends for a request in place of the
/// response of that request when application code panicked before the
/// adapter returned that response.
///
/// Register it with
/// `App::with_config(WebAppConfig::new().set_value(response))`. Without one, the
/// adapter answers such a request with `500 Internal Server Error` and an
/// empty body. Where the adapter answers a panic of application code this
/// way is given by [the guide on the runtime](crate::guide::runtime) and
/// the documentation of [`NtexExecutor`](crate::NtexExecutor) and
/// [`get_server_fn_service`](crate::get_server_fn_service).
///
/// - The panic of the application code is reported once, before the
///   function of a `PanicResponse` is called.
/// - The function is called with the request, without a current reactive
///   Owner, and only while the headers of the response of the request have
///   not been sent. After the headers, the body of the response ends with an
///   error instead, as those documentations say.
/// - When the function panics, or the `size` of the body of the response
///   that it returns panics, the request is answered with `500` and an empty
///   body, and that panic is reported once.
/// - When the status of the response that the function returns is
///   informational (`1xx`), which is not the status of a final response
///   (RFC 9110, section 15.2), `500` with an empty body takes the place of
///   that response, and the first such status in a process is reported
///   once.
/// - A panic in a poll of the body of the response that it returns ends that
///   body with an error after the headers, and is reported once.
///
/// ```no_run
/// use leptos_ntex_unofficial::PanicResponse;
/// use ntex::web::{App, HttpResponse, WebAppConfig};
///
/// # fn example() {
/// let _app = App::default().with_config(WebAppConfig::new().set_value(PanicResponse::new(
///     |_req| {
///         HttpResponse::InternalServerError()
///             .content_type("text/html; charset=utf-8")
///             .body("<h1>Something went wrong</h1>")
///     },
/// )));
/// # }
/// ```
#[derive(Clone)]
pub struct PanicResponse(Arc<AppHeld<Respond>>);

/// The function of a [`PanicResponse`].
type Respond = Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>;

impl PanicResponse {
    /// The `PanicResponse` whose response for a request is the one that
    /// `respond` returns for it.
    pub fn new(respond: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static) -> Self {
        Self(Arc::new(AppHeld::new(Box::new(respond))))
    }

    /// Whether `response` is the response with which the adapter answered a
    /// panic of application code, as the documentation of this type gives:
    /// the response of the registered function, or the empty `500`. The
    /// adapter marks such a response in its extensions; a response that
    /// replaces it carries no mark.
    ///
    /// ```no_run
    /// use leptos_ntex_unofficial::PanicResponse;
    /// use ntex::web::HttpResponse;
    ///
    /// fn finish(response: HttpResponse) -> HttpResponse {
    ///     if PanicResponse::is_answer(&response) {
    ///         return response;
    ///     }
    ///     // Apply the `ResponseOptions` of the request here.
    ///     response
    /// }
    /// # let _ = finish;
    /// ```
    pub fn is_answer(response: &HttpResponse) -> bool {
        crate::entry::is_panic_answer(response)
    }

    /// The response of the function for `req`, with its body inside its
    /// boundary; `Err` when the function, or the `size` of the body of its
    /// response, panicked.
    pub(crate) fn respond(&self, req: &HttpRequest) -> Result<HttpResponse, crate::owner::Stopped> {
        use crate::owner::{Bare, Boundary};
        let response =
            crate::owner::caught(Bare::Ownerless, Boundary::PanicResponse, || (self.0)(req))?;
        crate::owner::bounded_body(Bare::Ownerless, Boundary::PanicResponse, response)
    }
}

impl std::fmt::Debug for PanicResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanicResponse").finish_non_exhaustive()
    }
}

/// The largest buffer that `futures::channel::mpsc::channel` accepts.
const MAX_WS_CHANNEL_BUFFER: usize = (usize::MAX >> 2) - 1;

/// The buffer of the channels of one WebSocket connection for `configured`,
/// a value of [`LeptosServerFnConfig::ws_channel_buffer`], as that field
/// describes.
pub(crate) fn ws_channel_capacity(configured: usize) -> usize {
    configured.min(MAX_WS_CHANNEL_BUFFER)
}

pub(crate) fn server_fn_config(req: &HttpRequest) -> LeptosServerFnConfig {
    req.app_value::<LeptosServerFnConfig>()
        .copied()
        .unwrap_or_default()
}

/// Request-scoped sentinel used to promote a `server_fn` oversize-payload
/// error into a real HTTP 413 response in the outer ntex handler.
///
/// `server_fn` 0.8 has no dedicated `RequestTooLarge` error variant, so we
/// cannot influence the HTTP status from inside `try_into_bytes` /
/// `try_into_string` / `try_into_stream`. Instead those methods insert
/// this marker via `HttpRequest::extensions_mut()` before returning the
/// generic `Args` error. The public handler checks the extension once after
/// the server-fn pipeline returns its response. An overflow observed only when
/// a lazy response body is polled is too late for this status promotion, even
/// before any response bytes reach the client. Private — the marker is an
/// internal implementation detail.
#[derive(Copy, Clone)]
pub(crate) struct PayloadTooLarge;

/// What a request declares as the length of its body; the classes are those
/// of [`declared_length`].
enum DeclaredLength {
    Absent,
    Number(u64),
    Unreadable,
}

/// The [`DeclaredLength`] of `req`: `Absent` when `req` has no
/// `Content-Length` field; `Number` when [`field::text`] of the value that
/// [`HeaderMap::get`] returns for it gives text that `u64::from_str` reads;
/// `Unreadable` otherwise.
///
/// [`HeaderMap::get`]: ntex::http::HeaderMap::get
/// [`field::text`]: crate::field::text
fn declared_length(req: &HttpRequest) -> DeclaredLength {
    let Some(value) = req.headers().get(header::CONTENT_LENGTH) else {
        return DeclaredLength::Absent;
    };
    match crate::field::text(value).and_then(|text| text.parse::<u64>().ok()) {
        Some(length) => DeclaredLength::Number(length),
        None => DeclaredLength::Unreadable,
    }
}

/// Whether the [`DeclaredLength`] of `req` exceeds `limit`: `false` for
/// `Absent`, `length > limit` for `Number(length)`, and `true` for
/// `Unreadable`.
pub(crate) fn content_length_exceeds(req: &HttpRequest, limit: usize) -> bool {
    match declared_length(req) {
        DeclaredLength::Absent => false,
        DeclaredLength::Number(length) => length > limit as u64,
        DeclaredLength::Unreadable => true,
    }
}

/// A weight of RFC 9110 §12.4.2, in thousandths: `0..=1000`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Qvalue(u16);

impl Qvalue {
    /// The weight `1`.
    pub(crate) const ONE: Self = Self(1000);

    /// The weight that `text` spells by the production of RFC 9110 §12.4.2,
    /// `qvalue = ( "0" [ "." 0*3DIGIT ] ) / ( "1" [ "." 0*3("0") ] )`, where
    /// `DIGIT` is an ASCII digit; `None` for a `text` outside it, whitespace
    /// around the number included.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
        if fraction.len() > 3 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let thousandths = fraction
            .bytes()
            .chain(std::iter::repeat(b'0'))
            .take(3)
            .fold(0, |sum, digit| sum * 10 + u16::from(digit - b'0'));
        match integer {
            "0" => Some(Self(thousandths)),
            "1" if thousandths == 0 => Some(Self::ONE),
            _ => None,
        }
    }

    /// Whether the weight is `0`, by which a client refuses the member that
    /// carries it.
    pub(crate) fn refuses(self) -> bool {
        self.0 == 0
    }
}

/// Upper bound on the buffer capacity reserved up-front from a declared
/// `Content-Length`, before any body byte has actually arrived. The
/// declaration is client-controlled: without a cap, N parallel connections
/// each declaring (up to) the configured limit and then trickling the body
/// would reserve N × limit of memory before sending a single byte. 64 KiB
/// keeps the up-front reservation small (actix-web caps its eager body
/// buffer at 32 KiB for the same reason); the buffer still grows on demand
/// as real chunks arrive, so honest large uploads pay only amortized
/// reallocation, not a changed limit.
pub(crate) const INITIAL_PAYLOAD_CAPACITY_CAP: usize = 64 * 1024;

/// Initial buffer capacity for collecting a request body: the declared
/// `Content-Length` when it is plausible (present and within `limit`),
/// clamped to [`INITIAL_PAYLOAD_CAPACITY_CAP`] so the declaration alone
/// cannot reserve large allocations. An absent or over-limit declaration
/// reserves nothing.
pub(crate) fn initial_payload_capacity(content_length: Option<usize>, limit: usize) -> usize {
    content_length
        .filter(|declared| *declared <= limit)
        .unwrap_or(0)
        .min(INITIAL_PAYLOAD_CAPACITY_CAP)
}

/// [`initial_payload_capacity`] under `limit` of the length of the
/// [`DeclaredLength`] of `req` when it is a `Number` that `usize` holds, and
/// of `None` otherwise.
pub(crate) fn payload_capacity(req: &HttpRequest, limit: usize) -> usize {
    let declared = match declared_length(req) {
        DeclaredLength::Number(length) => usize::try_from(length).ok(),
        DeclaredLength::Absent | DeclaredLength::Unreadable => None,
    };
    initial_payload_capacity(declared, limit)
}

#[cfg(test)]
#[path = "config_specs.rs"]
mod specs;
