//! What a handler of the adapter answers, [`Reply`], and the one place
//! where an answer becomes the response that ntex sends, [`Reply::finish`].

use super::{FieldClass, FieldRule, field_rule, merge};
use crate::config::content_length_exceeds;
use crate::files::Served;
use crate::owner::{Boundary, Caught, Life, Stopped, Unbound};
use crate::response::{PageBody, ResponseParts};
use crate::server_fn::handlers::ChainOutput;
use crate::server_fn::request::carries_connection;
use crate::static_routes::RenderedPage;
use ntex::{
    http::{
        ConnectionType, Method, Payload, ResponseHead, StatusCode, Version,
        body::{Body, BodySize, MessageBody, ResponseBody},
        error::PayloadError,
        header::{self, HeaderMap, HeaderName, HeaderValue},
    },
    io::IoRef,
    time::{Millis, Sleep},
    util::{Bytes, Stream},
    web::{HttpRequest, HttpResponse},
};
use std::{
    cell::{Cell, RefCell},
    error::Error,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

/// The answer of a handler of the adapter, before it is sent.
pub(crate) struct Reply {
    content: Content,
    /// What the application set through `ResponseOptions` for this answer,
    /// which [`Reply::finish`] applies by [`applies`].
    parts: Option<ResponseParts>,
    /// The life that [`Reply::finish`] hands to [`Life::attach`] with the
    /// body, unless the reply is [`Reply::detached`]; the documentation of
    /// [`Life`] says under which Owner that body is polled and destroyed.
    life: Option<Life>,
}

/// What a [`Reply`] sends, by who wrote it.
enum Content {
    /// A page that the application renders.
    Page(PageBody),
    /// A page that the application rendered and that is not published,
    /// with what the application set for it.
    Inline(RenderedPage),
    /// What the chain of a server function returned.
    ServerFn(ChainOutput),
    /// A stored file evaluated against the request.
    Stored(Served),
    /// The response of a refusal of the adapter, which [`Reply::finish`]
    /// builds.
    Refused(super::Refusal),
    /// No response: the connection of the request is not answered through
    /// this reply.
    Detached,
}

enumerated! {
    /// Who wrote the content of a response that carries fields that the
    /// application set, the content of a [`Reply`] or the `101` of a
    /// WebSocket handshake whose fields [`switching_fields`] gives: the
    /// column of [`applies`] that its fields are applied by.
    pub(crate) enum Authorship {
        /// The application: a page or what the chain of a server function
        /// returned.
        Application,
        /// A stored file, evaluated against the request, other than a
        /// response of [`Revalidated`](Authorship::Revalidated).
        Stored,
        /// A stored file, evaluated against the request, for which
        /// [`Served::revalidates`] holds.
        Revalidated,
        /// The adapter, in place of the answer of the application.
        Refused,
        /// The adapter, with the `101` that switches the connection of a
        /// WebSocket handshake in place of the response that the application
        /// returned to it.
        Switching,
    }
}

/// Whether the field `name`, of `class`, that the application set joins a
/// response of `authorship`. The section "Header fields" of the rustdoc of
/// [`ResponseOptions`](crate::ResponseOptions) gives the classes of the fields
/// and the rule for the fields set through `ResponseOptions`; for
/// [`Authorship::Switching`], which also takes the fields that the application
/// set on the response that it returned to the handshake, the rustdoc of
/// `try_into_websocket` of [`NtexRequest`](crate::NtexRequest) gives the rule.
/// [`merge`] and [`switching_fields`] leave out the fields of
/// [`FieldRule::Protocol`] before they ask it.
fn applies(name: &HeaderName, class: FieldClass, authorship: Authorship) -> bool {
    match (class, authorship) {
        (FieldClass::Content, Authorship::Application)
        | (FieldClass::Selection, Authorship::Application)
        | (FieldClass::Selection, Authorship::Stored)
        | (FieldClass::Freshness, Authorship::Application)
        | (FieldClass::Freshness, Authorship::Stored)
        | (FieldClass::Freshness, Authorship::Revalidated)
        | (FieldClass::Application, Authorship::Application)
        | (FieldClass::Application, Authorship::Stored)
        | (FieldClass::Application, Authorship::Revalidated)
        | (FieldClass::Application, Authorship::Switching)
        | (FieldClass::Application, Authorship::Refused) => true,
        (FieldClass::Selection, Authorship::Revalidated) => name != header::CONTENT_LANGUAGE,
        (FieldClass::Content, Authorship::Stored)
        | (FieldClass::Content, Authorship::Revalidated)
        | (FieldClass::Content, Authorship::Refused)
        | (FieldClass::Selection, Authorship::Refused)
        | (FieldClass::Freshness, Authorship::Refused) => false,
        (FieldClass::Content, Authorship::Switching)
        | (FieldClass::Selection, Authorship::Switching)
        | (FieldClass::Freshness, Authorship::Switching) => false,
    }
}

/// Whether the status that the application set through `ResponseOptions`
/// replaces the status of a response of `authorship`.
fn takes_the_status(authorship: Authorship) -> bool {
    match authorship {
        Authorship::Application => true,
        Authorship::Stored
        | Authorship::Revalidated
        | Authorship::Refused
        | Authorship::Switching => false,
    }
}

/// The status of a response of `authorship` whose content has `status`,
/// after the application set `set` through `ResponseOptions`: `set` where
/// [`takes_the_status`] holds and `set` is a status, and else `status`.
fn status_after(status: StatusCode, set: Option<StatusCode>, authorship: Authorship) -> StatusCode {
    match set {
        Some(set) if takes_the_status(authorship) => set,
        Some(_) | None => status,
    }
}

/// Merges into `headers`, of a response whose content `authorship` wrote,
/// each header field of `fields`, which the application set through
/// `ResponseOptions`, by [`merge`] where [`applies`] holds for it.
fn join(headers: &mut HeaderMap, fields: &HeaderMap, authorship: Authorship) {
    merge(headers, fields, |name, class| {
        applies(name, class, authorship)
    });
}

/// Applies `parts` to `response`, whose content `authorship` wrote: each
/// header field by [`join`], and the status of [`status_after`].
fn apply(response: &mut HttpResponse, parts: ResponseParts, authorship: Authorship) {
    join(response.headers_mut(), &parts.headers, authorship);
    *response.status_mut() = status_after(response.status(), parts.status, authorship);
}

/// The header fields of the application for the `101` of a WebSocket
/// handshake, of [`Authorship::Switching`]: each value of each field of
/// `answered`, the fields of the response that the application returned to
/// the handshake, whose [`field_rule`] is a [`FieldRule::Captured`] for
/// which [`applies`] holds, with the fields of `parts`, which the
/// application set through `ResponseOptions`, merged into them by [`join`].
/// The status of `parts` is not applied.
pub(crate) fn switching_fields(answered: &HeaderMap, parts: Option<ResponseParts>) -> HeaderMap {
    let mut fields = HeaderMap::new();
    for (name, value) in answered.iter() {
        let joins = match field_rule(name) {
            FieldRule::Captured { class, .. } => applies(name, class, Authorship::Switching),
            FieldRule::Protocol => false,
        };
        if joins {
            fields.append(name.clone(), value.clone());
        }
    }
    if let Some(parts) = parts {
        join(&mut fields, &parts.headers, Authorship::Switching);
    }
    fields
}

/// Whether `status`, the status of a response of the application, is
/// informational (`1xx`), which is not the status of a final response (RFC
/// 9110, section 15.2). When it is, `once` reports it, so the first such
/// status that reaches `once` in a process is reported once.
pub(crate) fn informational(status: StatusCode, once: &crate::diag::ReportOnce) -> bool {
    if !status.is_informational() {
        return false;
    }
    once.report(crate::diag::Level::Error, || {
        format!(
            "leptos_ntex_unofficial: the status of a response of the application is \
             `{status}`, an informational status, which is not the status of a final \
             response; the adapter answers `500` in its place"
        )
    });
    true
}

/// `response`, whose content `authorship` wrote, with `selectors`, unless
/// the status that [`status_after`] gives for it after `parts` is one for
/// which [`informational`] holds. In that case the
/// response of [`Refusal::InformationalStatus`](super::Refusal::InformationalStatus)
/// to `req`, of [`Authorship::Refused`], with its [`selected_by`], is in
/// its place: `response` is dropped under the root Owner of `life`, when the
/// reply has one, without a poll of its body, and the first such status in
/// a process is reported once.
fn resolve(
    response: HttpResponse,
    authorship: Authorship,
    selectors: &'static [Selector],
    parts: Option<&ResponseParts>,
    life: Option<&Life>,
    req: &HttpRequest,
) -> (HttpResponse, Authorship, &'static [Selector]) {
    static INFORMATIONAL: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    let status = status_after(
        response.status(),
        parts.and_then(|parts| parts.status),
        authorship,
    );
    if !informational(status, &INFORMATIONAL) {
        return (response, authorship, selectors);
    }
    match life {
        Some(life) => drop(life.work_pinned(Box::pin(response))),
        None => drop(response),
    }
    let refusal = super::Refusal::InformationalStatus;
    let selectors = selected_by(&Content::Refused(refusal.clone()));
    (refusal.response(req), Authorship::Refused, selectors)
}

enumerated! {
    /// A header field of a request by which the content of a response was
    /// selected.
    pub(crate) enum Selector {
        /// `Accept-Encoding`.
        AcceptEncoding,
        /// `Islands-Router`.
        IslandsRouter,
        /// `Accept`.
        Accept,
        /// `Referer`.
        Referer,
    }
}

impl Selector {
    /// The name of the field.
    fn name(self) -> &'static str {
        match self {
            Self::AcceptEncoding => "Accept-Encoding",
            Self::IslandsRouter => "Islands-Router",
            Self::Accept => "Accept",
            Self::Referer => "Referer",
        }
    }
}

