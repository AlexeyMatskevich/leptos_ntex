//! What a handler of the adapter answers, [`Reply`], and the one place
//! where an answer becomes the response that ntex sends, [`Reply::finish`].

use super::{FieldClass, merge};
use crate::owner::Life;
use crate::response::{PageBody, ResponseParts};
use crate::server_fn::handlers::ChainOutput;
use crate::static_routes::RenderedError;
use ntex::{
    http::{
        Method, StatusCode, Version,
        body::{Body, BodySize, MessageBody, ResponseBody},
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
    /// A response whose status, header fields and body the handler built,
    /// with the fields of the application applied by the handler.
    Assembled(HttpResponse),
    /// A page that the application renders.
    Page(PageBody),
    /// A page that the application rendered with an error status, which is
    /// not published, with what the application set for it.
    Inline(RenderedError),
    /// What the chain of a server function returned.
    ServerFn(ChainOutput),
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
        /// returned. The file fallback also applies the fields to a file
        /// that it serves by this column.
        Application,
        /// The adapter, in place of the answer of the application.
        Refused,
    }
}

/// Whether a field of `class` that the application set through
/// `ResponseOptions` joins a response of `authorship`: the rule that the
/// section "Header fields" of the rustdoc of
/// [`ResponseOptions`](crate::ResponseOptions) states. The fields of
/// [`FieldRule::Protocol`](super::FieldRule::Protocol) that the application
/// set through `ResponseOptions` join no response.
fn applies(class: FieldClass, authorship: Authorship) -> bool {
    match (class, authorship) {
        (FieldClass::Content, Authorship::Application)
        | (FieldClass::Selection, Authorship::Application)
        | (FieldClass::Freshness, Authorship::Application)
        | (FieldClass::Application, Authorship::Application)
        | (FieldClass::Freshness, Authorship::Refused)
        | (FieldClass::Application, Authorship::Refused) => true,
        (FieldClass::Content, Authorship::Refused)
        | (FieldClass::Selection, Authorship::Refused) => false,
    }
}

/// Whether the status that the application set through `ResponseOptions`
/// replaces the status of a response of `authorship`.
fn takes_the_status(authorship: Authorship) -> bool {
    match authorship {
        Authorship::Application => true,
        Authorship::Refused => false,
    }
}

/// Applies `parts` to `response`, whose content `authorship` wrote: each
/// header field by [`merge`] where [`applies`] holds for its class, and the
/// status where [`takes_the_status`] holds.
pub(crate) fn apply(response: &mut HttpResponse, parts: ResponseParts, authorship: Authorship) {
    merge(response.headers_mut(), &parts.headers, |class| {
        applies(class, authorship)
    });
    if let Some(status) = parts.status
        && takes_the_status(authorship)
    {
        *response.status_mut() = status;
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

    /// The reply that sends `response` with the status, the header fields
    /// and the body that the handler gave it.
    pub(crate) fn assembled(response: HttpResponse) -> Self {
        Self::of(Content::Assembled(response), None)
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
    /// applied by [`apply`] for the [`Authorship`] of the content, and with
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
        let (mut response, authorship, parts) = match content {
            Content::Assembled(response) => (response, Authorship::Application, parts),
            Content::Page(body) => (body.into_response(), Authorship::Application, parts),
            Content::Inline(rendered) => {
                let (response, parts) = rendered.into_response();
                (response, Authorship::Application, Some(parts))
            }
            Content::ServerFn(output) => (output.into_response(), Authorship::Application, parts),
            Content::Refused(refusal) => (refusal.response(req), Authorship::Refused, parts),
            Content::Detached => return HttpResponse::new(StatusCode::OK),
        };
        if let Some(parts) = parts {
            apply(&mut response, parts, authorship);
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
