//! Connection ownership and RFC 6455 checks missing from ntex's WS convenience API.

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use futures::{
    FutureExt, Sink, Stream,
    channel::{mpsc, oneshot},
    future::{BoxFuture, Shared, poll_fn},
};
use ntex::{
    codec::Decoder,
    http::{self, Payload, StatusCode, header},
    io::{IoBoxed, IoRef, RecvError},
    util::{Bytes as NBytes, BytesMut as NBytesMut},
    web::{HttpRequest, HttpResponse},
    ws::{self, CloseCode, CloseReason, Frame, Item, Message},
};
use or_poisoned::OrPoisoned;
use send_wrapper::SendWrapper;
use server_fn::{
    error::{FromServerFnError, ServerFnErrorErr},
    middleware::{BoxedService, Service},
};
use std::{
    cell::Cell,
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Poll,
};

use crate::{
    LeptosServerFnConfig,
    config::{server_fn_config, ws_channel_capacity},
    diag::{self, Level},
    response::{
        FAILED_REPRESENTATION_HEADERS, NtexResponse, REPRESENTATION_HEADERS, ResponseOptions,
    },
    server_fn::{NtexRequest, NtexServerResponse},
};

/// Shared only within one dispatch. An upgrade takes the sender into its
/// [`Connection`].
#[derive(Clone)]
pub(crate) struct ConnectionScope {
    sender: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    pub(crate) cancelled: Shared<BoxFuture<'static, ()>>,
}

impl ConnectionScope {
    pub(crate) fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            sender: Arc::new(Mutex::new(Some(sender))),
            cancelled: async {
                let _ = receiver.await;
            }
            .boxed()
            .shared(),
        }
    }

    fn take_sender(&self) -> Option<oneshot::Sender<()>> {
        self.sender.lock().or_poisoned().take()
    }
}

/// The protocol versions that a handshake may name in its
/// `Sec-WebSocket-Version` field. The refusal of
/// [`Requirement::VersionSupported`] lists them in this order.
const SUPPORTED_VERSIONS: &[&str] = &["13", "8", "7"];

/// What a WebSocket handshake must satisfy. [`Requirement::first_unmet`]
/// checks the requirements in the order of [`Requirement::ALL`] with
/// [`Requirement::holds`], and [`Requirement::refusal`] answers a handshake
/// that misses one with a reason phrase, [`Requirement::reason`], that
/// names it.
///
/// A refused upgrade leaves the requirement in the extensions of its
/// request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Requirement {
    /// The method is `GET`.
    Get,
    /// The request is HTTP/1.1.
    Http11,
    /// An `Upgrade` field lists the token `websocket`, in any case.
    UpgradeWebsocket,
    /// A `Connection` field lists the token `upgrade`, in any case.
    ConnectionUpgrade,
    /// The request has a `Sec-WebSocket-Version` field.
    VersionPresent,
    /// The request has one `Sec-WebSocket-Version` field, and it names one
    /// of [`SUPPORTED_VERSIONS`].
    VersionSupported,
    /// The request has one `Sec-WebSocket-Key` field, and it is 16 bytes in
    /// base64.
    Key,
    /// [`offered_subprotocols`] reads a list from the
    /// `Sec-WebSocket-Protocol` fields of the request.
    Subprotocols,
    /// ntex flagged the request as an upgrade and attached a connection to
    /// it.
    ConnectionHandedOver,
}

impl Requirement {
    /// The requirements in the order they are checked.
    pub(crate) const ALL: [Self; 9] = [
        Self::Get,
        Self::Http11,
        Self::UpgradeWebsocket,
        Self::ConnectionUpgrade,
        Self::VersionPresent,
        Self::VersionSupported,
        Self::Key,
        Self::Subprotocols,
        Self::ConnectionHandedOver,
    ];

