//! The [`NtexRequest`] newtype and its `server_fn::request::Req` impl —
//! covering body collection, streaming, and the WebSocket upgrade bridge.

use bytes::{Bytes as SfBytes, BytesMut as SfBytesMut};
use futures::{Sink, Stream};
use ntex::http::Payload;
use ntex::util::Bytes as NBytes;
use ntex::web::HttpRequest;
use server_fn::{
    error::{FromServerFnError, ServerFnErrorErr},
    request::Req,
};
use std::{
    borrow::Cow,
    future::poll_fn,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll, ready},
};

use crate::config::{PayloadTooLarge, payload_capacity, server_fn_config};
use crate::request::{Affine, RequestAccessError, ScopeId};
use crate::server_fn::response::NtexServerResponse;

/// The request of a server function: an ntex request and the reader of its
/// body.
///
/// They live in the request scope of the thread that creates this value, as
/// the rustdoc of [`RequestScope`](crate::RequestScope) says; this value
/// holds a handle to them, can move to another thread, and dropped there
/// leaves them to that scope. The query and the header fields that `Req`
/// reads are copied when this value is created: `Content-Type` and `Referer`
/// each from the first field line of that name, `Accept` from all of its
/// field lines in their order, joined with `, `, and each line with the
/// bytes that are not UTF-8 replaced as `String::from_utf8_lossy` replaces
/// them.
///
/// The futures and the stream that `Req` builds from this value read them
/// through the same handle and can be dropped on any thread. Polled on
/// another thread or after the scope closed, a future that has not completed
/// returns `ServerFnErrorErr::Request` with the text of the
/// [`RequestAccessError`], as the error type of the function, and a stream
/// that has not ended yields that error as its last item.
pub struct NtexRequest {
    native: Affine<(HttpRequest, Payload)>,
    snapshot: Snapshot,
}

/// What `Req` reads of the head of an [`NtexRequest`].
struct Snapshot {
    query: Option<String>,
    content_type: Option<String>,
    accept: Option<String>,
    referer: Option<String>,
}

impl Snapshot {
    fn of(request: &HttpRequest) -> Self {
        Self {
            query: request.uri().query().map(|query| query.as_str().to_owned()),
            content_type: header(request, "Content-Type"),
            accept: crate::response::accept(request.headers()).map(Cow::into_owned),
            referer: header(request, "Referer"),
        }
    }
}

/// The first value of the header field `name` of `request`, decoded lossily.
fn header(request: &HttpRequest, name: &str) -> Option<String> {
    request
        .headers()
        .get(name)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

impl NtexRequest {
    /// Registers `req` and `payload` in the request scope of this thread,
    /// which the adapter opens on a thread of a running ntex System where no
    /// scope is open.
    ///
    /// # Errors
    ///
    /// [`RequestAccessError::MissingScope`] when no scope is open on this
    /// thread then.
    pub fn try_new(req: HttpRequest, payload: Payload) -> Result<Self, RequestAccessError> {
        let snapshot = Snapshot::of(&req);
        let native = Affine::try_new((req, payload))?;
        Ok(Self { native, snapshot })
    }

    /// Registers `req` and `payload` in `scope`.
    pub(crate) fn try_new_in(
        scope: ScopeId,
        req: HttpRequest,
        payload: Payload,
    ) -> Result<Self, RequestAccessError> {
        let snapshot = Snapshot::of(&req);
        let (native, _) = Affine::try_new_in(Some(scope), (req, payload))?;
        Ok(Self { native, snapshot })
    }

    /// Returns the native request and payload.
    ///
    /// # Errors
    ///
    /// Those that [`Request::with`](crate::Request::with) returns, with the
    /// thread that created this value as the origin thread and its request
    /// scope as the scope.
    pub fn try_take(self) -> Result<(HttpRequest, Payload), RequestAccessError> {
        self.native.try_take()
    }

    /// Returns the native request and payload.
    ///
    /// # Panics
    ///
    /// Where [`Self::try_take`] returns an error.
    pub fn take(self) -> (HttpRequest, Payload) {
        self.try_take()
            .expect("NtexRequest::take requires its live origin scope")
    }

    /// A clone of the native request.
    pub(crate) fn head(&self) -> Result<HttpRequest, RequestAccessError> {
        self.native.with(|(request, _)| request.clone())
    }

    /// Drops the payload of this request and leaves `Payload::None` in its
    /// place.
    pub(crate) fn drop_the_payload(&self) -> Result<(), RequestAccessError> {
        self.native.with_mut(|(_, payload)| drop(payload.take()))
    }

    /// Registers what `make` builds from the native request in the scope of
    /// this request.
    pub(crate) fn beside<U: 'static>(
        &self,
        make: impl FnOnce(&HttpRequest) -> U,
    ) -> Result<Affine<U>, RequestAccessError> {
        let value = self.native.with(|(request, _)| make(request))?;
        self.native.try_beside(value)
    }
}

