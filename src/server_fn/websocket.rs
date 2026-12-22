//! Connection ownership and RFC 6455 checks missing from ntex's WS convenience API.

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use futures::{
    FutureExt, Stream,
    channel::{mpsc, oneshot},
    future::{BoxFuture, Shared, poll_fn},
};
use ntex::{
    codec::{Decoder, Encoder},
    http::{self, Payload, StatusCode, header},
    io::{IoBoxed, IoRef, RecvError, Waiter},
    util::{BytePages, Bytes as NBytes, BytesMut as NBytesMut},
    web::{HttpRequest, HttpResponse},
    ws::{self, CloseCode, CloseReason, Frame, Item, Message, error::ProtocolError},
};
use or_poisoned::OrPoisoned;
use server_fn::{
    error::{FromServerFnError, ServerFnErrorErr},
    middleware::{BoxedService, Service},
};
use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::{Context, Poll},
};

use crate::{
    LeptosServerFnConfig,
    config::{server_fn_config, ws_channel_capacity},
    diag::{self, Level},
    entry::{Refusal, switching_fields},
    owner::Stopped,
    response::ResponseOptions,
    server_fn::{
        NtexRequest, NtexServerResponse,
        request::{carries_connection, retained},
    },
};

/// Shared only within one dispatch. Its cancellation channel is built when a
/// task first waits for the cancellation or an upgrade first takes the
/// sender. An upgrade takes the sender into its [`Connection`], and
/// [`Requirement::ConnectionHandedOver`] does not hold in the dispatch after
/// that.
#[derive(Clone)]
pub(crate) struct ConnectionScope(Arc<Scope>);

/// What a [`ConnectionScope`] and its [`ScopeStop`] share, in one allocation.
#[derive(Default)]
struct Scope {
    stop: Mutex<Option<Stopped>>,
    wire: OnceLock<Wire>,
}

/// The cancellation channel of a [`ConnectionScope`].
struct Wire {
    sender: Mutex<Option<oneshot::Sender<()>>>,
    cancelled: Shared<BoxFuture<'static, ()>>,
}

impl Wire {
    fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            sender: Mutex::new(Some(sender)),
            cancelled: async {
                let _ = receiver.await;
            }
            .boxed()
            .shared(),
        }
    }
}

impl ConnectionScope {
    pub(crate) fn new() -> Self {
        Self(Arc::default())
    }

    /// The cancellation channel, built at the first call.
    fn wire(&self) -> &Wire {
        self.0.wire.get_or_init(Wire::new)
    }

    fn take_sender(&self) -> Option<oneshot::Sender<()>> {
        self.wire().sender.lock().or_poisoned().take()
    }

    /// Ends once the sender of the scope is dropped; until then it holds the
    /// scope, and with it a sender that no upgrade took.
    pub(crate) fn cancelled(self) -> impl Future<Output = ()> + Send + Unpin + 'static {
        let wait = self.wire().cancelled.clone();
        wait.map(move |()| drop(self))
    }

    /// The [`ScopeStop`] of the dispatch.
    pub(crate) fn stop(&self) -> ScopeStop {
        ScopeStop(Arc::clone(&self.0))
    }

    /// Whether no upgrade has taken the sender of the scope yet.
    fn holds_its_sender(&self) -> bool {
        self.0
            .wire
            .get()
            .is_none_or(|wire| wire.sender.lock().or_poisoned().is_some())
    }

    /// Whether the scope has built its cancellation channel.
    #[cfg(test)]
    pub(crate) fn has_a_channel(&self) -> bool {
        self.0.wire.get().is_some()
    }
}

/// The stops of the reactive scope of a dispatch: the dispatch marks it
/// with each cause that the [`Life`](crate::owner::Life) of that scope
/// reports, as [`Life::report_stops`](crate::owner::Life::report_stops)
/// says. The [`ConnectionScope`] of the dispatch and the [`Connection`]
/// that the dispatch prepared share it, and [`pump`] reads it when it finds
/// the output of the function ended.
#[derive(Clone, Default)]
pub(crate) struct ScopeStop(Arc<Scope>);

impl ScopeStop {
    /// Marks the stop with `cause`, unless it is marked with
    /// [`Stopped::Panicked`] already.
    pub(crate) fn mark(&self, cause: Stopped) {
        let mut kept = self.0.stop.lock().or_poisoned();
        if *kept != Some(Stopped::Panicked) {
            *kept = Some(cause);
        }
    }

    /// [`Stopped::Panicked`] when a mark was a panic, the cause of the marks
    /// otherwise, and `None` while the stop is not marked.
    fn cause(&self) -> Option<Stopped> {
        *self.0.stop.lock().or_poisoned()
    }
}

/// The protocol version that a handshake must name in its
/// `Sec-WebSocket-Version` field, the version that RFC 6455 defines. The
/// refusal of [`Requirement::VersionSupported`] names it.
pub(crate) const SUPPORTED_VERSION: &str = "13";

