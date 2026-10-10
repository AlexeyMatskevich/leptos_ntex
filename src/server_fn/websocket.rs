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
    task::{Context, Poll},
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
/// [`Connection`], and [`Requirement::ConnectionHandedOver`] does not hold in
/// the dispatch after that.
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

    /// Whether no upgrade has taken the sender of the scope yet.
    fn holds_its_sender(&self) -> bool {
        self.sender.lock().or_poisoned().is_some()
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
    /// [`carried_connection`] has the connection of the request, and no upgrade
    /// has taken the sender of the [`ConnectionScope`] of the context, when the
    /// context has one, so that a dispatch that provides that scope prepares
    /// one upgrade.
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
            Self::ConnectionHandedOver => {
                carried_connection(request).is_some()
                    && leptos::context::use_context::<ConnectionScope>()
                        .is_none_or(|scope| scope.holds_its_sender())
            }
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
/// attached its connection to it, and no [`Upgrade`] has taken that connection,
/// which [`take_connection`] marks [`Taken`].
fn carried_connection(request: &HttpRequest) -> Option<&IoRef> {
    request
        .io()
        .filter(|_| request.head().upgrade() && !request.extensions().contains::<Taken>())
}

/// Marks a request whose connection an [`Upgrade`] has taken from ntex.
#[derive(Clone, Copy)]
struct Taken;

/// Takes the connection of `request` from ntex when [`carried_connection`]
/// has it, and marks `request` [`Taken`].
fn take_connection(request: &HttpRequest) -> Option<(IoBoxed, http::h1::Codec)> {
    carried_connection(request)?;
    let taken = request.head().take_io()?;
    request.extensions_mut().insert(Taken);
    Some(taken)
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

/// Marks a request whose upgrade an [`Upgrading`] finishes once the service
/// that it wraps has returned its response. The mark is in the extensions of
/// the request while the [`Settlement`] of that [`Upgrading`] lives.
#[derive(Clone, Copy)]
struct Deferred;

/// The claim of an [`Upgrading`] on the upgrade of its request: it marks the
/// request [`Deferred`] when it is made and removes the mark when it is
/// dropped.
struct Settlement(HttpRequest);

impl Settlement {
    fn claim(request: HttpRequest) -> Self {
        request.extensions_mut().insert(Deferred);
        Self(request)
    }
}

impl Drop for Settlement {
    fn drop(&mut self) {
        self.0.extensions_mut().remove::<Deferred>();
    }
}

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

    /// Takes the connection of `request` with [`take_connection`], writes on it
    /// the `101` that [`switching_protocols`] builds with the fields that
    /// `application` returns, and spawns the task of the connection.
    /// `application` is called once the connection is taken. Returns
    /// [`Requirement::ConnectionHandedOver`] when [`take_connection`] takes
    /// nothing. When the `101` cannot be encoded, the connection is dropped
    /// with one diagnostic instead of served, and `Ok` is returned, since the
    /// request no longer has a connection to answer on.
    fn commit(
        self,
        request: &HttpRequest,
        application: impl FnOnce() -> header::HeaderMap,
    ) -> Result<(), Requirement> {
        let (io, http_codec) = take_connection(request).ok_or(Requirement::ConnectionHandedOver)?;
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
/// A request that does not carry its connection, or that is marked
/// [`Deferred`] by an [`Upgrading`] whose service runs this one, runs through
/// the inner service as it is, so the [`Upgrade`] that its response may carry
/// goes on to the services around it. Otherwise the request is marked
/// [`Deferred`] while it runs, and its connection is watched: when ntex
/// reports the connection disconnected before the inner service returns, the
/// future of the inner service is dropped, with the [`Upgrade`] that its
/// response may already carry. Otherwise the response of the inner service
/// goes to [`settle`].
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
        if request.extensions().contains::<Deferred>() {
            return self.0.run(req);
        }
        // ntex ends a connection after it answers a request that it flagged
        // as an upgrade, also after the handler dropped the payload of the
        // request, so no later request of the connection subscribes again.
        let Some(gone) = carried_connection(&request).map(IoRef::on_disconnect) else {
            return self.0.run(req);
        };
        let settlement = Settlement::claim(request);
        let run = self.0.run(req);
        Box::pin(SendWrapper::new(async move {
            match futures::future::select(run, gone).await {
                futures::future::Either::Left((response, _)) => settle(response, &settlement.0),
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

/// What the outermost service of a server function for `request` returns when
/// its inner service returned `response`, by the rule that the rustdoc of
/// `NtexRequest::try_into_websocket` gives: the [`Upgrade`] that `response`
/// carries is committed and `response` is returned, or the upgrade is dropped
/// and `response` is returned without it. A response that carries no upgrade is
/// returned as it is. When the commit misses a requirement, the refusal of that
/// requirement is returned instead.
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

/// Fields of the connection that the `101` of a handshake leaves out when
/// the application sets them.
static CONNECTION_FIELDS: std::sync::LazyLock<[header::HeaderName; 6]> =
    std::sync::LazyLock::new(|| {
        [
            header::CONNECTION,
            header::HeaderName::from_static("keep-alive"),
            header::HeaderName::from_static("proxy-connection"),
            header::TE,
            header::TRAILER,
            header::UPGRADE,
        ]
    });

/// The start of the names of the fields of the WebSocket protocol, which
/// the `101` of a handshake leaves out when the application sets them.
const HANDSHAKE_FIELD_PREFIX: &str = "sec-websocket-";

/// The fields that the `101` of a handshake leaves out when the application
/// sets them, besides those whose names begin with
/// [`HANDSHAKE_FIELD_PREFIX`].
fn handshake_fields() -> impl Iterator<Item = &'static header::HeaderName> {
    REPRESENTATION_HEADERS
        .iter()
        .chain(FAILED_REPRESENTATION_HEADERS.iter())
        .chain(CONNECTION_FIELDS.iter())
}

/// Whether the `101` of a handshake leaves out the field `name` that the
/// application set: whether `name` is one of [`handshake_fields`] or begins
/// with [`HANDSHAKE_FIELD_PREFIX`]. The rustdoc of
/// `NtexRequest::try_into_websocket` lists these fields.
fn belongs_to_the_handshake(name: &header::HeaderName) -> bool {
    handshake_fields().any(|field| field == name)
        || name.as_str().starts_with(HANDSHAKE_FIELD_PREFIX)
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
        let end = pump(&io, limit, terminal_error, input, output).await;
        drop(cancel);
        let reason = match end {
            End::Gone => None,
            End::PeerClosed(reason) => Some(reason),
            End::Violation(error) => Some(Some(error.reason(limit))),
            End::OutputFinished => Some(None),
        };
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

/// What reading one item from a connection produced.
enum Recv<T, E> {
    /// The item.
    Item(T),
    /// The error of the decoder.
    Invalid(E),
    /// The peer is gone, or a flush failed, and the read buffer holds no
    /// complete item.
    Gone,
    /// Nothing was read, but the next call may read at once.
    Again,
}

/// Reads one item of `codec` from `io`. Each outcome of `poll_recv` has its
/// own arm; `Pending` is returned only after a call that registered the
/// waker of `cx`.
fn poll_frame<U: Decoder>(
    io: &IoBoxed,
    codec: &U,
    cx: &mut Context<'_>,
) -> Poll<Recv<U::Item, U::Error>> {
    match io.poll_recv(codec, cx) {
        Poll::Ready(Ok(item)) => Poll::Ready(Recv::Item(item)),
        Poll::Ready(Err(RecvError::Decoder(error))) => Poll::Ready(Recv::Invalid(error)),
        Poll::Ready(Err(RecvError::PeerGone(_))) => Poll::Ready(Recv::Gone),
        // The connection arms no timer on its transport, so the timeout is
        // not its own; this read cleared the flag.
        Poll::Ready(Err(RecvError::KeepAlive)) => Poll::Ready(Recv::Again),
        // `poll_recv` registers no waker when it reports backpressure;
        // waiting for the flush does.
        Poll::Ready(Err(RecvError::WriteBackpressure)) => match io.poll_flush(cx, false) {
            Poll::Ready(Ok(())) => Poll::Ready(Recv::Again),
            Poll::Ready(Err(_)) => Poll::Ready(Recv::Gone),
            Poll::Pending => Poll::Pending,
        },
        Poll::Pending => Poll::Pending,
    }
}

/// What the transport of a connection does with writes, as `poll_flush`
/// tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    /// `poll_flush` is ready: the transport takes writes.
    Open,
    /// `poll_flush` is pending: the transport presses back on writes.
    Full,
    /// `poll_flush` returned an error.
    Dead,
}

impl Write {
    fn of(flushed: Poll<std::io::Result<()>>) -> Self {
        match flushed {
            Poll::Ready(Ok(())) => Self::Open,
            Poll::Pending => Self::Full,
            Poll::Ready(Err(_)) => Self::Dead,
        }
    }
}

/// What the reading step of one pass of an exchange did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// The input of the function had no room, so no frame was read.
    Blocked,
    /// No frame was read from the transport.
    Idle,
    /// A frame was read.
    Advanced,
}

/// Whether a pass ends the exchange because its transport is dead: flushing
/// it failed, and the pass read nothing from it.
fn exhausted(write: Write, read: Read) -> bool {
    write == Write::Dead && read != Read::Advanced
}

/// Why the exchange of a connection ended.
#[derive(Debug)]
enum End {
    /// The peer is gone or its transport failed.
    Gone,
    /// The peer sent Close, with this reason.
    PeerClosed(Option<CloseReason>),
    /// A frame of the peer broke the protocol.
    Violation(FrameError),
    /// The output of the function ended.
    OutputFinished,
}

/// Exchanges messages between the peer over `io` and the function, through
/// `input` and `output`, until a pass ends the exchange, and returns why it
/// ended.
async fn pump(
    io: &IoBoxed,
    limit: usize,
    terminal_error: fn(String) -> Bytes,
    mut input: mpsc::Sender<Result<Bytes, Bytes>>,
    mut output: mpsc::Receiver<Bytes>,
) -> End {
    let codec = CheckedCodec::new(limit);
    let mut assembly = Assembly::default();
    let mut disconnected = io.on_disconnect();
    let mut input_open = true;
    poll_fn(|cx| {
        // One task owns all IO polling: Io uses one dispatch waker for read/flush.
        for _ in 0..32 {
            // Polled only for its wake: the flush and the read of the pass
            // tell whether the peer is gone.
            let _ = Pin::new(&mut disconnected).poll(cx);
            let mut progress = false;
            if Write::of(io.poll_flush(cx, false)) == Write::Open {
                match Pin::new(&mut output).poll_next(cx) {
                    Poll::Ready(Some(bytes)) => {
                        if io
                            .encode(
                                Message::Binary(NBytes::copy_from_slice(&bytes)),
                                &codec.codec,
                            )
                            .is_err()
                        {
                            return Poll::Ready(End::Gone);
                        }
                        progress = true;
                    }
                    Poll::Ready(None) => return Poll::Ready(End::OutputFinished),
                    Poll::Pending => {}
                }
            }
            // A Pong also writes bytes, so no frame is read while the
            // transport presses back on writes.
            let write = Write::of(io.poll_flush(cx, false));
            let read = if write == Write::Full {
                Read::Idle
            } else {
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
                    Poll::Ready(Ok(())) => match poll_frame(io, &codec, cx) {
                        Poll::Ready(Recv::Item(frame)) => {
                            progress = true;
                            match frame {
                                Frame::Close(reason) => {
                                    return Poll::Ready(End::PeerClosed(reason));
                                }
                                Frame::Ping(bytes) => {
                                    if write == Write::Open {
                                        let _ = io.encode(Message::Pong(bytes), &codec.codec);
                                    }
                                }
                                Frame::Pong(_) => {}
                                frame => match assembly.accept(frame, limit) {
                                    Ok(Some(bytes)) => {
                                        if input_open
                                            && Pin::new(&mut input).start_send(Ok(bytes)).is_err()
                                        {
                                            input_open = false;
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(error) => {
                                        return Poll::Ready(violation(
                                            &mut input,
                                            error,
                                            limit,
                                            terminal_error,
                                        ));
                                    }
                                },
                            }
                            Read::Advanced
                        }
                        Poll::Ready(Recv::Invalid(error)) => {
                            return Poll::Ready(violation(
                                &mut input,
                                error,
                                limit,
                                terminal_error,
                            ));
                        }
                        Poll::Ready(Recv::Gone) => return Poll::Ready(End::Gone),
                        Poll::Ready(Recv::Again) => {
                            progress = true;
                            Read::Idle
                        }
                        Poll::Pending => Read::Idle,
                    },
                    Poll::Ready(Err(_)) => unreachable!("sender failure handled above"),
                    Poll::Pending => {
                        io.pause();
                        Read::Blocked
                    }
                }
            };
            if exhausted(write, read) {
                return Poll::Ready(End::Gone);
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

/// Ends an exchange with `error`: offers `input` the terminal error that
/// describes it, without waiting for room.
fn violation(
    input: &mut mpsc::Sender<Result<Bytes, Bytes>>,
    error: FrameError,
    limit: usize,
    terminal_error: fn(String) -> Bytes,
) -> End {
    let reason = error.reason(limit);
    // Teardown must never wait for an application that stopped reading input.
    let _ = input.try_send(Err(terminal_error(reason.description.unwrap_or_default())));
    End::Violation(error)
}

#[cfg(test)]
#[path = "websocket_flow_specs.rs"]
mod flow_specs;

#[cfg(test)]
#[path = "websocket_specs.rs"]
mod specs;
