//! What a handler of the adapter answers, [`Reply`], and the one place
//! where an answer becomes the response that ntex sends, [`Reply::finish`].

use super::{FieldClass, merge};
use crate::files::Served;
use crate::owner::Life;
use crate::response::{PageBody, ResponseParts};
use crate::server_fn::handlers::ChainOutput;
use crate::static_routes::RenderedError;
use ntex::{
    http::{
        Method, StatusCode, Version,
        body::{Body, BodySize, MessageBody, ResponseBody},
        header::{self, HeaderMap, HeaderName, HeaderValue},
    },
    io::IoRef,
    util::Bytes,
    web::{HttpRequest, HttpResponse},
};
use std::{
    error::Error,
    rc::Rc,
    task::{Context, Poll},
};

/// The answer of a handler of the adapter, before it is sent.
pub(crate) struct Reply {
    content: Content,
    /// What the application set through `ResponseOptions` for this answer,
    /// which [`Reply::finish`] applies by [`applies`].
    parts: Option<ResponseParts>,
    /// The life under whose root Owner the body is polled and destroyed.
    life: Option<Life>,
}

/// What a [`Reply`] sends, by who wrote it.
enum Content {
    /// A page that the application renders.
    Page(PageBody),
    /// A page that the application rendered with an error status, which is
    /// not published, with what the application set for it.
    Inline(RenderedError),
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
    /// Who wrote the content of a [`Reply`] that carries the fields that
    /// the application set: the column of [`applies`] that its fields are
    /// applied by.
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
    }
}

/// Whether the field `name`, of `class`, that the application set through
/// `ResponseOptions` joins a response of `authorship`: the rule that the
/// section "Header fields" of the rustdoc of
/// [`ResponseOptions`](crate::ResponseOptions) states. The fields of
/// [`FieldRule::Protocol`](super::FieldRule::Protocol) that the application
/// set through `ResponseOptions` join no response.
fn applies(name: &HeaderName, class: FieldClass, authorship: Authorship) -> bool {
    match (class, authorship) {
        (FieldClass::Content, Authorship::Application)
        | (FieldClass::Selection, Authorship::Application)
        | (FieldClass::Selection, Authorship::Stored)
        | (FieldClass::Freshness, Authorship::Application)
        | (FieldClass::Freshness, Authorship::Stored)
        | (FieldClass::Freshness, Authorship::Revalidated)
        | (FieldClass::Freshness, Authorship::Refused)
        | (FieldClass::Application, Authorship::Application)
        | (FieldClass::Application, Authorship::Stored)
        | (FieldClass::Application, Authorship::Revalidated)
        | (FieldClass::Application, Authorship::Refused) => true,
        (FieldClass::Selection, Authorship::Revalidated) => name != header::CONTENT_LANGUAGE,
        (FieldClass::Content, Authorship::Stored)
        | (FieldClass::Content, Authorship::Revalidated)
        | (FieldClass::Content, Authorship::Refused)
        | (FieldClass::Selection, Authorship::Refused) => false,
    }
}

/// Whether the status that the application set through `ResponseOptions`
/// replaces the status of a response of `authorship`.
fn takes_the_status(authorship: Authorship) -> bool {
    match authorship {
        Authorship::Application => true,
        Authorship::Stored | Authorship::Revalidated | Authorship::Refused => false,
    }
}

/// Applies `parts` to `response`, whose content `authorship` wrote: each
/// header field by [`merge`] where [`applies`] holds for it, and the
/// status where [`takes_the_status`] holds.
fn apply(response: &mut HttpResponse, parts: ResponseParts, authorship: Authorship) {
    merge(response.headers_mut(), &parts.headers, |name, class| {
        applies(name, class, authorship)
    });
    if let Some(status) = parts.status
        && takes_the_status(authorship)
    {
        *response.status_mut() = status;
    }
}

/// A header field of a request by which the content of a [`Reply`] was
/// selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selector {
    /// `Accept-Encoding`.
    AcceptEncoding,
}

impl Selector {
    /// The name of the field.
    fn name(self) -> &'static str {
        match self {
            Self::AcceptEncoding => "Accept-Encoding",
        }
    }
}