/// What a WebSocket handshake must satisfy. [`Requirement::first_unmet`] checks
/// the requirements in the order of [`Requirement::ALL`] with
/// [`Requirement::holds`], and the response of [`Refusal::Handshake`]
/// refuses a handshake that misses one, with the reason phrase of
/// [`Requirement::reason`].
///
/// A refused upgrade leaves the requirement in the extensions of its
/// request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Requirement {
    /// The method is `GET`.
    Get,
    /// The request is HTTP/1.1.
    Http11,
    /// An `Upgrade` line whose bytes are all ASCII lists the token
    /// `websocket`, in any case.
    UpgradeWebsocket,
    /// A `Connection` line whose bytes are all ASCII lists the token
    /// `upgrade`, in any case.
    ConnectionUpgrade,
    /// The request has a `Sec-WebSocket-Version` field.
    VersionPresent,
    /// The request has one `Sec-WebSocket-Version` field, and its value is
    /// [`SUPPORTED_VERSION`].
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
                    (Some(version), None) => version.as_bytes() == SUPPORTED_VERSION.as_bytes(),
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
}

/// The connection of `request` when [`carries_connection`] holds for
/// `request` and ntex attached its connection to it. ntex gives no
/// connection of a request after `take_io` returned it.
fn carried_connection(request: &HttpRequest) -> Option<&IoRef> {
    request.io().filter(|_| carries_connection(request))
}

/// Marks a request whose connection an [`Upgrade`] has taken from ntex.
#[derive(Clone, Copy)]
struct Taken;

/// Marks a request whose client was [`Gone`] before the inner service of
/// its [`Upgrading`] returned, and which that [`Upgrading`] closed.
#[derive(Clone, Copy)]
struct Departed;

/// Whether the connection of `request` is no longer answered through a
/// response to it: an [`Upgrade`] took it ([`Taken`]), or its client was
/// [`Gone`] while an [`Upgrading`] ran ([`Departed`]).
pub(crate) fn detached(request: &HttpRequest) -> bool {
    let extensions = request.extensions();
    extensions.contains::<Taken>() || extensions.contains::<Departed>()
}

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
        crate::field::text(value).is_some_and(|value| {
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
        let value = crate::field::text(value)?;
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

type UpgradedConnection = (Input, mpsc::Sender<Bytes>, NtexServerResponse);

/// The default of [`Connection::closing_wait`].
const CLOSE_DRAIN_TIMEOUT: ntex::time::Millis = ntex::time::Millis(1_000);

/// Consumes and discards every incoming byte, so that a closing connection
/// drains what the peer still sends without decoding it.
struct Drain;

impl Decoder for Drain {
    type Item = ();
    type Error = std::convert::Infallible;

    fn decode(&self, src: &mut NBytesMut) -> Result<Option<()>, Self::Error> {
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

/// Whether `request` is marked [`Deferred`].
#[cfg(test)]
pub(crate) fn deferred(request: &HttpRequest) -> bool {
    request.extensions().contains::<Deferred>()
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
        let stop = leptos::context::use_context::<ConnectionScope>()
            .map(|scope| scope.stop())
            .unwrap_or_default();
        let (connection, channels) = Connection::new::<I>(&config, cancel, stop);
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
/// returns. A requirement that the preparation or that commit misses goes
/// into the extensions of `request`, and the error of `E` with its
/// [`Requirement::reason`] is returned.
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
        Ok(((input, output), response)) => Ok((input, output, NtexServerResponse::of(response))),
        Err(requirement) => {
            request.extensions_mut().insert(requirement);
            Err(E::from_server_fn_error(ServerFnErrorErr::Request(
                requirement.reason().to_owned(),
            )))
        }
    }
}

/// The outermost service of a server function, which
/// [`dispatched`](super::registry::dispatched) puts around the function and
/// its middleware.
///
/// A request that does not carry its connection, or that is marked
/// [`Deferred`] by an [`Upgrading`] whose service runs this one, runs through
/// the inner service as it is, so the [`Upgrade`] that its response may carry
/// goes on to the services around it. Otherwise the request is marked
/// [`Deferred`] while it runs, and its connection is watched until a poll
/// cannot read the watch: when the client is [`Gone`] before the inner
/// service returns and the watch is still read, the future of the inner
/// service is dropped, with the [`Upgrade`] that its response may already
/// carry, and the connection is closed. Otherwise the response of the inner
/// service goes to [`settle`]. A read of the request that fails, before the
/// inner service runs or once its future has returned or been dropped, gives
/// the unavailable response of the error of that read in place of these.
pub(crate) struct Upgrading(BoxedService<NtexRequest, NtexServerResponse>);

/// What an [`Upgrading`] watches of the connection of its request.
struct Watch {
    io: IoRef,
    /// Ready once ntex released the transport.
    disconnect: Waiter<'static>,
    gone: Gone,
}

/// When an [`Upgrading`] takes the client of its request for gone.
#[derive(Clone, Copy)]
enum Gone {
    /// Once the transport [`stopped`], for a request that satisfies every
    /// [`Requirement`] of a handshake.
    AtTheStop,
    /// Once ntex released the transport, for any other request.
    AtTheRelease,
}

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
        let request = match req.head() {
            Ok(request) => request,
            Err(error) => return super::response::unreadable(error),
        };
        if request.extensions().contains::<Deferred>() {
            return self.0.run(req);
        }
        let Some(io) = carried_connection(&request).cloned() else {
            return self.0.run(req);
        };
        let gone = if Requirement::first_unmet(&request).is_none() {
            // The payload of a handshake is the connection itself, which only
            // the exchange after the `101` reads.
            if let Err(error) = req.drop_the_payload() {
                return super::response::unreadable(error);
            }
            Gone::AtTheStop
        } else {
            Gone::AtTheRelease
        };
        // ntex ends a connection after it answers a request that it flagged
        // as an upgrade, also after the handler dropped the payload of the
        // request, so no later request of the connection subscribes again.
        #[allow(
            clippy::disallowed_methods,
            reason = "the disconnect wakes the watch, and ends it for a request that is no handshake"
        )]
        let disconnect = io.on_disconnect();
        let watch = Watch {
            io,
            disconnect,
            gone,
        };
        // The watch of the connection and the claim live in the request
        // scope beside the request.
        let claim = match req.beside(move |_| (watch, Settlement::claim(request))) {
            Ok(claim) => claim,
            Err(error) => return super::response::unreadable(error),
        };
        let run = self.0.run(req);
        Box::pin(async move {
            // The disconnect wakes this future once ntex released the
            // transport. The end of the stream of the client wakes only the
            // task in which ntex dispatches the connection, and only once the
            // HTTP/1 dispatcher of ntex 4.13 watched the connection in a poll.
            // It does not in the poll in which it finds the payload of the
            // request dropped, which for a handshake is the poll in which this
            // service ran, and it does in each later poll. So the watch of a
            // handshake asks that task for one more poll in its first poll.
            let mut asked = false;
            let gone = poll_fn(|cx| {
                claim.poll_mut(|(watch, _)| {
                    let released = watch.disconnect.poll_ready(cx).is_ready();
                    let left = match watch.gone {
                        // A released transport is no longer active either.
                        Gone::AtTheStop => stopped(&watch.io),
                        Gone::AtTheRelease => released,
                    };
                    if left {
                        return Poll::Ready(());
                    }
                    if matches!(watch.gone, Gone::AtTheStop) && !asked {
                        asked = true;
                        cx.waker().wake_by_ref();
                    }
                    Poll::Pending
                })
            });
            let response = match futures::future::select(run, gone).await {
                futures::future::Either::Left((response, _)) => response,
                // A watch that cannot be read stops watching, and the
                // function goes on.
                futures::future::Either::Right((Err(_), run)) => run.await,
                futures::future::Either::Right((Ok(()), run)) => {
                    // The function, its middleware and the response they may
                    // hold, with its upgrade, are dropped here, in the
                    // context of the request.
                    drop(run);
                    return claim
                        .with(|(watch, settlement)| {
                            // ntex would otherwise answer a connection whose
                            // client only ended its stream.
                            watch.io.close();
                            settlement.0.extensions_mut().insert(Departed);
                            NtexServerResponse::of(HttpResponse::new(StatusCode::OK))
                        })
                        .unwrap_or_else(NtexServerResponse::unavailable);
                }
            };
            let answered = claim.with(|(_, settlement)| settle(response, &settlement.0));
            answered.unwrap_or_else(NtexServerResponse::unavailable)
        })
    }
}