/// The fields of the request by which `content` was selected: of a page,
/// those of [`PageBody::selected_by`]; of what the chain of a server
/// function returned, those of [`ChainOutput::selected_by`]; of a stored
/// file, or of a refusal of the evaluation of one, that `Accept-Encoding`
/// selected among the files stored for its path, and of
/// [`Refusal::NotAcceptable`](super::Refusal::NotAcceptable),
/// `Accept-Encoding`; of other content, none.
fn selected_by(content: &Content) -> &'static [Selector] {
    let coding = match content {
        Content::Page(body) => return body.selected_by(),
        Content::ServerFn(output) => return output.selected_by(),
        Content::Stored(served) => served.coding(),
        Content::Refused(super::Refusal::File { coding, .. }) => *coding,
        Content::Refused(super::Refusal::NotAcceptable) => return &[Selector::AcceptEncoding],
        Content::Inline(_) | Content::Refused(_) | Content::Detached => return &[],
    };
    if coding.negotiated() {
        &[Selector::AcceptEncoding]
    } else {
        &[]
    }
}

/// Names `selector` in the `Vary` of `headers`, unless a line of `Vary`
/// there already names it, in any case, or is `*`.
pub(crate) fn vary(headers: &mut HeaderMap, selector: Selector) {
    let named = headers
        .get_all(header::VARY)
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| {
            let value = value.trim();
            value == "*" || value.eq_ignore_ascii_case(selector.name())
        });
    if !named {
        headers.append(header::VARY, HeaderValue::from_static(selector.name()));
    }
}