    /// The first requirement that `request` does not satisfy, or `None`
    /// when it satisfies them all.
    pub(crate) fn first_unmet(request: &HttpRequest) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|requirement| !requirement.holds(request))
    }

    /// Whether `request` satisfies the requirement.
    fn holds(self, request: &HttpRequest) -> bool {
        let headers = request.headers();
        match self {
            Self::Get => request.method() == http::Method::GET,
            Self::Http11 => request.version() == http::Version::HTTP_11,
            Self::UpgradeWebsocket => has_token(request, header::UPGRADE, "websocket"),
            Self::ConnectionUpgrade => has_token(request, header::CONNECTION, "upgrade"),
            Self::VersionPresent => headers.contains_key(header::SEC_WEBSOCKET_VERSION),
            Self::VersionSupported => {
                let mut versions = headers.get_all(header::SEC_WEBSOCKET_VERSION);
                match (versions.next(), versions.next()) {
                    (Some(version), None) => SUPPORTED_VERSIONS
                        .iter()
                        .any(|supported| version.as_bytes() == supported.as_bytes()),
                    _ => false,
                }
            }
            Self::Key => {
                let mut keys = headers.get_all(header::SEC_WEBSOCKET_KEY);
                let mut nonce = [0; 16];
                match (keys.next(), keys.next()) {
                    (Some(key), None) => {
                        STANDARD.decode_slice(key.as_bytes(), &mut nonce) == Ok(16)
                    }
                    _ => false,
                }
            }
            Self::Subprotocols => offered_subprotocols(request).is_some(),
            Self::ConnectionHandedOver => carried_connection(request).is_some(),
        }
    }

    /// The reason phrase of the refusal.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Get => "Method Not Allowed",
            Self::Http11 => "WebSocket requires HTTP/1.1",
            Self::UpgradeWebsocket => "No WebSocket UPGRADE header found",
            Self::ConnectionUpgrade => "No CONNECTION upgrade",
            Self::VersionPresent => "Websocket version header is required",
            Self::VersionSupported => "Unsupported version",
            Self::Key => "Handshake error",
            Self::Subprotocols => "Invalid Sec-WebSocket-Protocol",
            Self::ConnectionHandedOver => "Connection upgrade is not available",
        }
    }

    /// The response that refuses a handshake that misses the requirement,
    /// with [`Requirement::reason`] as its reason phrase.
    pub(crate) fn refusal(self) -> HttpResponse {
        let mut response = match self {
            Self::Get => {
                let mut response = HttpResponse::MethodNotAllowed();
                response.header(header::ALLOW, "GET");
                response
            }
            Self::VersionSupported => {
                let mut response = HttpResponse::BadRequest();
                response.header(header::SEC_WEBSOCKET_VERSION, SUPPORTED_VERSIONS.join(", "));
                response
            }
            Self::Http11
            | Self::UpgradeWebsocket
            | Self::ConnectionUpgrade
            | Self::VersionPresent
            | Self::Key
            | Self::Subprotocols
            | Self::ConnectionHandedOver => HttpResponse::BadRequest(),
        };
        response.reason(self.reason()).finish()
    }
}

/// The connection of `request` when ntex flagged `request` as an upgrade and
/// attached its connection to it.
fn carried_connection(request: &HttpRequest) -> Option<&IoRef> {
    request.io().filter(|_| request.head().upgrade())
}

fn has_token(req: &HttpRequest, name: header::HeaderName, token: &str) -> bool {
    req.headers().get_all(name).any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    })
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// The subprotocols that the `Sec-WebSocket-Protocol` fields of `req`
/// offer, or `None` when the request has such fields and they do not hold a
/// non-empty list of unique tokens.
fn offered_subprotocols(req: &HttpRequest) -> Option<HashSet<&str>> {
    let mut fields = req
        .headers()
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .peekable();
    let has_protocols = fields.peek().is_some();
    let mut protocols = HashSet::new();
    for value in fields {
        let value = value.to_str().ok()?;
        for protocol in value.split(',') {
            let protocol = protocol.trim_matches([' ', '\t']);
            // RFC 9110 §5.6.1.2: empty list elements do not count as offers.
            if protocol.is_empty() {
                continue;
            }
            // RFC 6455 §4.1/§11.3.4: unique tokens across the combined list.
            if !is_token(protocol) || !protocols.insert(protocol) {
                return None;
            }
        }
    }
    // RFC 6455 §4.3: a present offer is 1#token, including across fields.
    if has_protocols && protocols.is_empty() {
        return None;
    }
    Some(protocols)
}

type UpgradedConnection = (
    mpsc::Receiver<Result<Bytes, Bytes>>,
    mpsc::Sender<Bytes>,
    NtexServerResponse,
);

/// How long a closing server waits for the peer to finish its side of the
/// close handshake before shutting the transport down.
const CLOSE_DRAIN_TIMEOUT: ntex::time::Millis = ntex::time::Millis(1_000);

/// Consumes and discards every incoming byte, so that a closing connection
/// drains what the peer still sends without decoding it.
struct Drain;

impl Decoder for Drain {
    type Item = ();
    type Error = std::io::Error;

    fn decode(&self, src: &mut NBytesMut) -> Result<Option<()>, std::io::Error> {
        if src.is_empty() {
            Ok(None)
        } else {
            src.clear();
            Ok(Some(()))
        }
    }
}

/// A handshake that satisfies the requirements, with the subprotocol selected
/// for it and the [`Connection`] that its task will serve. Building it reads
/// and writes nothing on the connection of the request.
pub(crate) struct Upgrade {
    protocol: Option<header::HeaderValue>,
    connection: Connection,
}

/// Marks a request whose upgrade [`Upgrading`] finishes once the service of
/// the function has returned its response.
#[derive(Clone, Copy)]
struct Deferred;