/// What the outermost service of a server function for `request` returns when
/// its inner service returned `response`, by the rule that the rustdoc of
/// `NtexRequest::try_into_websocket` gives: the [`Upgrade`] that `response`
/// carries is committed and `response` is returned, or the upgrade is dropped
/// and `response` is returned without it. A response that carries no upgrade is
/// returned as it is. When the commit misses a requirement, the response of
/// the [`Refusal::Handshake`] of that requirement is returned instead.
fn settle(mut response: NtexServerResponse, request: &HttpRequest) -> NtexServerResponse {
    // An unavailable response is returned as it is.
    let committed = response.with_mut(|native| {
        let upgrade = native.extensions_mut().remove::<Upgrade>()?;
        let options = leptos::context::use_context::<ResponseOptions>();
        let answered = native.status() != StatusCode::OK
            || options
                .as_ref()
                .and_then(ResponseOptions::snapshot)
                .is_some_and(|parts| parts.status.is_some());
        if answered {
            return None;
        }
        Some(upgrade.commit(request, || application_fields(native, options.as_ref())))
    });
    match committed.flatten() {
        None | Some(Ok(())) => response,
        Some(Err(requirement)) => {
            request.extensions_mut().insert(requirement);
            NtexServerResponse::of(Refusal::Handshake(requirement).response(request))
        }
    }
}

/// The header fields for the `101` of a handshake: the [`switching_fields`]
/// of the fields of `response` and of the parts of `options`, which it
/// commits.
fn application_fields(
    response: &HttpResponse,
    options: Option<&ResponseOptions>,
) -> header::HeaderMap {
    let parts = options.map(ResponseOptions::commit);
    switching_fields(response.headers(), parts)
}

/// The `101` that answers the handshake of `request`, with `protocol` as
/// its `Sec-WebSocket-Protocol` and the fields of `application`.
fn switching_protocols(
    request: &HttpRequest,
    protocol: Option<header::HeaderValue>,
    application: header::HeaderMap,
) -> HttpResponse {
    let mut response = ws::handshake_response(request.head()).build();
    for (name, value) in application.iter() {
        response.headers_mut().append(name.clone(), value.clone());
    }
    if let Some(protocol) = protocol {
        response
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, protocol);
    }
    response
}