impl Reply {
    fn of(content: Content, parts: Option<ResponseParts>) -> Self {
        Self {
            content,
            parts,
            life: None,
        }
    }

    /// The reply that sends the page of `body` with `parts`.
    pub(crate) fn page(body: PageBody, parts: ResponseParts) -> Self {
        Self::of(Content::Page(body), Some(parts))
    }

    /// The reply that sends the page that `rendered` holds, with what the
    /// application set for it.
    pub(crate) fn inline(rendered: RenderedPage) -> Self {
        Self::of(Content::Inline(rendered), None)
    }

    /// The reply that sends the response of `served`, with `parts`, what
    /// the application set for the file, when it set anything.
    pub(crate) fn stored(served: Served, parts: Option<ResponseParts>) -> Self {
        Self::of(Content::Stored(served), parts)
    }

    /// The reply that sends what the chain of a server function returned,
    /// with `parts`, when the application's are to be applied.
    pub(crate) fn server_fn(output: ChainOutput, parts: Option<ResponseParts>) -> Self {
        Self::of(Content::ServerFn(output), parts)
    }

    /// The reply that sends the response of `refusal`, with `parts`, what
    /// the application set before the adapter refused, when it set
    /// anything.
    pub(crate) fn refused(refusal: super::Refusal, parts: Option<ResponseParts>) -> Self {
        Self::of(Content::Refused(refusal), parts)
    }

    /// The reply of a request whose connection is no longer answered
    /// through a response of its handler.
    pub(crate) fn detached() -> Self {
        Self::of(Content::Detached, None)
    }

    /// This reply, with `life`, which [`Reply::finish`] hands to
    /// [`Life::attach`] unless the reply is [`Reply::detached`]; the
    /// documentation of [`Life`] says under which Owner the body that
    /// `attach` makes is polled and destroyed.
    pub(crate) fn owned_by(self, life: Life) -> Self {
        Self {
            life: Some(life),
            ..self
        }
    }

    /// The response that ntex sends for this reply to `req`, through
    /// [`sent`]: the response of the content, or the response that
    /// [`resolve`] puts in its place, with the parts of the reply applied by
    /// [`apply`] for its [`Authorship`], with the fields of its
    /// [`selected_by`] named in its `Vary` by [`vary`], and with its body run
    /// inside the life of the reply, when it has one. When [`Life::attach`]
    /// returns `Err` of a cause, the response is that of the refusal that
    /// [`Refusal::stopped`](super::Refusal::stopped) gives for that cause.
    /// For a [`Reply::detached`], it is a response with status `200`, no header
    /// fields and an empty body, and the life of the reply and `body` are
    /// dropped; otherwise [`sent`] receives `body`, the body of `req`.
    pub(super) fn finish(self, req: &HttpRequest, body: RequestBody) -> HttpResponse {
        self.finish_with(req, PROBE_PERIOD, body)
    }

    /// [`Reply::finish`], with `period` as the period of the [`Probe`] of
    /// the body that [`sent`] gives.
    fn finish_with(self, req: &HttpRequest, period: Millis, body: RequestBody) -> HttpResponse {
        let Self {
            content,
            parts,
            life,
        } = self;
        let selectors = selected_by(&content);
        let (response, authorship, parts) = match content {
            Content::Page(body) => (body.into_response(), Authorship::Application, parts),
            Content::Inline(rendered) => {
                let (response, parts) = rendered.into_response();
                (response, Authorship::Application, Some(parts))
            }
            Content::ServerFn(output) => (output.into_response(), Authorship::Application, parts),
            Content::Stored(served) => {
                let authorship = if served.revalidates() {
                    Authorship::Revalidated
                } else {
                    Authorship::Stored
                };
                (served.into_response(), authorship, parts)
            }
            Content::Refused(refusal) => (refusal.response(req), Authorship::Refused, parts),
            Content::Detached => return HttpResponse::new(StatusCode::OK),
        };
        let (mut response, authorship, selectors) = resolve(
            response,
            authorship,
            selectors,
            parts.as_ref(),
            life.as_ref(),
            req,
        );
        if let Some(parts) = parts {
            apply(&mut response, parts, authorship);
        }
        for &selector in selectors {
            vary(response.headers_mut(), selector);
        }
        let response = match life {
            Some(life) => life
                .attach(response)
                .unwrap_or_else(|cause| super::Refusal::stopped(cause).response(req)),
            None => response,
        };
        sent(req, response, period, body)
    }
}

/// `response` as ntex sends it for `req`, whose body is `body`, through
/// [`contain`] at [`Exit::Reply`], whose [`Probe`] has `period`.
fn sent(
    req: &HttpRequest,
    response: HttpResponse,
    period: Millis,
    body: RequestBody,
) -> HttpResponse {
    let head_only = req.method() == Method::HEAD;
    contain(
        req.version(),
        req.io().cloned(),
        response,
        Exit::Reply {
            head_only,
            request: body,
        },
        period,
    )
}

/// Whether [`frame`] turns off chunked coding and sets the connection type
/// `Close` for the response to a request of `version` whose body, as
/// [`contain`] hands it out, has `size`, so that the close of the connection
/// ends that body: for `Version::HTTP_10` and `BodySize::Stream`.
///
/// A server must not send `Transfer-Encoding` in a response to a request
/// of HTTP/1.0 (RFC 9112, section 6.1), and without chunked coding only the
/// close of the connection delimits a body of unknown length (RFC 9112,
/// section 6.3).
fn delimited_by_close(version: Version, size: BodySize) -> bool {
    version == Version::HTTP_10 && size == BodySize::Stream
}