impl Upgrade {
    /// The upgrade of `request` for a function whose input error type is
    /// `I`, and the ends of the channels of its connection that the function
    /// holds; or the first requirement that `request` misses.
    fn prepare<I>(request: &HttpRequest) -> Result<(Self, Channels), Requirement>
    where
        I: FromServerFnError,
    {
        if let Some(requirement) = Requirement::first_unmet(request) {
            return Err(requirement);
        }
        // `Requirement::Subprotocols` holds, so the list is a valid one.
        let offered = offered_subprotocols(request).unwrap_or_default();
        let config = server_fn_config(request);
        // Only validated offers can be selected; an invalid configured value
        // never matches a token the client offered, and the configured value
        // has already passed the token grammar.
        let protocol = config
            .ws_subprotocol
            .filter(|protocol| offered.contains(protocol))
            .and_then(|protocol| header::HeaderValue::from_str(protocol).ok());
        let cancel =
            leptos::context::use_context::<ConnectionScope>().and_then(|scope| scope.take_sender());
        let (connection, channels) = Connection::new::<I>(&config, cancel);
        Ok((
            Self {
                protocol,
                connection,
            },
            channels,
        ))
    }

    /// Takes the connection of `request` from ntex, writes on it the `101`
    /// that [`switching_protocols`] builds with the fields that `application`
    /// returns, and spawns the task of the connection. `application` is
    /// called once the connection is taken. Returns
    /// [`Requirement::ConnectionHandedOver`] when ntex does not hand the
    /// connection over. When the `101` cannot be encoded, the connection is
    /// dropped with one diagnostic instead of served, and `Ok` is returned,
    /// since the request no longer has a connection to answer on.
    fn commit(
        self,
        request: &HttpRequest,
        application: impl FnOnce() -> header::HeaderMap,
    ) -> Result<(), Requirement> {
        let (io, http_codec) = request
            .head()
            .take_io()
            .ok_or(Requirement::ConnectionHandedOver)?;
        let response = switching_protocols(request, self.protocol, application());
        if io
            .encode(
                http::h1::Message::Item((response.into_parts().0, http::body::BodySize::Empty)),
                &http_codec,
            )
            .is_err()
        {
            diag::report(Level::Error, || {
                "the 101 response of a WebSocket upgrade could not be encoded; the connection is closed"
                    .to_owned()
            });
            return Ok(());
        }
        io.stop_timer();
        serve(io, self.connection);
        Ok(())
    }
}

/// `NtexRequest::try_into_websocket` of `request`, whose payload is
/// `connection`, for a function whose error type is `E` and whose input
/// error type is `I`.
///
/// For a request that [`Upgrading`] marked [`Deferred`], the [`Upgrade`]
/// goes into the extensions of the returned response, and [`settle`]
/// finishes it. Otherwise, it is committed here, before this function
/// returns.
pub(crate) fn upgrade<E, I>(
    request: HttpRequest,
    connection: Payload,
) -> Result<UpgradedConnection, E>
where
    E: FromServerFnError,
    I: FromServerFnError + 'static,
{
    // The function reads its input from the channels of the connection, not
    // from the payload of the request.
    drop(connection);
    let deferred = request.extensions().contains::<Deferred>();
    let upgraded = match (Upgrade::prepare::<I>(&request), deferred) {
        (Ok((upgrade, channels)), true) => {
            let response = HttpResponse::new(StatusCode::OK);
            response.extensions_mut().insert(upgrade);
            Ok((channels, response))
        }
        (Ok((upgrade, channels)), false) => upgrade
            .commit(&request, header::HeaderMap::new)
            .map(|()| (channels, HttpResponse::new(StatusCode::OK))),
        (Err(requirement), _) => Err(requirement),
    };
    match upgraded {
        Ok(((input, output), response)) => Ok((input, output, NtexServerResponse::from(response))),
        Err(requirement) => {
            request.extensions_mut().insert(requirement);
            Err(E::from_server_fn_error(ServerFnErrorErr::Request(
                requirement.reason().to_owned(),
            )))
        }
    }
}

/// The outermost service of a server function, which
/// [`chain`](super::registry::chain) puts around the function and its
/// middleware.
///
/// A request that does not carry its connection runs through the inner
/// service as it is. A request that carries it is marked [`Deferred`] and
/// runs while its connection is watched: when ntex reports the connection
/// disconnected before the inner service returns, the future of the inner
/// service is dropped, with the [`Upgrade`] that its response may already
/// carry. Otherwise the response of the inner service goes to [`settle`].
pub(crate) struct Upgrading(BoxedService<NtexRequest, NtexServerResponse>);

impl Upgrading {
    /// `service` inside an [`Upgrading`].
    pub(crate) fn around(
        service: BoxedService<NtexRequest, NtexServerResponse>,
    ) -> BoxedService<NtexRequest, NtexServerResponse> {
        BoxedService::new(service.ser, Self(service))
    }
}