/// What the task of one upgraded connection needs besides the transport.
struct Connection {
    /// `payload_limit` of the configuration: the largest message that the
    /// exchange of the connection takes from the peer.
    limit: usize,
    input: mpsc::Sender<Result<Bytes, Bytes>>,
    output: mpsc::Receiver<Bytes>,
    /// Serializes, in the error type of the function, the error that the
    /// connection sends to the input after an exchange that ends at a
    /// refused frame.
    terminal_error: fn(String) -> Bytes,
    /// The sender of the [`ConnectionScope`] of the dispatch that prepared
    /// the connection, when it has one. It is dropped with the [`Upgrade`]
    /// that holds the connection or, once [`serve`] has the connection, when
    /// [`hand_over`] returns; the rustdoc of `NtexServerFnBackend` states
    /// what that cancels.
    cancel: Option<oneshot::Sender<()>>,
    /// The [`ScopeStop`] of the dispatch that prepared the connection, or
    /// one that nothing marks when the dispatch has no [`ConnectionScope`].
    stop: ScopeStop,
    /// The receiver of the `done` of the [`Input`] of the function.
    done: oneshot::Receiver<()>,
    /// The longest that the task waits, between its Close frame and
    /// closing the transport, for what [`End::farewell`] tells, and the
    /// longest that [`hand_over`] waits once the exchange ended.
    closing_wait: ntex::time::Millis,
}

/// The ends of the channels of a connection that the function holds: its
/// input and its output.
type Channels = (Input, mpsc::Sender<Bytes>);

/// The end of the input channel of a connection that the function holds.
/// Its `done` is dropped once the channel gave its end, or with the
/// `Input` itself; that tells [`hand_over`] that the function is done with
/// its input.
pub(crate) struct Input {
    queue: mpsc::Receiver<Result<Bytes, Bytes>>,
    done: Option<oneshot::Sender<()>>,
}

impl Stream for Input {
    type Item = Result<Bytes, Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let input = self.get_mut();
        let polled = Pin::new(&mut input.queue).poll_next(cx);
        if let Poll::Ready(None) = polled {
            input.done = None;
        }
        polled
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.queue.size_hint()
    }
}

impl Connection {
    /// The connection that `config` describes for a function whose error
    /// type is `I`, with `cancel` and `stop`, and the ends of its channels
    /// that the function holds.
    fn new<I>(
        config: &LeptosServerFnConfig,
        cancel: Option<oneshot::Sender<()>>,
        stop: ScopeStop,
    ) -> (Self, Channels)
    where
        I: FromServerFnError,
    {
        let capacity = ws_channel_capacity(config.ws_channel_buffer);
        let (input, queue) = mpsc::channel(capacity);
        let (output_tx, output) = mpsc::channel(capacity);
        let (done_tx, done) = oneshot::channel();
        let connection = Self {
            limit: config.payload_limit,
            input,
            output,
            terminal_error: terminal_error::<I>,
            cancel,
            stop,
            done,
            closing_wait: CLOSE_DRAIN_TIMEOUT,
        };
        let input = Input {
            queue,
            done: Some(done_tx),
        };
        (connection, (input, output_tx))
    }
}

/// The error with `message` in `I`, the error type of a function, serialized
/// as the connection sends it to the input of the function after an exchange
/// that ends at a refused frame.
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
        stop,
        done,
        closing_wait,
    } = connection;
    ntex::rt::spawn(async move {
        let codec = connection_codec(limit);
        let (end, remainder) = pump(&io, &codec, input, output, &stop).await;
        let farewell = end.farewell(limit);
        // The transport is dropped once the connection is closed, while the
        // function may still read its input.
        let closing = async move {
            close(&io, &codec, farewell, closing_wait).await;
            drop(io);
        };
        let handing_over = async {
            hand_over(remainder, &end, limit, terminal_error, done, closing_wait).await;
            // Also dropped with the task when the task is dropped before this.
            drop(cancel);
        };
        futures::future::join(closing, handing_over).await;
    });
}

/// The codec of a connection with `limit` as `payload_limit`. It makes
/// every check of the frames of the client: it limits a message to `limit`
/// bytes and a data frame to the larger of `limit` and 125 bytes, refuses a
/// control frame longer than 125 bytes as an invalid control frame under
/// any limit, and checks the UTF-8 of a text message.
fn connection_codec(limit: usize) -> ConnectionCodec {
    let codec = ws::Codec::new()
        .max_size(limit.max(125))
        .max_message_size(limit)
        .validate_utf8(true);
    ConnectionCodec(codec)
}

/// The codec of the frames of a connection: `ws::Codec`, whose refusals
/// fall each in one row of [`close_reason`].
struct ConnectionCodec(ws::Codec);

impl Encoder for ConnectionCodec {
    type Item = Message;
    type Error = ProtocolError;

    /// A Close reason that `ws::Codec` refuses to write for a server, as it
    /// refuses the code 1010, is written as the code 1000 without a
    /// description.
    fn encode(&self, item: Message, dst: &mut BytePages) -> Result<(), ProtocolError> {
        match item {
            Message::Close(reason) => self.0.encode(Message::Close(reason), dst).or_else(|_| {
                let normal = CloseReason {
                    code: CloseCode::Normal,
                    description: None,
                };
                self.0.encode(Message::Close(Some(normal)), dst)
            }),
            item => self.0.encode(item, dst),
        }
    }
}

impl Decoder for ConnectionCodec {
    type Item = Frame;
    type Error = ProtocolError;