/// Leaves the framing of a response to a request of `version` whose body,
/// as [`contain`] hands it out, has `size` to the encoder of ntex: removes
/// the `Transfer-Encoding` and `Content-Length` lines from `head`, and, for
/// the size `BodySize::Stream`, sets the chunked coding of `head` from
/// `version` and the status of `head`:
///
/// - when [`delimited_by_close`] holds, it turns chunked coding off and sets
///   the connection type `Close`, whatever the status;
/// - otherwise, when the status is neither informational (`1xx`) nor one
///   for which [`forbids_content`] holds, it turns chunked coding on, also
///   when the head turned it off (`ResponseHead::no_chunking`);
/// - otherwise it leaves the chunked coding of `head` as it is.
///
/// For another size it leaves the chunked coding of `head` as it is. The
/// end of the connection after the response is left to ntex: a body layer of
/// the application can write after the end of the body that [`contain`]
/// hands out, or read that body to its end before the head is written.
///
/// The HTTP/1 encoder of ntex 3.12.3 does not take the version of the
/// request into account when it chooses chunked coding for a streamed body.
/// It writes the framing of a body from its size, and for a streamed body
/// that it does not chunk it also writes the `Transfer-Encoding` and
/// `Content-Length` lines of the head, so the head keeps none of them. It
/// writes nothing that ends such a body, so over a connection of HTTP/1.1
/// that stays open a client reads the next response as part of that body.
///
/// A response with an informational status, or with a status for which
/// [`forbids_content`] holds, has no content whose end chunks would mark
/// (RFC 9110, sections 15.2, 6.4.1, 15.3.6 and 15.4.5). For `101` with
/// chunked coding on, the HTTP/1 encoder of ntex 3.12.3 writes the line
/// `Transfer-Encoding: chunked`, which a server must not send in a
/// response with an informational status (RFC 9112, section 6.1), and
/// writes the bytes that follow the switch of protocols in chunks.
///
/// A client of HTTP/1.0 that asks to keep the connection on a request without a
/// body, and then sends its next request without a body before the end of the
/// body of the response, which the close of the connection delimits, reads the
/// answer of ntex 3.12.3 to that request right after the body.
fn frame(head: &mut ResponseHead, version: Version, size: BodySize) {
    head.headers.remove(header::TRANSFER_ENCODING);
    head.headers.remove(header::CONTENT_LENGTH);
    if size != BodySize::Stream {
        return;
    }
    if delimited_by_close(version, size) {
        head.no_chunking(true);
        head.set_connection_type(ConnectionType::Close);
    } else if !(head.status.is_informational() || forbids_content(head.status)) {
        head.no_chunking(false);
    }
}

/// Whether a response whose status is `status` has no content, whatever its
/// body: `204`, `205` and `304` (RFC 9110, sections 6.4.1, 15.3.6 and
/// 15.4.5).
pub(crate) fn forbids_content(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT | StatusCode::NOT_MODIFIED
    )
}

/// The body without content of a response whose status is `status` and
/// whose body has `size` (RFC 9110, sections 6.4.1, 8.6 and 15.3.6):
///
/// - `Body::Empty`, which ntex 3.12.3 sends with `Content-Length: 0`, for
///   `205`;
/// - `Body::None`, which ntex 3.12.3 sends without `Content-Length`, for
///   the other statuses for which [`forbids_content`] holds, `204` and
///   `304`;
/// - for another status, `Body::None` for the size `None` and `Body::Empty`
///   for the size `Empty`, and `None` for a size `Sized` or `Stream`.
///
/// The `Compress` middleware of ntex 3.12.3 hands `ResponseBody::Other`
/// of these two bodies on without an encoder.
fn without_content(status: StatusCode, size: BodySize) -> Option<Body> {
    match (status, size) {
        (StatusCode::RESET_CONTENT, _) => Some(Body::Empty),
        (status, _) if forbids_content(status) => Some(Body::None),
        (_, BodySize::None) => Some(Body::None),
        (_, BodySize::Empty) => Some(Body::Empty),
        (_, BodySize::Sized(_) | BodySize::Stream) => None,
    }
}

/// `response` for `req` as the service that `get_server_fn_service`
/// returns hands it out, through [`contain`] at [`Exit::Service`]: its body
/// inside [`Contained`], which yields the chunks of that body also for HEAD,
/// and its head framed by [`frame`].
pub(crate) fn terminating(req: &HttpRequest, response: HttpResponse) -> HttpResponse {
    contain(
        req.version(),
        req.io().cloned(),
        response,
        Exit::Service,
        PROBE_PERIOD,
    )
}

/// The exit through which [`contain`] hands out a response.
enum Exit {
    /// [`sent`], the exit of [`Reply::finish`], for a request whose method
    /// is HEAD when `head_only` and whose body is `request`.
    Reply {
        head_only: bool,
        request: RequestBody,
    },
    /// [`terminating`], the exit of the service that `get_server_fn_service`
    /// returns, which holds no body of a request.
    Service,
}

/// `response`, for a request of `version` over the connection `io`, as
/// `exit` hands it out: at [`Exit::Reply`], with the body of
/// [`without_content`] in place of its body, which is dropped without a
/// poll, when that function gives one; otherwise with its body inside
/// [`Contained`], given `io` as [`held`] gives it, `period` for its
/// [`Probe`], and, at [`Exit::Reply`], its `head_only` and its `request`.
/// At each exit its head is framed by [`frame`] for `version` and the size
/// of the body that this function hands out.
fn contain(
    version: Version,
    io: Option<IoRef>,
    response: HttpResponse,
    exit: Exit,
    period: Millis,
) -> HttpResponse {
    let io = held(version, io);
    let (head_only, request) = match exit {
        Exit::Reply { head_only, request } => (head_only, Some(request)),
        Exit::Service => (false, None),
    };
    response.map_body(|head, body| {
        let bodiless = match request {
            Some(_) => without_content(head.status, body.size()),
            None => None,
        };
        let body = match bodiless {
            Some(bodiless) => ResponseBody::Other(bodiless),
            None => contained(body, io, head_only, period, request),
        };
        frame(head, version, body.size());
        body
    })
}