impl Service<NtexRequest, NtexServerResponse> for Upgrading {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(ServerFnErrorErr) -> Bytes,
    ) -> Pin<Box<dyn Future<Output = NtexServerResponse> + Send>> {
        let request = req.0.0.clone();
        // ntex ends a connection after it answers a request that it flagged
        // as an upgrade, also after the handler dropped the payload of the
        // request, so this subscription is made once per connection.
        let Some(gone) = carried_connection(&request).map(IoRef::on_disconnect) else {
            return self.0.run(req);
        };
        request.extensions_mut().insert(Deferred);
        let run = self.0.run(req);
        Box::pin(SendWrapper::new(async move {
            match futures::future::select(run, gone).await {
                futures::future::Either::Left((response, _)) => settle(response, &request),
                futures::future::Either::Right(((), run)) => {
                    // The function, its middleware and the response they may
                    // hold, with its upgrade, are dropped here, in the
                    // context of the request.
                    drop(run);
                    NtexServerResponse::from(HttpResponse::new(StatusCode::OK))
                }
            }
        }))
    }
}

/// The answer to the handshake of `request`, whose service returned
/// `response`, by the rule that the rustdoc of
/// `NtexRequest::try_into_websocket` gives: the [`Upgrade`] that `response`
/// carries is committed, and ntex discards `response`, or it is dropped and
/// `response` is the answer. A response that carries no upgrade is
/// returned as it is.
fn settle(response: NtexServerResponse, request: &HttpRequest) -> NtexServerResponse {
    let upgrade = response.0.extensions_mut().remove::<Upgrade>();
    let Some(upgrade) = upgrade else {
        return response;
    };
    let options = leptos::context::use_context::<ResponseOptions>();
    let answered = response.0.status() != StatusCode::OK
        || options
            .as_ref()
            .is_some_and(|options| options.0.read().or_poisoned().status.is_some());
    if answered {
        return response;
    }
    match upgrade.commit(request, || application_fields(&response, options.as_ref())) {
        Ok(()) => response,
        Err(requirement) => {
            request.extensions_mut().insert(requirement);
            NtexServerResponse::from(requirement.refusal())
        }
    }
}

/// The header fields that the application gave the answer to a handshake:
/// those of `response`, with the headers of `options`, which are taken from
/// it, merged into them by `NtexResponse::extend_response_parts`.
fn application_fields(
    response: &NtexServerResponse,
    options: Option<&ResponseOptions>,
) -> header::HeaderMap {
    let mut fields = NtexResponse(HttpResponse::new(StatusCode::OK));
    *fields.0.headers_mut() = response.0.headers().clone();
    if let Some(options) = options {
        let mut parts = std::mem::take(&mut *options.0.write().or_poisoned());
        parts.status = None;
        fields.extend_response_parts(parts);
    }
    fields.take().headers().clone()
}

/// The `101` that answers the handshake of `request`, with `protocol` as
/// its `Sec-WebSocket-Protocol` and the fields of `application` for which
/// [`belongs_to_the_handshake`] does not hold.
fn switching_protocols(
    request: &HttpRequest,
    protocol: Option<header::HeaderValue>,
    application: header::HeaderMap,
) -> HttpResponse {
    // ntex's HTTP/1 encoder treats 101 as a stream regardless of BodySize.
    // Disable chunking explicitly; removing the header alone is insufficient.
    let mut response = ws::handshake_response(request.head())
        .no_chunking()
        .finish();
    for (name, value) in application.iter() {
        if !belongs_to_the_handshake(name) {
            response.headers_mut().append(name.clone(), value.clone());
        }
    }
    if let Some(protocol) = protocol {
        response
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
    }
    response.headers_mut().remove(header::TRANSFER_ENCODING);
    response
}

/// Whether a `101` takes the field `name` from its handshake and not from
/// the application: a field that [`REPRESENTATION_HEADERS`] or
/// [`FAILED_REPRESENTATION_HEADERS`] lists, `Connection`, `Keep-Alive`,
/// `Proxy-Connection`, `TE`, `Trailer` and
/// `Upgrade`, and a field whose name begins with `sec-websocket-`.
fn belongs_to_the_handshake(name: &header::HeaderName) -> bool {
    REPRESENTATION_HEADERS.contains(name)
        || FAILED_REPRESENTATION_HEADERS.contains(name)
        || [
            header::CONNECTION,
            header::HeaderName::from_static("keep-alive"),
            header::HeaderName::from_static("proxy-connection"),
            header::TE,
            header::TRAILER,
            header::UPGRADE,
        ]
        .contains(name)
        || name.as_str().starts_with("sec-websocket-")
}

/// What the task of one upgraded connection needs besides the transport.
struct Connection {
    /// `payload_limit` of the configuration: the largest message that the
    /// connection takes from the peer.
    limit: usize,
    input: mpsc::Sender<Result<Bytes, Bytes>>,
    output: mpsc::Receiver<Bytes>,
    /// Serializes, in the error type of the function, the error that the
    /// connection sends to the input when it refuses a frame of the peer.
    terminal_error: fn(String) -> Bytes,
    /// The sender of the [`ConnectionScope`] of the dispatch that prepared
    /// the connection, when it has one. It is dropped with the [`Upgrade`]
    /// that holds the connection or, once [`serve`] has the connection, when
    /// its pump ends; the rustdoc of `NtexServerFnBackend` states what that
    /// cancels.
    cancel: Option<oneshot::Sender<()>>,
    /// How long closing waits for the peer to finish its side.
    closing_wait: ntex::time::Millis,
}