    /// ntex compares a length written in 64 bits with the limit of a frame
    /// before it compares the length of a control frame with 125 bytes, and
    /// a control frame longer than 125 bytes breaks the protocol under any
    /// limit; so a refusal for size of a control frame is the refusal of an
    /// invalid control frame.
    fn decode(&self, src: &mut NBytesMut) -> Result<Option<Frame>, ProtocolError> {
        let control = src.first().is_some_and(|first| first & 0x08 != 0);
        match self.0.decode(src) {
            Err(ProtocolError::Overflow) if control => {
                // The head of a refused frame is still in `src`.
                let length = src
                    .get(2..10)
                    .and_then(|length| <[u8; 8]>::try_from(length).ok())
                    .and_then(|length| usize::try_from(u64::from_be_bytes(length)).ok())
                    .unwrap_or(usize::MAX);
                Err(ProtocolError::InvalidLength(length))
            }
            decoded => decoded,
        }
    }
}

/// The Close reason of the refusal of a frame of the client for `error`,
/// on a connection with `limit` as `payload_limit`; the terminal error of
/// the input of the function carries its description.
fn close_reason(error: ProtocolError, limit: usize) -> CloseReason {
    let (code, description) = match error {
        ProtocolError::Overflow => (
            CloseCode::Size,
            format!("message exceeds limit of {limit} bytes"),
        ),
        ProtocolError::InvalidUtf8 => (
            CloseCode::Invalid,
            "text frame payload is not valid UTF-8".to_owned(),
        ),
        ProtocolError::ReservedBits(_) => (
            CloseCode::Protocol,
            "reserved frame bits without an extension".to_owned(),
        ),
        ProtocolError::UnmaskedFrame => (CloseCode::Protocol, "frame without a mask".to_owned()),
        ProtocolError::InvalidOpcode(_) => (CloseCode::Protocol, "unknown frame opcode".to_owned()),
        ProtocolError::FragmentedControlFrame(_) | ProtocolError::InvalidLength(_) => {
            (CloseCode::Protocol, "invalid control frame".to_owned())
        }
        ProtocolError::InvalidLengthEncoding => (
            CloseCode::Protocol,
            "invalid extended frame length".to_owned(),
        ),
        ProtocolError::InvalidClosePayload => {
            (CloseCode::Protocol, "incomplete close code".to_owned())
        }
        ProtocolError::InvalidCloseCode(_) => {
            (CloseCode::Protocol, "invalid close code".to_owned())
        }
        ProtocolError::ContinuationNotStarted => {
            (CloseCode::Protocol, "fragment not started".to_owned())
        }
        ProtocolError::ContinuationStarted => (
            CloseCode::Protocol,
            "data frame interrupts a fragmented message".to_owned(),
        ),
        // A server codec without compression does not return these.
        ProtocolError::MaskedFrame
        | ProtocolError::Closed
        | ProtocolError::InvalidCompressedData => {
            (CloseCode::Protocol, "protocol error".to_owned())
        }
    };
    CloseReason {
        code,
        description: Some(description),
    }
}

/// The fragmented message of the client that a connection assembles.
#[derive(Default)]
struct Assembly(Option<BytesMut>);

impl Assembly {
    /// Adds `frame` to the message that is being assembled and returns the
    /// message that it completes, if any; a control frame leaves the
    /// assembly as it is. While a fragmented message is open, a complete
    /// text or binary frame and the first fragment of another message are
    /// refused with [`ProtocolError::ContinuationStarted`]; while none is, a
    /// continuation and a last fragment are refused with
    /// [`ProtocolError::ContinuationNotStarted`].
    fn accept(&mut self, frame: Frame) -> Result<Option<Bytes>, ProtocolError> {
        match frame {
            Frame::Text(ref b) | Frame::Binary(ref b) => {
                if self.0.is_some() {
                    return Err(ProtocolError::ContinuationStarted);
                }
                Ok(Some(retained(b)))
            }
            Frame::Continuation(Item::FirstText(ref b) | Item::FirstBinary(ref b)) => {
                if self.0.is_some() {
                    return Err(ProtocolError::ContinuationStarted);
                }
                self.0 = Some(BytesMut::from(b.as_ref()));
                Ok(None)
            }
            Frame::Continuation(Item::Continue(ref b) | Item::Last(ref b)) => {
                let Some(bytes) = self.0.as_mut() else {
                    return Err(ProtocolError::ContinuationNotStarted);
                };
                bytes.extend_from_slice(b);
                if matches!(frame, Frame::Continuation(Item::Last(_))) {
                    let bytes = self.0.take().expect("fragment checked");
                    Ok(Some(retained(&bytes)))
                } else {
                    Ok(None)
                }
            }
            Frame::Ping(_) | Frame::Pong(_) | Frame::Close(_) => Ok(None),
        }
    }
}