/// `io` for a request of `version`: `io` for HTTP/1.0 and HTTP/1.1, and
/// else `None`.
fn held(version: Version, io: Option<IoRef>) -> Option<IoRef> {
    if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
        io
    } else {
        None
    }
}

/// The period of the [`Probe`] of the body of a response that a handler of
/// the adapter sends: the `period` that [`Reply::finish`] gives [`sent`] and
/// [`terminating`] gives [`contain`].
const PROBE_PERIOD: Millis = Millis(1_000);

/// `body` inside [`Contained`], whose [`Probe`] has `period` and which
/// holds `request`.
fn contained(
    body: ResponseBody<Body>,
    io: Option<IoRef>,
    head_only: bool,
    period: Millis,
    request: Option<RequestBody>,
) -> ResponseBody<Body> {
    ResponseBody::Body(Body::from_message(Contained {
        size: body.size(),
        body: Some(body),
        io,
        head_only,
        probe: Probe {
            period,
            timer: None,
        },
        request,
    }))
}

/// The body that [`contain`] hands out around the body of a response: at
/// [`Exit::Service`], and at [`Exit::Reply`] unless [`without_content`]
/// gives a body in its place. It reports the size of that body and yields
/// its chunks, except in two cases:
///
/// - At [`Exit::Reply`] for HEAD (`head_only`) it never polls that body.
///   The HTTP/1 dispatcher of ntex 3.12.3 writes no bytes of a body for
///   HEAD, but polls a sized or streamed body to its end.
/// - When that body fails and `io`, the connection of an HTTP/1 request, is
///   present, the connection is terminated before the error is returned.
///   The HTTP/1 dispatcher of ntex 3.12.3 (`poll_send_payload`) answers a
///   body error with `ctl_proto_err` after the head was written, which
///   would put a second response into the started one.
///
/// When that body ends, and at once for HEAD, it drops that body, then, at
/// [`Exit::Reply`], polls [`RequestBody::poll_discard`] of `request`, and
/// ends when that poll is ready with `Ok`; when it is ready with `Err`, the
/// connection `io`, when present, is terminated and the error is returned,
/// as for an error of that body. At [`Exit::Service`] it ends once that body
/// ends.
///
/// When that body answers a poll with `Pending` and `io` is present, the
/// waker of that poll is registered on the timer of `probe` by
/// [`Probe::arm`], so the task that polls the body is woken when that timer
/// elapses while the body waits. The HTTP/1 dispatcher of ntex 3.12.3
/// checks whether the connection is closed each time it is woken to send a
/// body, before it polls the body (`poll_send_payload`), and drops the body
/// when it is. The close of the connection does not wake it when the
/// handler returned the response at its first poll, when the response
/// written before the wait exceeds the high watermark of the write buffer
/// of the connection, or when `IoRef::notify_timeout` was called on the
/// connection before the close.
struct Contained {
    /// The body of the response, until it ends.
    body: Option<ResponseBody<Body>>,
    /// The size of the body of the response.
    size: BodySize,
    io: Option<IoRef>,
    head_only: bool,
    probe: Probe,
    /// The body of the request, at [`Exit::Reply`].
    request: Option<RequestBody>,
}

/// The timer on which [`Contained`] registers the waker of a poll that its
/// body answers with `Pending`.
struct Probe {
    period: Millis,
    /// The timer, from the first [`Probe::arm`] on.
    timer: Option<Sleep>,
}

impl Probe {
    /// Registers the waker of `cx` on the timer of this probe: on the timer
    /// as it is when it has not elapsed, and else on the timer set again to
    /// elapse `period` from now. The first call creates the timer, set to
    /// elapse `period` from then.
    fn arm(&mut self, cx: &mut Context<'_>) {
        let period = self.period;
        let timer = self.timer.get_or_insert_with(|| Sleep::new(period));
        if timer.poll_elapsed(cx).is_ready() {
            timer.reset(period);
            let _ = timer.poll_elapsed(cx);
        }
    }
}