/// The ends of the channels of a connection that the function holds: its
/// input and its output.
type Channels = (mpsc::Receiver<Result<Bytes, Bytes>>, mpsc::Sender<Bytes>);

impl Connection {
    /// The connection that `config` describes for a function whose error
    /// type is `I`, with `cancel`, and the ends of its channels that the
    /// function holds.
    fn new<I>(
        config: &LeptosServerFnConfig,
        cancel: Option<oneshot::Sender<()>>,
    ) -> (Self, Channels)
    where
        I: FromServerFnError,
    {
        let capacity = ws_channel_capacity(config.ws_channel_buffer);
        let (input, input_rx) = mpsc::channel(capacity);
        let (output_tx, output) = mpsc::channel(capacity);
        let connection = Self {
            limit: config.payload_limit,
            input,
            output,
            terminal_error: terminal_error::<I>,
            cancel,
            closing_wait: CLOSE_DRAIN_TIMEOUT,
        };
        (connection, (input_rx, output_tx))
    }
}

/// The error with `message` in `I`, the error type of a function, serialized
/// as the connection sends it to the input of the function when it refuses a
/// frame of the peer.
fn terminal_error<I: FromServerFnError>(message: String) -> Bytes {
    I::from_server_fn_error(ServerFnErrorErr::Args(message)).ser()
}

/// Spawns the task of `connection` over `io`.
fn serve(io: IoBoxed, connection: Connection) {
    let Connection {
        limit,
        input,
        output,
        terminal_error,
        cancel,
        closing_wait,
    } = connection;
    ntex::rt::spawn(async move {
        // Dropping a oneshot sender also signals cancellation on panic/unwind.
        let cancel = cancel;
        let reason = pump(&io, limit, terminal_error, input, output).await;
        drop(cancel);
        if let Some(reason) = reason {
            let _ = io.encode(Message::Close(reason), &ws::Codec::new());
            // RFC 6455 §7.1.1: after sending Close, keep reading until the peer
            // closes. Bytes the peer is still sending (for example the rest of
            // an oversized frame) would otherwise remain unread in the socket,
            // and closing then answers with a reset that can overtake the Close
            // frame. The wait is bounded like ntex's own disconnect timeout.
            let _ = ntex::time::timeout(closing_wait, async {
                while io.recv(&Drain).await.is_ok_and(|item| item.is_some()) {}
            })
            .await;
            io.close();
            io.on_disconnect().await;
        }
    });
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FrameError {
    Protocol(&'static str),
    InvalidText,
    TooBig,
    Ntex(ws::error::ProtocolError),
}

impl FrameError {
    fn reason(self, limit: usize) -> CloseReason {
        let (code, description) = match self {
            Self::TooBig | Self::Ntex(ws::error::ProtocolError::Overflow) => (
                CloseCode::Size,
                format!("message exceeds limit of {limit} bytes"),
            ),
            Self::InvalidText => (
                CloseCode::Invalid,
                "text frame payload is not valid UTF-8".to_owned(),
            ),
            Self::Protocol(message) => (CloseCode::Protocol, message.to_owned()),
            Self::Ntex(error) => (CloseCode::Protocol, error.to_string()),
        };
        CloseReason {
            code,
            description: Some(description),
        }
    }
}

/// Validate fields that ntex's decoded Frame no longer represents.
pub(crate) struct CheckedCodec {
    codec: ws::Codec,
    fragmented: Cell<bool>,
}

impl CheckedCodec {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            codec: ws::Codec::new().max_size(limit.max(125)),
            fragmented: Cell::new(false),
        }
    }
}

impl Decoder for CheckedCodec {
    type Item = Frame;
    type Error = FrameError;