/// Whether the transport of `io` stopped, as the rustdoc of
/// `NtexRequest::try_into_websocket` defines it: the stream of the client
/// ended, or ntex no longer holds the connection active.
fn stopped(io: &IoRef) -> bool {
    io.is_read_eof() || !io.is_active()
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

/// Reads one item of `codec` from `io`: from the read buffer alone once the
/// transport [`stopped`], and otherwise with `poll_recv`, whose outcomes
/// each have their own arm; `Pending` is returned only after a call that
/// registered the waker of `cx`.
fn poll_frame<U: Decoder>(
    io: &IoBoxed,
    codec: &U,
    cx: &mut Context<'_>,
) -> Poll<Recv<U::Item, U::Error>> {
    // `poll_recv` reports write backpressure before the items that the
    // read buffer holds, and ntex IO keeps writes open after the end of the
    // stream of the client.
    if stopped(io) {
        return Poll::Ready(match io.decode(codec) {
            Ok(Some(item)) => Recv::Item(item),
            Ok(None) => Recv::Gone,
            Err(error) => Recv::Invalid(error),
        });
    }
    match io.poll_recv(codec, cx) {
        Poll::Ready(Ok(item)) => Poll::Ready(Recv::Item(item)),
        Poll::Ready(Err(RecvError::Decoder(error))) => Poll::Ready(Recv::Invalid(error)),
        Poll::Ready(Err(RecvError::PeerGone(_))) => Poll::Ready(Recv::Gone),
        // The connection arms no timer on its transport and stops the timer
        // of its transport before its task starts, so a timeout flagged later
        // is not its own; this read cleared the flag.
        Poll::Ready(Err(RecvError::Timeout)) => Poll::Ready(Recv::Again),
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

/// The state of the transport of a connection for a pass of its exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    /// `poll_flush` is ready: the transport takes writes.
    Open,
    /// `poll_flush` is pending: the transport presses back on writes.
    Full,
    /// The transport [`stopped`], or `poll_flush` returned an error.
    Dead,
}

impl Write {
    /// The state of the transport of `io`, flushed with `poll_flush` unless
    /// it [`stopped`].
    fn of(io: &IoBoxed, cx: &mut Context<'_>) -> Self {
        if stopped(io) {
            return Self::Dead;
        }
        match io.poll_flush(cx, false) {
            Poll::Ready(Ok(())) => Self::Open,
            Poll::Pending => Self::Full,
            Poll::Ready(Err(_)) => Self::Dead,
        }
    }
}

/// What the reading step of one pass of an exchange did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// A message was held for the input, so no frame was read.
    Blocked,
    /// No frame was read from the transport.
    Idle,
    /// A frame was read.
    Advanced,
}

/// Whether a pass ends the exchange because its transport is
/// [`Write::Dead`] and the pass read nothing from it.
fn exhausted(write: Write, read: Read) -> bool {
    write == Write::Dead && read != Read::Advanced
}

/// Where the exchange of a connection ended, as the rustdoc of
/// `NtexRequest::try_into_websocket` defines it.
#[derive(Debug)]
enum End {
    /// At the stop of the transport.
    Gone,
    /// At a Close frame of the peer, with this reason.
    PeerClosed(Option<CloseReason>),
    /// At a refused frame of the peer, for this failure.
    Violation(ProtocolError),
    /// At the end of the output of the function.
    OutputFinished,
    /// At the end of the output of the function after the [`ScopeStop`] of
    /// the connection was marked with this cause.
    Stopped(Stopped),
}

/// What a connection says to the peer once its exchange ended.
#[derive(Debug, PartialEq, Eq)]
enum Goodbye {
    /// Nothing; the task does not close the transport itself.
    Silent,
    /// A Close frame with this reason, as the encoder of [`ConnectionCodec`]
    /// writes it, after which the task closes the transport; the rustdoc of
    /// `NtexRequest::try_into_websocket` states when the peer does not
    /// receive the frame.
    Close(Option<CloseReason>),
}

/// What a connection waits for between its Close frame and closing its
/// transport, for at most [`Connection::closing_wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// Nothing.
    Nothing,
    /// A Close frame of the peer that the codec of the connection decodes,
    /// or the stop of the transport, which the rustdoc of
    /// `NtexRequest::try_into_websocket` defines; other frames are
    /// discarded, and after a frame that the codec refuses the wait
    /// becomes [`Wait::PeerEnd`].
    PeerClose,
    /// The stop of the transport, which the rustdoc of
    /// `NtexRequest::try_into_websocket` defines; the bytes of the peer are
    /// discarded without decoding.
    PeerEnd,
}

impl End {
    /// What the connection says to the peer after this end, and what it
    /// waits for before it closes the transport. The rustdoc of
    /// `NtexRequest::try_into_websocket` states the rule.
    fn farewell(&self, limit: usize) -> (Goodbye, Wait) {
        match self {
            Self::Gone => (Goodbye::Silent, Wait::Nothing),
            // The Close of the peer and its answer complete the closing
            // handshake (RFC 6455, section 7.1.1).
            Self::PeerClosed(reason) => (Goodbye::Close(reason.clone()), Wait::Nothing),
            // The bytes of the peer are no longer aligned on frames.
            Self::Violation(error) => (
                Goodbye::Close(Some(close_reason(*error, limit))),
                Wait::PeerEnd,
            ),
            Self::OutputFinished => (Goodbye::Close(None), Wait::PeerClose),
            Self::Stopped(cause) => {
                let code = match cause {
                    Stopped::Panicked => CloseCode::Error,
                    Stopped::ScopeClosed => CloseCode::Away,
                };
                (
                    Goodbye::Close(Some(CloseReason {
                        code,
                        description: None,
                    })),
                    Wait::PeerClose,
                )
            }
        }
    }
}

