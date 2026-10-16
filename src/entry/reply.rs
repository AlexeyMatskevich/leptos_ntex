//! What a handler of the adapter answers, [`Reply`], and the one place
//! where an answer becomes the response that ntex sends, [`Reply::finish`].

use crate::owner::Life;
use ntex::{
    http::{
        Method, Version,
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
    /// The life under whose root Owner the body is polled and destroyed.
    life: Option<Life>,
}

/// What a [`Reply`] sends.
enum Content {
    /// A response whose status, header fields and body the handler built.
    Assembled(HttpResponse),
    /// The response of a refusal, which [`Reply::finish`] builds.
    Refused(super::Refusal),
}

impl Reply {
    /// The reply that sends `response` with the status, the header fields
    /// and the body that the handler gave it.
    pub(crate) fn assembled(response: HttpResponse) -> Self {
        Self {
            content: Content::Assembled(response),
            life: None,
        }
    }

    /// The reply that sends the response of `refusal`.
    pub(crate) fn refused(refusal: super::Refusal) -> Self {
        Self {
            content: Content::Refused(refusal),
            life: None,
        }
    }

    /// This reply, with its body polled and destroyed under the root Owner
    /// of `life`, which the body keeps until it is dropped.
    pub(crate) fn owned_by(self, life: Life) -> Self {
        Self {
            life: Some(life),
            ..self
        }
    }

    /// The status of the response that this reply sends, to change before
    /// it is sent; `None` for the reply of a refusal.
    pub(crate) fn status_mut(&mut self) -> Option<&mut ntex::http::StatusCode> {
        match &mut self.content {
            Content::Assembled(response) => Some(response.status_mut()),
            Content::Refused(_) => None,
        }
    }

    /// The response that ntex sends for this reply to `req`, through
    /// [`sent`]: the response of the content, whose body runs inside the
    /// life of the reply, when it has one. When [`Life::attach`] returns
    /// `Err`, the response is that of
    /// [`Refusal::ApplicationPanic`](super::Refusal::ApplicationPanic).
    pub(super) fn finish(self, req: &HttpRequest) -> HttpResponse {
        let response = match (self.content, self.life) {
            (Content::Assembled(response), Some(life)) => {
                life.attach(response)
                    .unwrap_or_else(|crate::owner::Stopped::Panicked| {
                        super::Refusal::ApplicationPanic.response(req)
                    })
            }
            (Content::Assembled(response), None) => response,
            (Content::Refused(refusal), _) => refusal.response(req),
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