    fn decode(&self, bytes: &mut NBytesMut) -> Result<Option<Frame>, FrameError> {
        use FrameError::Protocol;
        if bytes.len() < 2 {
            return Ok(None);
        }
        let first = bytes[0];
        let opcode = first & 15;
        let finished = first & 128 != 0;
        let short_len = bytes[1] & 127;
        if first & 0x70 != 0 {
            return Err(Protocol("reserved frame bits without an extension"));
        }
        if opcode >= 8 && (!finished || short_len > 125) {
            return Err(Protocol("invalid control frame"));
        }
        if matches!(opcode, 1 | 2) && self.fragmented.get() {
            return Err(Protocol("data frame interrupts a fragmented message"));
        }
        let header_len = match short_len {
            126 => 4,
            127 => 10,
            _ => 2,
        };
        if bytes.len() < header_len {
            return Ok(None);
        }
        if short_len == 126 && u16::from_be_bytes([bytes[2], bytes[3]]) < 126 {
            return Err(Protocol("nonminimal frame length"));
        }
        if short_len == 127 {
            let length =
                u64::from_be_bytes(bytes[2..10].try_into().expect("header length checked"));
            if length < 65536 || length >> 63 != 0 {
                return Err(Protocol("invalid extended frame length"));
            }
        }
        if opcode == 8 {
            if short_len == 1 {
                return Err(Protocol("incomplete close code"));
            }
            let masked = bytes[1] & 128 != 0;
            let payload_start = header_len + usize::from(masked) * 4;
            let payload_len = usize::from(short_len);
            if bytes.len() < payload_start + payload_len {
                return Ok(None);
            }
            let mut payload = [0; 125];
            for (index, byte) in bytes[payload_start..payload_start + payload_len]
                .iter()
                .enumerate()
            {
                payload[index] = *byte
                    ^ if masked {
                        bytes[header_len + index % 4]
                    } else {
                        0
                    };
            }
            if payload_len >= 2 {
                let code = u16::from_be_bytes([payload[0], payload[1]]);
                // RFC 6455 / IANA: exclude local-only and unassigned protocol codes.
                if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
                    return Err(Protocol("invalid close code"));
                }
                if std::str::from_utf8(&payload[2..payload_len]).is_err() {
                    return Err(FrameError::InvalidText);
                }
            }
        }
        let frame = self.codec.decode(bytes).map_err(FrameError::Ntex)?;
        if frame.is_some() {
            if matches!(opcode, 1 | 2) && !finished {
                self.fragmented.set(true);
            }
            if opcode == 0 && finished {
                self.fragmented.set(false);
            }
        }
        Ok(frame)
    }
}

#[derive(Default)]
struct Assembly(Option<(bool, BytesMut)>);

impl Assembly {
    fn data(&mut self, frame: Frame, limit: usize) -> Result<Option<Bytes>, FrameError> {
        let (text, bytes) = match frame {
            Frame::Binary(b) => (false, b),
            Frame::Text(b) => (true, b),
            _ => return Ok(None),
        };
        if bytes.len() > limit {
            return Err(FrameError::TooBig);
        }
        if text && std::str::from_utf8(&bytes).is_err() {
            return Err(FrameError::InvalidText);
        }
        // A decoded frame can share a much larger transport read allocation.
        // Retained application messages own only their validated payload bytes.
        Ok(Some(Bytes::copy_from_slice(&bytes)))
    }

    fn accept(&mut self, frame: Frame, limit: usize) -> Result<Option<Bytes>, FrameError> {
        match frame {
            Frame::Continuation(Item::FirstText(ref b) | Item::FirstBinary(ref b)) => {
                if self.0.is_some() {
                    return Err(FrameError::Protocol("fragment already started"));
                }
                if b.len() > limit {
                    return Err(FrameError::TooBig);
                }
                let text = matches!(frame, Frame::Continuation(Item::FirstText(_)));
                self.0 = Some((text, BytesMut::from(b.as_ref())));
                Ok(None)
            }
            Frame::Continuation(Item::Continue(ref b) | Item::Last(ref b)) => {
                let Some((_, bytes)) = self.0.as_mut() else {
                    return Err(FrameError::Protocol("fragment not started"));
                };
                if b.len() > limit.saturating_sub(bytes.len()) {
                    return Err(FrameError::TooBig);
                }
                bytes.extend_from_slice(b);
                if matches!(frame, Frame::Continuation(Item::Last(_))) {
                    let (text, bytes) = self.0.take().expect("fragment checked");
                    if text && std::str::from_utf8(&bytes).is_err() {
                        return Err(FrameError::InvalidText);
                    }
                    Ok(Some(bytes.freeze()))
                } else {
                    Ok(None)
                }
            }
            other => self.data(other, limit),
        }
    }
}