impl MessageBody for Contained {
    fn size(&self) -> BodySize {
        self.size
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        if self.head_only {
            self.body = None;
        }
        if let Some(body) = &mut self.body {
            match body.poll_next_chunk(cx) {
                Poll::Ready(None) => {}
                Poll::Ready(Some(Err(error))) => {
                    if let Some(io) = &self.io {
                        io.terminate();
                    }
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Pending => {
                    if self.io.is_some() {
                        self.probe.arm(cx);
                    }
                    return Poll::Pending;
                }
                Poll::Ready(Some(Ok(chunk))) => return Poll::Ready(Some(Ok(chunk))),
            }
            self.body = None;
        }
        match &self.request {
            Some(request) => match request.poll_discard(cx) {
                Poll::Ready(Ok(())) => Poll::Ready(None),
                Poll::Ready(Err(stopped)) => {
                    if let Some(io) = self.io.as_ref() {
                        io.terminate();
                    }
                    Poll::Ready(Some(Err(Rc::new(stopped))))
                }
                Poll::Pending => Poll::Pending,
            },
            None => Poll::Ready(None),
        }
    }
}

/// The wait of [`RequestBody::poll_discard`] for the next piece of a body
/// on the routes of an application whose configuration holds no [`UnreadBodyIdle`].
const UNREAD_BODY_IDLE: Millis = Millis(5_000);

/// The wait of [`RequestBody::poll_discard`] for the next piece of a body,
/// in place of [`UNREAD_BODY_IDLE`], on the routes of an application that
/// registered it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UnreadBodyIdle(pub(crate) Millis);

/// The body of a request, of a [`Kind`]: [`RequestBody::reader`] hands out
/// its reader, and what [`RequestBody::poll_unread`] does with the body while
/// the handler works, and [`RequestBody::poll_discard`] once the handler
/// answered, their rustdoc gives by that [`Kind`].
#[derive(Clone)]
pub(crate) struct RequestBody(Kind);

/// What a [`RequestBody`] holds, by what [`RequestBody::new`] was given.
#[derive(Clone)]
enum Kind {
    /// The body of the request is `Payload::None`.
    None,
    /// A body of `Payload::H2`, or the body of a request whose head has the
    /// upgrade flag that [`carries_connection`] reads, until the reader
    /// takes it or [`RequestBody::poll_discard`] drops it.
    Passthrough(Rc<Cell<Option<Unbound<Payload>>>>),
    /// Any other body.
    Finite(Rc<Finite>),
}

/// A body of [`Kind::Finite`], which the reader of [`RequestBody::reader`]
/// and [`Finite::poll_drain`] read, never both at once.
struct Finite {
    /// The payload, `Payload::None` once it is dropped.
    payload: RefCell<Unbound<Payload>>,
    state: Cell<BodyState>,
    /// The bytes that the reader and `poll_drain` took from `payload`.
    received: Cell<usize>,
    /// The payload limit of server functions for the request.
    limit: usize,
    /// The wait of `poll_drain` for the next piece of the body.
    idle: Millis,
    /// The timer of that wait, from the first poll of `poll_drain` that
    /// found `payload` pending after the piece that it took last, or before
    /// it took any.
    timer: RefCell<Option<Sleep>>,
    /// The waker of the last poll of [`RequestBody::poll_unread`] that found
    /// the body in [`BodyState::Reading`], which the [`Reader`] wakes as its
    /// rustdoc gives.
    unread: RefCell<Option<Waker>>,
}

/// Where a body of [`Kind::Finite`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyState {
    /// No reader was handed out, and the body is not dropped.
    Unissued,
    /// The declared length of the body exceeds the limit: no reader is
    /// handed out, and the payload is kept, never polled, until
    /// [`Finite::poll_drain`] drops it or the last handle of the body is
    /// dropped.
    Oversized,
    /// The reader holds the body.
    Reading,
    /// The reader was dropped before it took the end of the body or an
    /// error of it.
    Released,
    /// The end of the body or an error of it was taken; the body is
    /// dropped.
    Ended,
    /// The read of the body stopped before its end: the body is dropped, as
    /// [`Finite::poll_drain`] says, or a poll of the payload panicked, as
    /// [`Finite::poll_drain`] and the [`Reader`] say.
    Exhausted,
}

/// Why [`RequestBody::poll_unread`] stopped the read of the body of a
/// request, as [`Finite::poll_drain`] gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyFailed {
    /// The payload yielded an error.
    Errored,
    /// The payload panicked.
    Panicked,
}

impl RequestBody {
    /// The body `payload` of `req`, under `limit`, the payload limit of
    /// server functions for `req`, with `idle` as the wait of
    /// [`Finite::poll_drain`] for the next piece:
    ///
    /// - [`Kind::None`] for `Payload::None`;
    /// - [`Kind::Passthrough`], with `payload` in an [`Unbound`], for
    ///   `Payload::H2`, and for another payload when [`carries_connection`]
    ///   holds for `req`;
    /// - otherwise [`Kind::Finite`], with `payload` in an [`Unbound`]: in
    ///   [`BodyState::Oversized`] when [`content_length_exceeds`] holds for
    ///   `req` and `limit`, and in [`BodyState::Unissued`] when it does not.
    ///
    /// It neither polls nor drops `payload`.
    pub(super) fn new(req: &HttpRequest, payload: Payload, limit: usize, idle: Millis) -> Self {
        let passthrough =
            |payload| Kind::Passthrough(Rc::new(Cell::new(Some(Unbound::new(payload)))));
        let kind = match payload {
            Payload::None => Kind::None,
            payload @ Payload::H2(_) => passthrough(payload),
            payload if carries_connection(req) => passthrough(payload),
            payload => {
                let state = if content_length_exceeds(req, limit) {
                    BodyState::Oversized
                } else {
                    BodyState::Unissued
                };
                Kind::Finite(Rc::new(Finite {
                    payload: RefCell::new(Unbound::new(payload)),
                    state: Cell::new(state),
                    received: Cell::new(0),
                    limit,
                    idle,
                    timer: RefCell::new(None),
                    unread: RefCell::new(None),
                }))
            }
        };
        Self(kind)
    }

    /// [`RequestBody::new`] for `payload`, the body of `req` to a route of
    /// the adapter: under the payload limit of server functions that the
    /// configuration of the application gives for `req`, with the wait of the
    /// [`UnreadBodyIdle`] of that configuration, or [`UNREAD_BODY_IDLE`]
    /// without one.
    pub(crate) fn of_route(req: &HttpRequest, payload: Payload) -> Self {
        let limit = crate::config::server_fn_config(req).payload_limit;
        let idle = req
            .app_value::<UnreadBodyIdle>()
            .map_or(UNREAD_BODY_IDLE, |idle| idle.0);
        Self::new(req, payload, limit, idle)
    }

    /// The reader of the body, handed out once: for [`Kind::Passthrough`],
    /// the payload as it is; for [`Kind::Finite`] in
    /// [`BodyState::Unissued`], which becomes [`BodyState::Reading`], a
    /// [`Reader`]; otherwise, and on a later call, `Payload::None`.
    pub(super) fn reader(&self) -> Payload {
        match &self.0 {
            Kind::None => Payload::None,
            Kind::Passthrough(payload) => payload.take().map_or(Payload::None, Unbound::into_inner),
            Kind::Finite(finite) => {
                if finite.state.get() != BodyState::Unissued {
                    return Payload::None;
                }
                finite.state.set(BodyState::Reading);
                Payload::Stream(Box::pin(Reader(Rc::clone(finite))))
            }
        }
    }