impl From<(HttpRequest, Payload)> for NtexRequest {
    /// # Panics
    ///
    /// Where [`NtexRequest::try_new`] returns an error.
    fn from((req, payload): (HttpRequest, Payload)) -> Self {
        Self::try_new(req, payload)
            .expect("NtexRequest::from requires a running ntex System or an active RequestScope")
    }
}

/// Copies `payload` into a buffer of its length.
pub(super) fn retained(payload: &[u8]) -> SfBytes {
    SfBytes::copy_from_slice(payload)
}

/// The error of a server function for an access error of its request.
fn unreadable(error: RequestAccessError) -> ServerFnErrorErr {
    ServerFnErrorErr::Request(error.to_string())
}

/// The one reader of the body of an [`NtexRequest`], which holds the
/// payload limit of the request.
struct Body {
    /// The request and its payload until the end of the body or the first
    /// error.
    native: Option<Affine<(HttpRequest, Payload)>>,
    limit: usize,
    seen: usize,
}

impl Body {
    /// The reader of the body of `native`, and the initial capacity of a
    /// buffer for that body.
    fn open(native: Affine<(HttpRequest, Payload)>) -> Result<(Self, usize), RequestAccessError> {
        let (limit, capacity) = native.with(|(request, _)| {
            let limit = server_fn_config(request).payload_limit;
            (limit, payload_capacity(request, limit))
        })?;
        let body = Self {
            native: Some(native),
            limit,
            seen: 0,
        };
        Ok((body, capacity))
    }

    /// The next chunk of the body. A chunk that takes the body past the
    /// limit marks the request [`PayloadTooLarge`]. The end of the body and
    /// the first error release the request.
    fn poll_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<NBytes, ServerFnErrorErr>>> {
        let Some(native) = &self.native else {
            return Poll::Ready(None);
        };
        let (limit, seen) = (self.limit, self.seen);
        let read = native.poll_mut(|(request, payload)| {
            payload.poll_recv(cx).map(|chunk| match chunk {
                Some(Ok(chunk)) if seen.saturating_add(chunk.len()) > limit => {
                    request.extensions_mut().insert(PayloadTooLarge);
                    Some(Err(ServerFnErrorErr::Args(format!(
                        "payload exceeds limit of {limit} bytes"
                    ))))
                }
                Some(Ok(chunk)) => Some(Ok(chunk)),
                Some(Err(error)) => Some(Err(ServerFnErrorErr::Args(error.to_string()))),
                None => None,
            })
        });
        let chunk = match ready!(read) {
            Ok(chunk) => chunk,
            Err(error) => Some(Err(unreadable(error))),
        };
        match &chunk {
            Some(Ok(chunk)) => self.seen += chunk.len(),
            Some(Err(_)) | None => self.native = None,
        }
        Poll::Ready(chunk)
    }

    /// The whole body of `native`.
    async fn collect(native: Affine<(HttpRequest, Payload)>) -> Result<SfBytes, ServerFnErrorErr> {
        let (mut body, capacity) = Body::open(native).map_err(unreadable)?;
        let mut buf = SfBytesMut::with_capacity(capacity);
        while let Some(chunk) = poll_fn(|cx| body.poll_chunk(cx)).await {
            buf.extend_from_slice(&chunk?);
        }
        Ok(buf.freeze())
    }
}

/// The input stream of a server function whose error type is `E`.
struct Input<E> {
    body: Body,
    error: PhantomData<fn() -> E>,
}

impl<E: FromServerFnError> Stream for Input<E> {
    type Item = Result<SfBytes, SfBytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().body.poll_chunk(cx).map(|chunk| {
            chunk.map(|chunk| {
                chunk
                    .map(|chunk| retained(&chunk))
                    .map_err(|error| E::from_server_fn_error(error).ser())
            })
        })
    }
}

/// Whether the head of `request` has the upgrade flag that
/// [`RequestHead::upgrade`](ntex::http::RequestHead::upgrade) reads.
pub(crate) fn carries_connection(request: &HttpRequest) -> bool {
    request.head().upgrade()
}

impl<Error, InputStreamError, OutputStreamError> Req<Error, InputStreamError, OutputStreamError>
    for NtexRequest