async fn pump(
    io: &IoBoxed,
    limit: usize,
    terminal_error: fn(String) -> Bytes,
    mut input: mpsc::Sender<Result<Bytes, Bytes>>,
    mut output: mpsc::Receiver<Bytes>,
) -> Option<Option<CloseReason>> {
    let codec = CheckedCodec::new(limit);
    let mut assembly = Assembly::default();
    let mut disconnected = io.on_disconnect();
    let mut input_open = true;
    poll_fn(|cx| {
        // One task owns all IO polling: Io uses one dispatch waker for read/flush.
        for _ in 0..32 {
            if Pin::new(&mut disconnected).poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            let mut progress = false;
            match io.poll_flush(cx, false) {
                Poll::Ready(Err(_)) => return Poll::Ready(None),
                Poll::Ready(Ok(())) => match Pin::new(&mut output).poll_next(cx) {
                    Poll::Ready(Some(bytes)) => {
                        if io
                            .encode(
                                Message::Binary(NBytes::copy_from_slice(&bytes)),
                                &codec.codec,
                            )
                            .is_err()
                        {
                            return Poll::Ready(None);
                        }
                        progress = true;
                    }
                    Poll::Ready(None) => return Poll::Ready(Some(None)),
                    Poll::Pending => {}
                },
                Poll::Pending => {}
            }
            // A Pong also writes bytes, so decode only while output can progress.
            if matches!(io.poll_flush(cx, false), Poll::Ready(Ok(()))) {
                let ready = if input_open {
                    match Pin::new(&mut input).poll_ready(cx) {
                        Poll::Ready(Err(_)) => {
                            input_open = false;
                            Poll::Ready(Ok(()))
                        }
                        ready => ready,
                    }
                } else {
                    Poll::Ready(Ok(()))
                };
                match ready {
                    Poll::Ready(Ok(())) => match io.poll_recv(&codec, cx) {
                        Poll::Ready(Ok(Frame::Close(reason))) => return Poll::Ready(Some(reason)),
                        Poll::Ready(Ok(Frame::Ping(bytes))) => {
                            let _ = io.encode(Message::Pong(bytes), &codec.codec);
                            progress = true;
                        }
                        Poll::Ready(Ok(Frame::Pong(_))) => {
                            progress = true;
                        }
                        Poll::Ready(Ok(frame)) => {
                            progress = true;
                            match assembly.accept(frame, limit) {
                                Ok(Some(bytes)) => {
                                    if input_open
                                        && Pin::new(&mut input).start_send(Ok(bytes)).is_err()
                                    {
                                        input_open = false;
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    return Poll::Ready(Some(Some(report_error(
                                        &mut input,
                                        error,
                                        limit,
                                        terminal_error,
                                    ))));
                                }
                            }
                        }
                        Poll::Ready(Err(RecvError::Decoder(error))) => {
                            return Poll::Ready(Some(Some(report_error(
                                &mut input,
                                error,
                                limit,
                                terminal_error,
                            ))));
                        }
                        Poll::Ready(Err(RecvError::WriteBackpressure)) | Poll::Pending => {}
                        Poll::Ready(Err(_)) => return Poll::Ready(None),
                    },
                    Poll::Ready(Err(_)) => unreachable!("sender failure handled above"),
                    Poll::Pending => {
                        io.pause();
                    }
                }
            }
            if !progress {
                return Poll::Pending;
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn report_error(
    input: &mut mpsc::Sender<Result<Bytes, Bytes>>,
    error: FrameError,
    limit: usize,
    terminal_error: fn(String) -> Bytes,
) -> CloseReason {
    let reason = error.reason(limit);
    // Teardown must never wait for an application that stopped reading input.
    let _ = input.try_send(Err(terminal_error(
        reason.description.clone().unwrap_or_default(),
    )));
    reason
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use futures::SinkExt;
    use lets_expect::*;
    use ntex::{
        codec::Encoder,
        io::{Io, testing::IoTest},
    };
    use server_fn::error::ServerFnError;

    fn run<T: 'static>(future: impl Future<Output = T> + 'static) -> T {
        ntex::rt::System::build()
            .testing()
            .build(ntex::rt::DefaultRuntime)
            .block_on(future)
    }

    #[derive(Debug)]
    struct IncomingObservation {
        paused_messages: usize,
        delivered: Vec<u32>,
        cancelled: bool,
    }

    async fn incoming() -> IncomingObservation {
        let (client, server) = IoTest::create();
        let io = Io::new(server, ntex::SharedCfg::default()).boxed();
        let (input_tx, mut input_rx) = mpsc::channel(1);
        let (_output_tx, output_rx) = mpsc::channel(1);
        let mut connection = Box::pin(pump(
            &io,
            1024,
            terminal_error::<ServerFnError>,
            input_tx,
            output_rx,
        ));
        let codec = ws::Codec::new().client_mode();
        let mut frames = ntex::util::BytePages::default();
        for index in 0..32u32 {
            codec
                .encodev(
                    Message::Binary(NBytes::copy_from_slice(&index.to_be_bytes())),
                    &mut frames,
                )
                .unwrap();
        }
        client.write(frames.freeze());
        // Readiness is observed after polling the real pump to its blocked state.
        let paused_messages = ntex::time::timeout(
            ntex::time::Millis(1000),
            poll_fn(|cx| {
                assert!(connection.as_mut().poll(cx).is_pending());
                let messages = input_rx.size_hint().0;
                if messages > 0 {
                    Poll::Ready(messages)
                } else {
                    Poll::Pending
                }
            }),
        )
        .await
        .expect("input reaches the paused consumer");
        let mut delivered = Vec::new();
        for _ in 0..32 {
            let bytes = ntex::time::timeout(
                ntex::time::Millis(1000),
                poll_fn(|cx| {
                    assert!(connection.as_mut().poll(cx).is_pending());
                    Pin::new(&mut input_rx).poll_next(cx)
                }),
            )
            .await
            .expect("input resumes")
            .unwrap()
            .unwrap();
            delivered.push(u32::from_be_bytes(bytes.as_ref().try_into().unwrap()));
        }
        io.terminate();
        let cancelled = connection.await.is_none();
        IncomingObservation {
            paused_messages,
            delivered,
            cancelled,
        }
    }

    lets_expect! {
        expect(run(incoming())) as incoming_flow {
            to bounds_a_paused_consumer_to_the_buffer_and_one_reservation { have(paused_messages) equal(2) }
            to delivers_after_resumption { have(delivered) equal((0..32).collect::<Vec<_>>()) }
            to finishes_on_disconnect { have(cancelled) be_true }
        }
    }

    #[derive(Debug)]
    struct OutgoingObservation {
        buffered: usize,
        sent_before_resume: usize,
        received: Vec<u32>,
        payloads_intact: bool,
    }

    async fn outgoing() -> OutgoingObservation {
        let (client, server) = IoTest::create();
        // Zero transport capacity is an explicit dependency outcome, not a delay.
        client.remote_buffer_cap(0);
        let io = Io::new(server, ntex::SharedCfg::default()).boxed();
        let (input_tx, _input_rx) = mpsc::channel(1);
        let (mut output_tx, output_rx) = mpsc::channel(1);
        let mut connection = Box::pin(pump(
            &io,
            1024,
            terminal_error::<ServerFnError>,
            input_tx,
            output_rx,
        ));
        let sent = std::cell::Cell::new(0);
        let producer = async {
            for index in 0..512u32 {
                let mut bytes = vec![0; 16384];
                bytes[..4].copy_from_slice(&index.to_be_bytes());
                output_tx.send(Bytes::from(bytes)).await.unwrap();
                sent.set(sent.get() + 1);
            }
        };
        futures::pin_mut!(producer);
        let mut producer_done = false;
        let buffered = ntex::time::timeout(
            ntex::time::Millis(1000),
            poll_fn(|cx| {
                if !producer_done {
                    producer_done = producer.as_mut().poll(cx).is_ready();
                }
                assert!(connection.as_mut().poll(cx).is_pending());
                if io.is_wr_backpressure() {
                    Poll::Ready(io.with_write_buf(|buffer| buffer.len()).unwrap())
                } else {
                    Poll::Pending
                }
            }),
        )
        .await
        .expect("transport backpressure reached");
        let sent_before_resume = sent.get();
        client.remote_buffer_cap(65536);
        let mut bytes = NBytesMut::new();
        let codec = ws::Codec::new().client_mode();
        let mut received = Vec::new();
        let mut payloads_intact = true;
        while received.len() < 512 {
            let chunk = ntex::time::timeout(
                ntex::time::Millis(1000),
                poll_fn(|cx| {
                    if !producer_done {
                        producer_done = producer.as_mut().poll(cx).is_ready();
                    }
                    assert!(connection.as_mut().poll(cx).is_pending());
                    let chunk = client.read_any();
                    if chunk.is_empty() {
                        let read = client.read();
                        futures::pin_mut!(read);
                        read.poll(cx)
                    } else {
                        Poll::Ready(Ok(chunk))
                    }
                }),
            )
            .await
            .expect("output resumes")
            .unwrap();
            bytes.extend_from_slice(&chunk);
            while let Some(frame) = codec.decode(&mut bytes).unwrap() {
                let Frame::Binary(payload) = frame else {
                    panic!("unexpected output: {frame:?}");
                };
                payloads_intact &= payload.len() == 16384
                    && payload
                        .get(4..)
                        .is_some_and(|suffix| suffix.iter().all(|byte| *byte == 0));
                received.push(
                    payload
                        .get(..4)
                        .map(|prefix| u32::from_be_bytes(prefix.try_into().unwrap()))
                        .unwrap_or(u32::MAX),
                );
            }
            client.remote_buffer_cap(65536);
        }
        io.terminate();
        let _ = connection.await;
        OutgoingObservation {
            buffered,
            sent_before_resume,
            received,
            payloads_intact,
        }
    }

    fn bounded_encoded_bytes(result: &OutgoingObservation) -> AssertionResult {
        if result.buffered <= 32768 {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected at most 32768 encoded bytes, got {}",
                result.buffered
            )]))
        }
    }
    fn bounded_production(result: &OutgoingObservation) -> AssertionResult {
        if result.sent_before_resume < 512 {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "producer completed {} messages while transport was paused",
                result.sent_before_resume
            )]))
        }
    }
    lets_expect! {
        expect(run(outgoing())) as outgoing_flow {
            to bounds_encoded_bytes_when_the_peer_stops_reading { bounded_encoded_bytes }
            to stops_the_upstream_producer { bounded_production }
            to preserves_the_sequence_after_reading_resumes { have(received) equal((0..512).collect::<Vec<_>>()) }
            to preserves_payload_bytes_after_reading_resumes { have(payloads_intact) be_true }
        }
    }
}

#[cfg(test)]
#[path = "websocket_specs.rs"]
mod specs;