    /// Reads and drops the body while no reader holds it, for the time in
    /// which the handler works:
    ///
    /// - for [`Kind::None`] and [`Kind::Passthrough`], ready with `Ok`; it
    ///   leaves a payload of [`Kind::Passthrough`] as it is;
    /// - for [`Kind::Finite`] in [`BodyState::Reading`], pending, with the
    ///   waker of `cx` kept for the [`Reader`], which wakes it as its rustdoc
    ///   gives;
    /// - for [`Kind::Finite`] in [`BodyState::Ended`] or
    ///   [`BodyState::Exhausted`], ready with `Ok`;
    /// - for [`Kind::Finite`] in [`BodyState::Unissued`],
    ///   [`BodyState::Oversized`] or [`BodyState::Released`], what
    ///   [`Finite::poll_drain`] gives.
    ///
    /// When it is ready, it wakes the task of `cx`. The HTTP/1 dispatcher of
    /// ntex 3.12.3 returns `Pending` without a watch of the connection from
    /// the poll in which it finds the body of the request dropped
    /// (`poll_request_payload_inner`); a later poll, with no body left to it,
    /// watches the connection (`poll_request`).
    pub(super) fn poll_unread(&self, cx: &mut Context<'_>) -> Poll<Result<(), BodyFailed>> {
        let polled = match &self.0 {
            Kind::None | Kind::Passthrough(_) => Poll::Ready(Ok(())),
            Kind::Finite(finite) => match finite.state.get() {
                BodyState::Reading => {
                    *finite.unread.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
                BodyState::Ended | BodyState::Exhausted => Poll::Ready(Ok(())),
                BodyState::Unissued | BodyState::Oversized | BodyState::Released => {
                    finite.poll_drain(cx)
                }
            },
        };
        if polled.is_ready() {
            cx.waker().wake_by_ref();
        }
        polled
    }

    /// `work`, polled, in each poll, before [`RequestBody::poll_unread`] of
    /// this body, which that poll polls until it is ready: the output of
    /// `work` once `work` is ready; `Err` once `poll_unread` is ready with
    /// `Err` in a poll in which `work` was pending, with `work` dropped
    /// before its next poll.
    pub(super) async fn while_unread<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<T, BodyFailed> {
        let mut work = std::pin::pin!(work);
        let mut unread = true;
        std::future::poll_fn(|cx| {
            if let Poll::Ready(output) = work.as_mut().poll(cx) {
                return Poll::Ready(Ok(output));
            }
            if unread {
                match self.poll_unread(cx) {
                    Poll::Ready(Ok(())) => unread = false,
                    Poll::Ready(Err(failed)) => return Poll::Ready(Err(failed)),
                    Poll::Pending => {}
                }
            }
            Poll::Pending
        })
        .await
    }

    /// Reads and drops the body when no reader holds it, once the handler
    /// answered; ready when nothing is left to read:
    ///
    /// - for [`Kind::None`], ready with `Ok`;
    /// - for [`Kind::Passthrough`], it drops the payload that the reader did
    ///   not take, without a poll of it, by [`Unbound::end`], and is ready:
    ///   with `Ok`, and with [`Stopped::Panicked`] when the destructor of the
    ///   payload panicked, which is reported once, at [`Boundary::Handler`];
    /// - for [`Kind::Finite`] in [`BodyState::Reading`], [`BodyState::Ended`]
    ///   or [`BodyState::Exhausted`], ready with `Ok`;
    /// - for [`Kind::Finite`] in [`BodyState::Unissued`],
    ///   [`BodyState::Oversized`] or [`BodyState::Released`], ready once
    ///   [`Finite::poll_drain`] is: with
    ///   [`Stopped::Panicked`] when it gives [`BodyFailed::Panicked`], and
    ///   else with `Ok`.
    ///
    /// The rustdoc of
    /// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
    /// says when the routes of the adapter read the body.
    pub(super) fn poll_discard(&self, cx: &mut Context<'_>) -> Poll<Result<(), Stopped>> {
        match &self.0 {
            Kind::None => Poll::Ready(Ok(())),
            Kind::Passthrough(payload) => Poll::Ready(match payload.take().map(Unbound::end) {
                Some(Err(caught)) => Err(caught.stop(Boundary::Handler)),
                Some(Ok(())) | None => Ok(()),
            }),
            Kind::Finite(finite) => match finite.state.get() {
                BodyState::Reading | BodyState::Ended | BodyState::Exhausted => Poll::Ready(Ok(())),
                BodyState::Unissued | BodyState::Oversized | BodyState::Released => {
                    finite.poll_drain(cx).map(|drained| match drained {
                        Err(BodyFailed::Panicked) => Err(Stopped::Panicked),
                        Ok(()) | Err(BodyFailed::Errored) => Ok(()),
                    })
                }
            },
        }
    }

    /// [`RequestBody::poll_discard`] until it is ready.
    pub(super) async fn discard(&self) -> Result<(), Stopped> {
        std::future::poll_fn(|cx| self.poll_discard(cx)).await
    }
}

impl Finite {
    /// Polls the payload of a body that no reader holds, by
    /// [`Unbound::run`], and drops each piece that it yields, adding its
    /// bytes to those that the reader took; ready, in the state that
    /// [`Finite::take_in`] sets, once the first of these holds:
    ///
    /// - the body is in [`BodyState::Oversized`] ([`BodyState::Exhausted`]),
    ///   with `Ok`, before any poll of the payload;
    /// - the payload ended ([`BodyState::Ended`]), with `Ok`;
    /// - the payload yielded an error ([`BodyState::Ended`]), with
    ///   [`BodyFailed::Errored`];
    /// - the bytes taken exceed the limit, which they may already do before
    ///   the first poll ([`BodyState::Exhausted`]), with `Ok`;
    /// - the payload stayed pending for the wait for the next piece, from
    ///   the first poll that found it pending after the piece that this
    ///   function took last, or before it took any
    ///   ([`BodyState::Exhausted`]), with `Ok`;
    /// - a poll of the payload panicked ([`BodyState::Exhausted`]), with
    ///   [`BodyFailed::Panicked`].
    ///
    /// In the first five cases it drops the payload by [`Unbound::end`], and
    /// when the destructor of the payload panics, it is ready with
    /// [`BodyFailed::Panicked`] instead. Each panic of a poll or of that
    /// destructor is reported once, at [`Boundary::Handler`].
    fn poll_drain(&self, cx: &mut Context<'_>) -> Poll<Result<(), BodyFailed>> {
        loop {
            if self.state.get() == BodyState::Oversized || self.received.get() > self.limit {
                return Poll::Ready(self.end_in(BodyState::Exhausted, Ok(())));
            }
            let polled = self
                .payload
                .borrow_mut()
                .run(|payload| payload.poll_recv(cx));
            let polled = match polled {
                Ok(polled) => polled,
                Err(caught) => {
                    drop(self.take_in(BodyState::Exhausted));
                    return Poll::Ready(Err(panicked(caught)));
                }
            };
            match polled {
                Poll::Ready(Some(Ok(piece))) => {
                    self.received
                        .set(self.received.get().saturating_add(piece.len()));
                    *self.timer.borrow_mut() = None;
                }
                Poll::Ready(None) => {
                    return Poll::Ready(self.end_in(BodyState::Ended, Ok(())));
                }
                Poll::Ready(Some(Err(_))) => {
                    return Poll::Ready(self.end_in(BodyState::Ended, Err(BodyFailed::Errored)));
                }
                Poll::Pending => {
                    let elapsed = self
                        .timer
                        .borrow_mut()
                        .get_or_insert_with(|| Sleep::new(self.idle))
                        .poll_elapsed(cx)
                        .is_ready();
                    if elapsed {
                        return Poll::Ready(self.end_in(BodyState::Exhausted, Ok(())));
                    }
                    return Poll::Pending;
                }
            }
        }
    }