/// The fields of the request by which `content` was selected: of a stored
/// file, or of a refusal of the evaluation of one, that `Accept-Encoding`
/// selected among the files stored for its path, and of
/// [`Refusal::NotAcceptable`](super::Refusal::NotAcceptable),
/// `Accept-Encoding`; of other content, none.
fn selected_by(content: &Content) -> &'static [Selector] {
    let coding = match content {
        Content::Stored(served) => served.coding(),
        Content::Refused(super::Refusal::File { coding, .. }) => *coding,
        Content::Refused(super::Refusal::NotAcceptable) => return &[Selector::AcceptEncoding],
        Content::Page(_)
        | Content::Inline(_)
        | Content::ServerFn(_)
        | Content::Refused(_)
        | Content::Detached => return &[],
    };
    if coding.negotiated() {
        &[Selector::AcceptEncoding]
    } else {
        &[]
    }
}

/// Names `selector` in the `Vary` of `headers`, unless a line of `Vary`
/// there already names it, in any case, or is `*`.
fn vary(headers: &mut HeaderMap, selector: Selector) {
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
    pub(crate) fn inline(rendered: RenderedError) -> Self {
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

    /// This reply, with its body polled and destroyed under the root Owner
    /// of `life`, which the body keeps until it is dropped.
    pub(crate) fn owned_by(self, life: Life) -> Self {
        Self {
            life: Some(life),
            ..self
        }
    }

    /// The response that ntex sends for this reply to `req`, through
    /// [`sent`]: the response of the content, with the parts of the reply
    /// applied by [`apply`] for the [`Authorship`] of the content, with the
    /// fields of [`selected_by`] named in its `Vary` by [`vary`], and with
    /// its body run inside the life of the reply, when it has one. When
    /// [`Life::attach`] returns `Err`, the response is that of
    /// [`Refusal::ApplicationPanic`](super::Refusal::ApplicationPanic). For
    /// a [`Reply::detached`], it is a response with status `200`, no header
    /// fields and an empty body, and the life of the reply is dropped.
    pub(super) fn finish(self, req: &HttpRequest) -> HttpResponse {
        let Self {
            content,
            parts,
            life,
        } = self;
        let selectors = selected_by(&content);
        let (mut response, authorship, parts) = match content {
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
        if let Some(parts) = parts {
            apply(&mut response, parts, authorship);
        }
        for &selector in selectors {
            vary(response.headers_mut(), selector);
        }
        let response = match life {
            Some(life) => {
                life.attach(response)
                    .unwrap_or_else(|crate::owner::Stopped::Panicked| {
                        super::Refusal::ApplicationPanic.response(req)
                    })
            }
            None => response,
        };
        sent(req, response)
    }
}

/// `response` as ntex sends it for `req`: with its body inside
/// [`Contained`].
fn sent(req: &HttpRequest, response: HttpResponse) -> HttpResponse {
    contain(
        req.version(),
        req.io().cloned(),
        response,
        req.method() == Method::HEAD,
    )
}

/// `response` for `req` with its body inside [`Contained`], which yields
/// the chunks of that body also for HEAD.
pub(crate) fn terminating(req: &HttpRequest, response: HttpResponse) -> HttpResponse {
    contain(req.version(), req.io().cloned(), response, false)
}

/// `response` with its body inside [`Contained`], which holds `io` only
/// for HTTP/1.0 and HTTP/1.1.
fn contain(
    version: Version,
    io: Option<IoRef>,
    response: HttpResponse,
    head_only: bool,
) -> HttpResponse {
    let io = if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
        io
    } else {
        None
    };
    response.map_body(|_, body| {
        ResponseBody::Body(Body::from_message(Contained {
            body,
            io,
            head_only,
        }))
    })
}

/// The body that ntex sends for every reply, and for the response of the
/// service that `get_server_fn_service` returns ([`terminating`]), around
/// the body of its content. It reports the size of that body and yields its chunks, except
/// in two cases:
///
/// - For HEAD (`head_only`) it ends at once and never polls that body.
///   The HTTP/1 dispatcher of ntex 3.12.3 writes no bytes of a body for
///   HEAD, but polls a sized or streamed body to its end.
/// - When that body fails and `io`, the connection of an HTTP/1 request, is
///   present, the connection is terminated before the error is returned.
///   The HTTP/1 dispatcher of ntex 3.12.3 (`poll_send_payload`) answers a
///   body error with `ctl_proto_err` after the head was written, which
///   would put a second response into the started one.
struct Contained {
    body: ResponseBody<Body>,
    io: Option<IoRef>,
    head_only: bool,
}

impl MessageBody for Contained {
    fn size(&self) -> BodySize {
        self.body.size()
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        if self.head_only {
            return Poll::Ready(None);
        }
        let result = self.body.poll_next_chunk(cx);
        if matches!(result, Poll::Ready(Some(Err(_))))
            && let Some(io) = &self.io
        {
            io.terminate();
        }
        result
    }
}

#[cfg(test)]
#[path = "reply_specs.rs"]
mod specs;