/// The sender of the input of a function, `None` once the function dropped
/// its receiver.
type InputSender = Option<mpsc::Sender<Result<Bytes, Bytes>>>;

/// Gives `message` to `input` when `input` has room for it, and returns it
/// when `input` has none. A message for an input whose receiver is dropped
/// is dropped, and `input` becomes `None`.
fn offer(input: &mut InputSender, message: Bytes, cx: &mut Context<'_>) -> Option<Bytes> {
    let sender = input.as_mut()?;
    match sender.poll_ready(cx) {
        Poll::Ready(Ok(())) => {
            if sender.start_send(Ok(message)).is_err() {
                *input = None;
            }
            None
        }
        Poll::Ready(Err(_)) => {
            *input = None;
            None
        }
        Poll::Pending => Some(message),
    }
}

/// What an exchange leaves of the channels of the function once it ended.
struct Remainder {
    /// The input, `None` once the function dropped its receiver.
    input: InputSender,
    /// The message that the exchange held for the input.
    held: Option<Bytes>,
    /// The output.
    output: mpsc::Receiver<Bytes>,
}

/// The number of passes of [`pump`], or of reads of [`poll_wait`], after
/// which a poll of the task of a connection wakes the task and yields.
const PASSES_PER_POLL: usize = 32;

/// Exchanges messages between the peer over `io`, whose frames `codec`
/// decodes, and the function, through `input` and `output`, until a pass
/// ends the exchange, and returns why it ended and what it leaves of the
/// channels of the function. The steps of a pass and their order are the
/// rule that the rustdoc of `NtexRequest::try_into_websocket` states; a
/// pass that finds `output` ended ends the exchange at [`End::Stopped`] of
/// the cause of `stop` when `stop` is marked then, and at
/// [`End::OutputFinished`] otherwise.
async fn pump(
    io: &IoBoxed,
    codec: &ConnectionCodec,
    input: mpsc::Sender<Result<Bytes, Bytes>>,
    mut output: mpsc::Receiver<Bytes>,
    stop: &ScopeStop,
) -> (End, Remainder) {
    let mut assembly = Assembly::default();
    let mut input = Some(input);
    let mut held: Option<Bytes> = None;
    let end = poll_fn(|cx| {
        // One task owns all IO polling: Io uses one dispatch waker for
        // read/flush, which ntex IO also wakes when it reads the end of the
        // stream of the client and at a failure of the transport.
        io.register_dispatch(cx);
        for _ in 0..PASSES_PER_POLL {
            let mut progress = false;
            if let Some(message) = held.take() {
                held = offer(&mut input, message, cx);
                progress = held.is_none();
            }
            // A Pong also writes bytes, so no frame is read while the
            // transport presses back on writes.
            let write = Write::of(io, cx);
            let read = if held.is_some() {
                Read::Blocked
            } else if write == Write::Full {
                Read::Idle
            } else {
                match poll_frame(io, codec, cx) {
                    Poll::Ready(Recv::Item(frame)) => {
                        progress = true;
                        match frame {
                            Frame::Close(reason) => {
                                return Poll::Ready(End::PeerClosed(reason));
                            }
                            Frame::Ping(bytes) => {
                                if write == Write::Open {
                                    let _ = io.encode(Message::Pong(bytes), codec);
                                }
                            }
                            Frame::Pong(_) => {}
                            frame => match assembly.accept(frame) {
                                Ok(Some(message)) => {
                                    if input.is_some() {
                                        held = Some(message);
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => return Poll::Ready(End::Violation(error)),
                            },
                        }
                        Read::Advanced
                    }
                    Poll::Ready(Recv::Invalid(error)) => return Poll::Ready(End::Violation(error)),
                    Poll::Ready(Recv::Gone) => return Poll::Ready(End::Gone),
                    Poll::Ready(Recv::Again) => {
                        progress = true;
                        Read::Idle
                    }
                    Poll::Pending => Read::Idle,
                }
            };
            if exhausted(write, read) {
                return Poll::Ready(End::Gone);
            }
            if write == Write::Open && Write::of(io, cx) == Write::Open {
                match Pin::new(&mut output).poll_next(cx) {
                    Poll::Ready(Some(bytes)) => {
                        if io
                            .encode(Message::Binary(NBytes::copy_from_slice(&bytes)), codec)
                            .is_err()
                        {
                            return Poll::Ready(End::Gone);
                        }
                        progress = true;
                    }
                    Poll::Ready(None) => {
                        return Poll::Ready(match stop.cause() {
                            Some(cause) => End::Stopped(cause),
                            None => End::OutputFinished,
                        });
                    }
                    Poll::Pending => {}
                }
            }
            if !progress {
                return Poll::Pending;
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
    (
        end,
        Remainder {
            input,
            held,
            output,
        },
    )
}

/// Gives the input of `remainder` the message that the exchange held and,
/// after an exchange that `end` says ended at a refused frame, the error
/// that `terminal_error` serializes for the description of the refusal,
/// each once the input has room for it, and then drops the sender of the
/// input; then waits for `done` to be dropped. Meanwhile it takes the
/// messages of the output of `remainder` and drops them. It returns once
/// `done` is dropped, or once `wait` has passed. A message for an input
/// whose receiver is dropped is dropped, with the messages after it.
async fn hand_over(
    remainder: Remainder,
    end: &End,
    limit: usize,
    terminal_error: fn(String) -> Bytes,
    done: oneshot::Receiver<()>,
    wait: ntex::time::Millis,
) {
    use futures::{SinkExt, StreamExt};
    let Remainder {
        input,
        held,
        mut output,
    } = remainder;
    let error = match end {
        End::Violation(error) => Some(Err(terminal_error(
            close_reason(*error, limit).description.unwrap_or_default(),
        ))),
        End::Gone | End::PeerClosed(_) | End::OutputFinished | End::Stopped(_) => None,
    };
    let handing = async move {
        if let Some(mut input) = input {
            for message in held.map(Ok).into_iter().chain(error) {
                if input.send(message).await.is_err() {
                    break;
                }
            }
        }
        let _ = done.await;
    };
    // An output that ends does not end the wait for the function.
    let discarding = async move {
        while output.next().await.is_some() {}
        std::future::pending::<()>().await
    };
    let _ = ntex::time::timeout(
        wait,
        futures::future::select(std::pin::pin!(handing), std::pin::pin!(discarding)),
    )
    .await;
}

/// Encodes `goodbye` for the peer over `io`, waits, for at most
/// `closing_wait`, for what `wait` names, reading the peer as [`Wait`]
/// says, and then closes the transport and awaits its disconnect, which
/// ntex IO reports once it released the transport. After
/// [`Goodbye::Silent`] it returns at once and leaves the transport as it
/// is. The result of the encoding is dropped: the encoder of `codec`
/// writes the first Close of any reason.
async fn close(
    io: &IoBoxed,
    codec: &ConnectionCodec,
    (goodbye, wait): (Goodbye, Wait),
    closing_wait: ntex::time::Millis,
) {
    let Goodbye::Close(reason) = goodbye else {
        return;
    };
    let _ = io.encode(Message::Close(reason), codec);
    let mut wait = wait;
    let _ = ntex::time::timeout(
        closing_wait,
        poll_fn(|cx| poll_wait(io, codec, &mut wait, cx)),
    )
    .await;
    io.close();
    #[allow(
        clippy::disallowed_methods,
        reason = "the connection waits for ntex to release its transport"
    )]
    io.on_disconnect().await;
}

/// What the closing wait read from the peer.
enum Heard {
    /// A Close frame.
    Close,
    /// A frame or bytes to discard, or nothing that ends the wait.
    Other,
    /// A frame that the codec of the connection refused.
    Garbled,
    /// The stop of the transport, which the rustdoc of
    /// `NtexRequest::try_into_websocket` defines.
    Gone,
}

/// Reads the peer over `io` until `wait` is over: ready when it read what
/// `wait` names, and at once for [`Wait::Nothing`]. A frame that `codec`
/// refuses while `wait` is [`Wait::PeerClose`] turns it into
/// [`Wait::PeerEnd`].
fn poll_wait(
    io: &IoBoxed,
    codec: &ConnectionCodec,
    wait: &mut Wait,
    cx: &mut Context<'_>,
) -> Poll<()> {
    for _ in 0..PASSES_PER_POLL {
        let read = match *wait {
            Wait::Nothing => return Poll::Ready(()),
            Wait::PeerClose => poll_discarded(io, codec, cx).map(|read| match read {
                Recv::Item(Frame::Close(_)) => Heard::Close,
                Recv::Item(_) | Recv::Again => Heard::Other,
                Recv::Invalid(_) => Heard::Garbled,
                Recv::Gone => Heard::Gone,
            }),
            Wait::PeerEnd => poll_discarded(io, &Drain, cx).map(|read| match read {
                Recv::Item(()) | Recv::Again => Heard::Other,
                Recv::Invalid(never) => match never {},
                Recv::Gone => Heard::Gone,
            }),
        };
        match read {
            Poll::Ready(Heard::Close | Heard::Gone) => return Poll::Ready(()),
            Poll::Ready(Heard::Other) => {}
            Poll::Ready(Heard::Garbled) => *wait = Wait::PeerEnd,
            Poll::Pending => return Poll::Pending,
        }
    }
    cx.waker().wake_by_ref();
    Poll::Pending
}

/// Reads one item of `codec` from `io` for the closing wait, which writes
/// nothing: with [`poll_frame`] unless the open transport presses back on
/// writes, and otherwise from the read buffer, asking ntex IO for more
/// input once it holds no item instead of waiting for the flush, and to be
/// called again once it is ready.
fn poll_discarded<U: Decoder>(
    io: &IoBoxed,
    codec: &U,
    cx: &mut Context<'_>,
) -> Poll<Recv<U::Item, U::Error>> {
    if stopped(io) || !io.is_wr_backpressure() {
        return poll_frame(io, codec, cx);
    }
    match io.decode(codec) {
        Ok(Some(item)) => Poll::Ready(Recv::Item(item)),
        Err(error) => Poll::Ready(Recv::Invalid(error)),
        // A read that ends the stream stops the transport, so the next call
        // reads with `poll_frame`.
        Ok(None) => io.poll_read_more(cx).map(|_| Recv::Again),
    }
}

#[cfg(test)]
#[path = "websocket_flow_specs.rs"]
mod flow_specs;

#[cfg(test)]
#[path = "websocket_specs.rs"]
mod specs;