    /// Sets `state`, drops the timer, and takes the payload out, which it
    /// returns, leaving `Payload::None` in its place.
    fn take_in(&self, state: BodyState) -> Unbound<Payload> {
        self.state.set(state);
        let payload = self.payload.replace(Unbound::new(Payload::None));
        drop(self.timer.borrow_mut().take());
        payload
    }

    /// `outcome`, after [`Finite::take_in`] of `state` and [`Unbound::end`]
    /// of the payload; [`BodyFailed::Panicked`] when the destructor of the
    /// payload panicked, which is reported once, at [`Boundary::Handler`].
    fn end_in(&self, state: BodyState, outcome: Result<(), BodyFailed>) -> Result<(), BodyFailed> {
        match self.take_in(state).end() {
            Ok(()) => outcome,
            Err(caught) => Err(panicked(caught)),
        }
    }

    /// Wakes the waker that [`RequestBody::poll_unread`] kept, if any.
    fn wake_unread(&self) {
        if let Some(waker) = self.unread.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// Reports the panic of a payload of a [`RequestBody`] that `caught` holds
/// once, at [`Boundary::Handler`].
fn panicked(caught: Caught) -> BodyFailed {
    caught.stop(Boundary::Handler);
    BodyFailed::Panicked
}

/// The reader of a body of [`Kind::Finite`] that [`RequestBody::reader`]
/// hands out: it yields what the payload yields, from a poll of
/// [`Unbound::run`], adding the bytes of each piece to those taken, and,
/// once it yields the end of the payload or an error, sets
/// [`BodyState::Ended`] and drops the payload by [`Unbound::end`]. When that
/// poll panics, it sets [`BodyState::Exhausted`]. When that poll or that
/// destructor panics, the panic is then resumed in the poll of the reader.
/// Dropped in [`BodyState::Reading`], it sets [`BodyState::Released`]; the
/// payload stays with the body. Each time it takes the body out of
/// [`BodyState::Reading`], to [`BodyState::Released`], [`BodyState::Ended`]
/// or [`BodyState::Exhausted`], it wakes the waker that
/// [`RequestBody::poll_unread`] kept, before it resumes a panic.
struct Reader(Rc<Finite>);

impl Stream for Reader {
    type Item = Result<Bytes, PayloadError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let finite = &self.0;
        if finite.state.get() != BodyState::Reading {
            return Poll::Ready(None);
        }
        let polled = finite
            .payload
            .borrow_mut()
            .run(|payload| payload.poll_recv(cx));
        let polled = match polled {
            Ok(polled) => polled,
            Err(caught) => {
                drop(finite.take_in(BodyState::Exhausted));
                finite.wake_unread();
                caught.resume();
            }
        };
        match &polled {
            Poll::Ready(Some(Ok(piece))) => finite
                .received
                .set(finite.received.get().saturating_add(piece.len())),
            Poll::Ready(Some(Err(_)) | None) => {
                let ended = finite.take_in(BodyState::Ended).end();
                finite.wake_unread();
                if let Err(caught) = ended {
                    caught.resume();
                }
            }
            Poll::Pending => {}
        }
        polled
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if self.0.state.get() == BodyState::Reading {
            self.0.state.set(BodyState::Released);
            self.0.wake_unread();
        }
    }
}

#[cfg(test)]
#[path = "reply_specs.rs"]
mod specs;

#[cfg(test)]
#[path = "request_body_specs.rs"]
mod request_body_specs;