where
    Error: FromServerFnError + Send,
    InputStreamError: FromServerFnError + Send,
    OutputStreamError: FromServerFnError + Send,
{
    type WebsocketResponse = NtexServerResponse;

    fn as_query(&self) -> Option<&str> {
        self.snapshot.query.as_deref()
    }

    fn to_content_type(&self) -> Option<Cow<'_, str>> {
        self.snapshot.content_type.as_deref().map(Cow::Borrowed)
    }

    fn accepts(&self) -> Option<Cow<'_, str>> {
        self.snapshot.accept.as_deref().map(Cow::Borrowed)
    }

    fn referer(&self) -> Option<Cow<'_, str>> {
        self.snapshot.referer.as_deref().map(Cow::Borrowed)
    }

    async fn try_into_bytes(self) -> Result<SfBytes, Error> {
        // `Args` maps semantically to "error reading arguments from the
        // request", closer to payload-overflow than `Deserialization` (which
        // is defined as a client-side result-parsing error). The outer ntex
        // handler translates the extension marker into 413.
        Body::collect(self.native)
            .await
            .map_err(Error::from_server_fn_error)
    }

    async fn try_into_string(self) -> Result<String, Error> {
        let bytes = Body::collect(self.native)
            .await
            .map_err(Error::from_server_fn_error)?;
        String::from_utf8(Vec::from(bytes))
            .map_err(|e| Error::from_server_fn_error(ServerFnErrorErr::Args(e.to_string())))
    }

    fn try_into_stream(self) -> Result<impl Stream<Item = Result<SfBytes, SfBytes>> + Send, Error> {
        // The stream ends after its first error (limit exceeded, payload
        // error or an access error of the request). The outer ntex handler
        // returns 413 for the `PayloadTooLarge` marker of an overflow if it
        // observes the marker before returning the response. If a lazy
        // response body consumes the input later, this remains a stream
        // error; there is no second marker check, even if the original
        // response has not reached the wire yet.
        let (body, _) = Body::open(self.native)
            .map_err(|error| Error::from_server_fn_error(unreadable(error)))?;
        Ok(Input::<Error> {
            body,
            error: PhantomData,
        })
    }

    /// Checks the WebSocket handshake of the request and returns the incoming
    /// stream, the outgoing sink and the response of the upgrade.
    ///
    /// The handshake is checked against these requirements, in this order:
    /// the method is `GET`; the request is HTTP/1.1; an `Upgrade` field whose
    /// bytes are all ASCII lists `websocket`, and a `Connection` field whose
    /// bytes are all ASCII lists `upgrade`, in any case, among the elements
    /// that its commas separate, as `Connection: keep-alive, Upgrade` does;
    /// the request has a `Sec-WebSocket-Version` field; it has one, whose
    /// value is `13`; it has one `Sec-WebSocket-Key` field, whose value is 16
    /// bytes in base64; its `Sec-WebSocket-Protocol` fields, if it has any,
    /// are of ASCII bytes and list one or more tokens, none of them twice;
    /// and ntex flagged the request as an upgrade, as
    /// [`RequestHead::upgrade`](ntex::http::RequestHead::upgrade) reads, and
    /// its connection is available. A `Content-Length` field is not among
    /// them, and none of them reads the `Host` field;
    /// [`HttpServiceConfig::set_host_validation`](ntex::http::HttpServiceConfig::set_host_validation)
    /// turns on the check of that field by the HTTP/1 service of ntex 4.8.
    /// For a request that it reads and that misses one of them, the call
    /// returns an error for the first one that it misses. ntex 4.8 does not
    /// flag a `GET` request of HTTP/1.0 as an upgrade; the rustdoc of
    /// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
    /// gives what the routes of this crate do with the body of such a request.
    ///
    /// In the service of a server function, which the handlers of this crate
    /// and [`get_server_fn_service`](crate::get_server_fn_service) build, the
    /// connection is upgraded after the function and its server-function
    /// middleware have returned their response, so the function runs before the
    /// `101`. When a server-function middleware runs such a service of another
    /// function for the same request, the connection is upgraded after the
    /// server-function middleware of the outermost of these services has
    /// returned as well. The response that decides whether the service switches
    /// the connection is the one that the function and its server-function
    /// middleware return or, in that case, the one that the server-function
    /// middleware of the outermost of these services returns, and the service
    /// that switches it is then the outermost one. The service switches the
    /// connection when that response carries the upgrade, its status is `200`
    /// and no status was set through the
    /// [`ResponseOptions`](crate::ResponseOptions) of the context. The `101`
    /// then carries those header fields of that response and of
    /// `ResponseOptions` that the section "Header fields" of the rustdoc of
    /// `ResponseOptions` makes application fields. Otherwise the service
    /// returns that response without the upgrade, for example when that
    /// response does not carry the upgrade, as the error of the function does
    /// not, when a status was set through `ResponseOptions`, and when a
    /// middleware or the form redirect of `server_fn` gives that response
    /// another status. The rustdoc of
    /// [`handle_server_fns_with_context`](crate::handle_server_fns_with_context)
    /// gives how its handler answers the handshake then, and the rustdoc of
    /// [`get_server_fn_service`](crate::get_server_fn_service) what a handler
    /// of the application that runs the service is to do. The form redirect of
    /// `server_fn` gives the response of the function to a handshake with
    /// `Accept: text/html` the status `302`, which that response keeps when
    /// the service keeps the `Location` of that redirect by the rule that the
    /// section "Form redirect" of the rustdoc of `get_server_fn_service` gives.
    /// [`redirect`](crate::redirect) sets no status for a request that does not
    /// accept HTML, so its fields go with the `101`. Fields that an ntex
    /// middleware adds to the response of the handler are not part of the
    /// `101`. The connection is read only after the `101`, so the input stream
    /// yields no message before the function returns its output stream, and a
    /// function that waits for a message of its input stream before it returns
    /// its output stream does not return. The service that is to switch the
    /// connection drops the payload of a request that meets the requirements
    /// above before its own server-function middleware runs, so that
    /// middleware finds `Payload::None` in the request. When, before the
    /// response that decides whether the service switches the connection is
    /// returned, ntex released the connection of a request that it flagged as
    /// an upgrade, or, for a request that meets the requirements above, has
    /// read the end of the stream of the client or no longer holds the
    /// connection active, the future of the function and its middleware is
    /// dropped, unless the future of that service was polled, while the
    /// function waited, on another thread, after the scope of the request
    /// closed, or, when ntex only read the end of the stream of the client, in
    /// a task other than the one in which ntex dispatches the connection or
    /// while a handler of the application kept the payload of the request
    /// from that service.
    /// Called outside the service of a server function, this method upgrades
    /// the connection before it returns.
    ///
    /// A call for a request, or a clone of it, whose connection this crate has
    /// taken for a WebSocket upgrade returns the error of a handshake whose
    /// connection is not available. So does a call in a dispatch of the
    /// handlers of this crate after one that prepared the upgrade in that
    /// dispatch.
    ///
    /// One worker-local task owns the connection. Each futures mpsc channel has
    /// the configured buffer,
    /// [`LeptosServerFnConfig::ws_channel_buffer`](crate::LeptosServerFnConfig::ws_channel_buffer),
    /// plus one sender reservation. The task works in passes. A pass first
    /// gives the incoming stream the message of the client that the task holds,
    /// if the stream has room for it. It then reads the next frame of the
    /// client if the connection has taken it in full from the transport,
    /// unless the task still holds a message, or the transport has not
    /// stopped and presses back on writes; while the incoming stream has its
    /// receiver, a message that the frame completes is held for the next
    /// pass. Last, while the transport has not stopped and takes writes, and
    /// the outgoing stream is open, the pass encodes the next
    /// outgoing message, if the function has given one. The exchange ends in
    /// the first pass whose reading step decodes a Close frame of the
    /// client, which ends it at a Close frame of the client, or refuses a
    /// frame of the client, which ends it at a refused frame; that reads no
    /// frame once the transport stops, which ends it at the stop of the
    /// transport; or whose writing step finds the outgoing stream ended,
    /// which ends it at a failure of the function when, before that step,
    /// application code panicked in a poll of a task of the `Server::spawn`
    /// of [`NtexServerFnBackend`](crate::NtexServerFnBackend), or of a task
    /// that [`NtexExecutor`](crate::NtexExecutor) spawned, in the reactive
    /// scope of the dispatch of the handlers of this crate that prepared the
    /// connection while a value that the rustdoc of `NtexExecutor` lists for
    /// that scope held it, whether or not the close of a
    /// [`RequestScope`](crate::RequestScope) had ended that scope; at the
    /// close of the request scope when, before that step, no such panic
    /// occurred and the close of a `RequestScope` ended that scope; and at
    /// the end of the outgoing stream otherwise. The
    /// transport stops when ntex reads the end of the stream of the client,
    /// or when it no longer holds the connection active, as after a failed
    /// read or write of the transport.
    ///
    /// While the function keeps the incoming stream without reading it, keeps
    /// the outgoing stream open and gives it no message, and the transport
    /// takes writes, the task therefore reads the buffer + 2 messages of a
    /// client whose first frames on the connection are more messages than
    /// that. Under the same conditions on the function, while the transport
    /// has not stopped, the connection answers a Ping or a Close that the
    /// client sends right after the buffer + 1 messages that are its first
    /// frames, and answers one that the client sends right after the
    /// buffer + 2 messages that are its first frames once a message of the
    /// incoming stream is read. Once the transport has stopped, a pass no
    /// longer waits for room in the incoming stream: the exchange ends, at
    /// the stop of the transport, in the first pass in which the stream has
    /// no room for the message that the task holds. The task then reads no
    /// frame of the client that the connection took from the transport after
    /// that message, so the function gets neither the messages among those
    /// frames nor the error of a frame among them that the task would refuse,
    /// and a Close frame among them does not end the exchange at a Close
    /// frame of the client. ntex IO
    /// stops reading the transport once a read has filled its read buffer to
    /// the read backpressure watermark of the `IoConfig` of the server, so
    /// that buffer holds up to that watermark and one read past it; for
    /// writes, it adds the write backpressure watermark, at most one encoded
    /// outgoing message or one Pong, and the Close frame of the connection;
    /// applications control outgoing sizes.
    ///
    /// The refusal of a frame by the reading step of a pass has the close
    /// code of the check that refused the frame: 1009 for a check of size,
    /// of a data frame or of the fragmented message that it continues
    /// against
    /// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit),
    /// or of a data frame against the larger of `payload_limit` and 125 bytes;
    /// 1007 for a check of UTF-8, of the reason of a Close frame or of a
    /// text message; and 1002 for any other check, among them the check
    /// that a control frame is at most 125 bytes long and is not
    /// fragmented, the check that a complete text or binary frame does not
    /// come inside a fragmented message, and the checks of the order of
    /// fragments. The checks are those of `ntex::ws::Codec` of ntex 4.8 with
    /// these limits. A frame that fails more than one of the following
    /// checks is refused by the first of them in this order: the check of
    /// size of a data frame; the check that a complete text or binary frame does
    /// not come inside a fragmented message and the checks of the order of
    /// fragments; the check of size of a message; the check of UTF-8. The
    /// check of UTF-8 refuses a text message at its first frame after which
    /// its text is not the beginning of valid UTF-8, or at its last frame
    /// when it ends inside a character.
    ///
    /// When the exchange ends, the task waits for the function until the
    /// function is done with the incoming stream, by reading it to its end
    /// or by dropping it, or until one second has passed. While it waits, it
    /// gives the incoming stream the message that it holds and, when the
    /// exchange ends at a refused frame, the terminal input error, which the
    /// input error type builds from `ServerFnErrorErr::Args` with the
    /// description that the Close frame of the refusal carries, each once
    /// the stream has room for it, and then ends the stream; and it takes
    /// the messages that the function gives the outgoing stream and drops
    /// them. When it stops waiting, it ends the incoming stream after the
    /// messages that the stream holds, without what it has not given the
    /// stream yet, and releases the connection, which the rustdoc of
    /// [`NtexServerFnBackend`](crate::NtexServerFnBackend) says cancels the
    /// tasks of a dispatch of the handlers of this crate. It closes the
    /// connection as the next paragraph states without waiting for the
    /// function.
    ///
    /// After an exchange that ends at a Close frame of the client, the task
    /// sends a Close frame with the code and the reason of that frame, or
    /// with the code 1000 and no reason when that code is 1010, which
    /// RFC 6455 leaves to clients, and closes the transport. After one that
    /// ends at the end of the outgoing stream, at a failure of the function
    /// or at the close of the request scope, it sends a Close frame and nothing more, without a code after
    /// the end of the outgoing stream, with the code 1011 and no reason after
    /// a failure of the function and with the code 1001 and no reason after
    /// the close of the request scope, and closes the transport once it
    /// decodes a Close frame of the client,
    /// the transport stops or one second passes. Until then it decodes the
    /// frames of the client, with the checks of the reading step, and
    /// discards them; after a frame that fails a check, it discards the
    /// bytes of the client without decoding them.
    /// After one that ends at a refused frame, it sends a Close frame with
    /// the code and the description of the refusal and nothing more, and
    /// discards the bytes of the client, without decoding them, until the
    /// transport stops or one second passes, and then closes the transport.
    /// When either of these waits ends as one second passes, a client that
    /// is still sending then may get a reset of the connection in place of
    /// its orderly close, and so may not read the Close frame of the task.
    /// After one that ends at the stop of the transport, it sends nothing.
    /// The client receives no Close frame of the task when reading or
    /// writing the transport failed before the task sends it, as ntex IO
    /// then refuses the write, or when writing it fails.
    ///
    /// Where the previous paragraph says that the task closes the transport,
    /// ntex IO goes on writing to the client the bytes of the connection that
    /// it has not written yet, which can include the Close frame of the task,
    /// and drops those that it still has not written once its timer of the
    /// `shutdown_timeout` of the `IoConfig` of the server has expired, a
    /// setting which
    /// [`IoConfig::set_shutdown_timeout`](ntex::io::IoConfig::set_shutdown_timeout)
    /// sets and which is one second by default in ntex-io 4.7. That timer is
    /// one of ntex, not one of the waits of one second of the previous
    /// paragraph.
    ///
    /// A stop of the server is not one of the ends of an exchange above, and
    /// the task sends no Close frame for it. A pass that the task makes while
    /// the server stops can still end the exchange at one of those ends, and
    /// the task then does what the paragraphs above give for that end; no
    /// pass follows a close of the request scope that comes once the runner
    /// of the thread of the task has returned. What a client reads of a
    /// connection whose task is no longer polled is not given here.
    ///
    /// The checks of a request that the rustdoc of
    /// [`LeptosRoutes`](crate::LeptosRoutes) leaves to the application apply
    /// to a handshake too; a server-function middleware or the function can
    /// refuse the handshake by returning an error.
    async fn try_into_websocket(
        self,
    ) -> Result<
        (
            impl Stream<Item = Result<SfBytes, SfBytes>> + Send + 'static,
            impl Sink<SfBytes> + Send + 'static,
            Self::WebsocketResponse,
        ),
        Error,
    > {
        let (request, connection) = self
            .try_take()
            .map_err(|error| Error::from_server_fn_error(unreadable(error)))?;
        super::websocket::upgrade::<Error, InputStreamError>(request, connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;
    use ntex::util::Bytes as NBytes;
    use ntex::web::test;
    use server_fn::error::ServerFnError;

    // ----- NtexRequest accessors: header / query / content-type / accept -
    // The request-side getters the server-fn runtime reads to pick a codec
    // and decode the body. Each must report the EXACT value present on the
    // wire and `None` when the field is absent — a collapse to a constant
    // (`""`, `"xyzzy"`, `None`, `Some`) would feed the runtime a wrong or
    // missing value. A concrete error type pins the generic `Req` impl.
    type E = ServerFnError;

    /// The request of `uri` with `headers`, registered in a scope that
    /// closes before it returns.
    fn request_with(uri: &str, headers: &[(&str, &str)]) -> NtexRequest {
        let _scope = crate::RequestScope::new();
        let mut builder = test::TestRequest::with_uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        {
            let (req, payload, ()) = builder.to_http_parts();
            NtexRequest::from((req, payload))
        }
    }

    fn header_value(headers: &[(&str, &str)]) -> Option<String> {
        let mut builder = test::TestRequest::with_uri("/");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        header(&builder.to_http_request(), "x-probe")
    }

    fn query(uri: &str) -> Option<String> {
        let req = request_with(uri, &[]);
        <NtexRequest as Req<E, E, E>>::as_query(&req).map(str::to_owned)
    }

    fn content_type(headers: &[(&str, &str)]) -> Option<String> {
        let req = request_with("/", headers);
        <NtexRequest as Req<E, E, E>>::to_content_type(&req).map(|value| value.into_owned())
    }

    /// What `accepts` gives for a request with an `Accept` field line for
    /// each of `lines`, in their order.
    fn accept(lines: &[&[u8]]) -> Option<String> {
        let _scope = crate::RequestScope::new();
        let mut builder = test::TestRequest::with_uri("/");
        for line in lines {
            builder = builder.header("Accept", *line);
        }
        let req = {
            let (req, payload, ()) = builder.to_http_parts();
            NtexRequest::from((req, payload))
        };
        <NtexRequest as Req<E, E, E>>::accepts(&req).map(|value| value.into_owned())
    }

    fn referer(headers: &[(&str, &str)]) -> Option<String> {
        let req = request_with("/", headers);
        <NtexRequest as Req<E, E, E>>::referer(&req).map(|value| value.into_owned())
    }

    lets_expect! {
        expect(header_value(headers)) as the_request_header {
            let headers: &[(&str, &str)] = &[("x-probe", "probe-value")];

            to returns_the_exact_header_value { equal(Some("probe-value".to_string())) }

            // A SECOND present value with different content: pins that the
            // shared `header()` primitive returns the ACTUAL value, not a
            // fixture constant (a `header()` hardcoded to return "probe-value"
            // for any present key would still pass the first leaf alone).
            when a_different_value_is_present {
                let headers: &[(&str, &str)] = &[("x-probe", "other-value")];
                to returns_that_value { equal(Some("other-value".to_string())) }
            }

            when the_header_is_present_but_empty {
                // An explicitly-present, empty-string header value is
                // distinct from an ABSENT header — `Some("")`, not `None`.
                // A regression collapsing an empty value to "absent" would
                // slip through if this boundary were never exercised.
                let headers: &[(&str, &str)] = &[("x-probe", "")];
                to returns_an_empty_string { equal(Some("".to_string())) }
            }

            when the_header_is_absent {
                let headers: &[(&str, &str)] = &[];
                to returns_none { be_none }
            }
        }
    }

    // `header()` decodes as the request types of server_fn 0.8.13 for
    // actix-web and for axum do: `ActixRequest::header` in
    // `src/request/actix.rs` and `to_content_type`, `accepts` and `referer`
    // in `src/request/axum.rs` pass the bytes of the value to
    // `String::from_utf8_lossy`, so bytes that are not UTF-8 become U+FFFD
    // and the value is still returned.
    fn header_value_from_bytes(value: &'static [u8]) -> Option<String> {
        let req = test::TestRequest::with_uri("/")
            .header("x-probe", value)
            .to_http_request();
        header(&req, "x-probe")
    }

    lets_expect! {
        expect(header_value_from_bytes(value)) as the_request_header_lossy_decode {
            // `0xFF` is never a valid UTF-8 byte anywhere in a sequence, so
            // `from_utf8_lossy` replaces it with U+FFFD rather than erroring.
            let value: &'static [u8] = b"hello\xffworld";

            to replaces_the_invalid_byte_with_u_fffd {
                equal(Some("hello\u{fffd}world".to_string()))
            }
        }
    }

    lets_expect! {
        expect(query(uri)) as the_request_query {
            let uri = "/path?foo=bar&baz=1";

            to returns_the_raw_query_string { equal(Some("foo=bar&baz=1".to_string())) }

            when a_different_query_is_present {
                let uri = "/path?x=9";
                to returns_that_query { equal(Some("x=9".to_string())) }
            }

            when the_uri_ends_with_a_bare_question_mark {
                // A trailing `?` is an EMPTY query — `Some("")`, distinct from
                // no `?` at all (`None`). This boundary the `&str` type hides.
                let uri = "/path?";
                to returns_an_empty_query { equal(Some("".to_string())) }
            }

            when there_is_no_query {
                let uri = "/path";
                to returns_none { be_none }
            }
        }
    }

    lets_expect! {
        expect(content_type(headers)) as the_request_content_type {
            let headers: &[(&str, &str)] = &[("Content-Type", "application/json")];

            to reads_the_content_type_header { equal(Some("application/json".to_string())) }

            when a_different_content_type_is_present {
                let headers: &[(&str, &str)] = &[("Content-Type", "application/cbor")];
                to returns_that_content_type { equal(Some("application/cbor".to_string())) }
            }

            when the_content_type_is_absent {
                let headers: &[(&str, &str)] = &[];
                to returns_none { be_none }
            }
        }
    }

    lets_expect! {
        expect(accept(lines)) as the_request_accept {
            let lines: &[&[u8]] = &[b"text/html"];

            to reads_the_accept_header { equal(Some("text/html".to_string())) }

            when a_different_accept_is_present {
                let lines: &[&[u8]] = &[b"application/json"];
                to returns_that_accept { equal(Some("application/json".to_string())) }
            }

            when the_accept_header_is_absent {
                let lines: &[&[u8]] = &[];
                to returns_none { be_none }
            }

            when the_accept_line_is_empty {
                let lines: &[&[u8]] = &[b""];
                to returns_an_empty_string { equal(Some(String::new())) }
            }

            when the_accept_line_holds_a_byte_that_is_not_utf8 {
                let lines: &[&[u8]] = &[b"text/html, \xff"];
                to replaces_the_byte_with_u_fffd {
                    equal(Some("text/html, \u{fffd}".to_string()))
                }
            }

            when the_accept_field_has_two_lines {
                let lines: &[&[u8]] = &[b"application/json", b"text/html"];
                to joins_the_lines_in_their_order_with_a_comma_and_a_space {
                    equal(Some("application/json, text/html".to_string()))
                }

                when the_html_line_comes_first {
                    let lines: &[&[u8]] = &[b"text/html", b"application/json"];
                    to joins_the_lines_in_their_order_with_a_comma_and_a_space {
                        equal(Some("text/html, application/json".to_string()))
                    }
                }

                when the_first_line_is_empty {
                    let lines: &[&[u8]] = &[b"", b"text/html"];
                    to keeps_the_empty_line_before_the_comma {
                        equal(Some(", text/html".to_string()))
                    }
                }

                when the_second_line_holds_a_byte_that_is_not_utf8 {
                    let lines: &[&[u8]] = &[b"text/html", b"\xff"];
                    to replaces_the_byte_with_u_fffd {
                        equal(Some("text/html, \u{fffd}".to_string()))
                    }
                }
            }
        }
    }

    lets_expect! {
        expect(referer(headers)) as the_request_referer {
            let headers: &[(&str, &str)] = &[("Referer", "http://example.test/form")];

            to reads_the_referer_header {
                equal(Some("http://example.test/form".to_string()))
            }

            // A SECOND present value with different content, mirroring the
            // sibling pattern used by `the_request_header`/`_content_type`/
            // `_accept`: pins that `referer()` returns the ACTUAL header
            // value, not a fixture constant the first leaf alone couldn't
            // distinguish from a hardcoded return.
            when a_different_value_is_present {
                let headers: &[(&str, &str)] = &[("Referer", "http://example.test/other")];
                to returns_that_value {
                    equal(Some("http://example.test/other".to_string()))
                }
            }

            when the_field_has_two_lines {
                let headers: &[(&str, &str)] = &[
                    ("Referer", "http://example.test/first"),
                    ("Referer", "http://example.test/second"),
                ];
                to returns_the_first_line {
                    equal(Some("http://example.test/first".to_string()))
                }
            }

            when the_referer_is_absent {
                let headers: &[(&str, &str)] = &[];
                to returns_none { be_none }
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum BodyError {
        Args(String),
        Other(String),
    }

    fn body_error(error: E) -> BodyError {
        match error {
            ServerFnError::Args(message) => BodyError::Args(message),
            other => BodyError::Other(format!("{other:?}")),
        }
    }

    /// What `try_into_string` reads from a body that arrives as `chunks`.
    fn string_body(chunks: Vec<&'static [u8]>) -> Result<String, BodyError> {
        crate::tests::support::runtime::run(move || async move {
            let http_req = test::TestRequest::default().to_http_request();
            let chunks =
                futures::stream::iter(chunks.into_iter().map(|chunk| {
                    Ok::<_, ntex::http::error::PayloadError>(NBytes::from_static(chunk))
                }));
            let req = NtexRequest::from((http_req, Payload::from_stream(chunks)));
            let result = <NtexRequest as Req<E, E, E>>::try_into_string(req).await;
            result.map_err(body_error)
        })
    }

    #[derive(Debug)]
    struct StreamObservation {
        items: Vec<Result<Vec<u8>, BodyError>>,
    }

    // A real trailing chunk distinguishes a terminal error from a stream that
    // merely happens to end immediately after its error-producing input.
    fn stream_body(second: Result<NBytes, ntex::http::error::PayloadError>) -> StreamObservation {
        use futures::StreamExt;
        crate::tests::support::runtime::run(move || async move {
            let http_req = test::TestRequest::default()
                .app_value(crate::LeptosServerFnConfig::new().with_payload_limit(16))
                .to_http_request();
            let chunks = futures::stream::iter([
                Ok(NBytes::from_static(b"AAAAAA")),
                second,
                Ok(NBytes::from_static(b"CCC")),
            ]);
            let req = NtexRequest::from((http_req, Payload::from_stream(chunks)));
            let stream = <NtexRequest as Req<E, E, E>>::try_into_stream(req)
                .expect("request stream construction must succeed");
            let items: Vec<Result<Vec<u8>, BodyError>> = stream
                .map(|item| {
                    item.map(|bytes| bytes.to_vec())
                        .map_err(|bytes| body_error(E::de(bytes)))
                })
                .collect()
                .await;
            StreamObservation { items }
        })
    }

    lets_expect! {
        expect(string_body(chunks)) as request_body_as_string {
            let bytes: &'static [u8] = "Привет".as_bytes();
            let chunks = vec![bytes];
            to preserves_the_utf8_text { equal(Ok("Привет".to_string())) }
            // The first chunk holds the first of the two bytes of "П".
            when the_bytes_arrive_in_chunks_that_split_a_character {
                let chunks = vec![&bytes[..1], &bytes[1..]];
                to preserves_the_utf8_text { equal(Ok("Привет".to_string())) }
            }
            when the_bytes_are_invalid_utf8 {
                let bytes: &'static [u8] = b"ok\xff";
                to reports_the_structured_utf8_error {
                    equal(Err(BodyError::Args(String::from_utf8(bytes.to_vec()).unwrap_err().to_string())))
                }
            }
        }
    }

    lets_expect! {
        expect(stream_body(Ok(NBytes::from_static(second)))) as cumulative_request_payload {
            let second: &'static [u8] = b"BBBBBB";
            to forwards_every_chunk {
                have(items) equal(vec![Ok(b"AAAAAA".to_vec()), Ok(b"BBBBBB".to_vec()), Ok(b"CCC".to_vec())]),
            }
            when the_cumulative_size_equals_the_limit {
                let second: &'static [u8] = b"BBBBBBB";
                to forwards_every_chunk_at_the_limit {
                    have(items) equal(vec![Ok(b"AAAAAA".to_vec()), Ok(b"BBBBBBB".to_vec()), Ok(b"CCC".to_vec())]),
                }
            }
            when the_second_chunk_crosses_the_limit {
                let second: &'static [u8] = b"BBBBBBBBBBB";
                to reports_overflow_and_stops_before_the_trailing_chunk {
                    have(items) equal(vec![Ok(b"AAAAAA".to_vec()), Err(BodyError::Args("payload exceeds limit of 16 bytes".to_string()))]),
                }
            }
        }
    }

    lets_expect! {
        expect(stream_body(Err(ntex::http::error::PayloadError::Incomplete(None)))) as payload_transport_failure {
            to preserves_the_cause_and_stops_before_the_trailing_chunk {
                have(items) equal(vec![Ok(b"AAAAAA".to_vec()), Err(BodyError::Args(ntex::http::error::PayloadError::Incomplete(None).to_string()))]),
            }
        }
    }
}

#[cfg(test)]
#[path = "request_specs.rs"]
mod specs;
