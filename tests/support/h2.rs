//! HTTP/2 over the transport of `ntex::io::testing`: [`H2Peer`], a client of
//! ntex-h2 that sends a request without a body and reads its response.

use std::rc::Rc;

use ntex::{
    SharedCfg,
    error::IntoFailure,
    http::{
        HttpService, Method, Request, Response, ResponseError,
        header::{HeaderMap, HeaderName, HeaderValue},
    },
    io::{Io, IoBoxed, testing::IoTest},
    service::{IntoServiceFactory, Pipeline, ServiceFactory},
    util::ByteString,
};
use ntex_h2::{MessageKind, StreamEof, client::SimpleClient};

use super::{
    http::{Call, Head},
    runtime::{fail, within},
};

/// The `:authority` of the requests of an [`H2Peer`].
const AUTHORITY: &str = "example.test";

/// A client over the transport of `ntex::io::testing` whose other half an
/// HTTP/2 service of ntex drives on the current runtime. Neither half limits
/// what the other writes.
pub struct H2Peer {
    client: SimpleClient,
}

/// A response read by [`H2Peer::response`].
#[derive(Debug)]
pub struct Streamed {
    /// The status and the header lines; the reason is empty, as HTTP/2 has
    /// no reason phrase.
    pub head: Head,
    /// Whether the headers of the response ended its stream.
    pub ended_by_its_head: bool,
    /// The bytes of the DATA frames of the response, joined.
    pub data: Vec<u8>,
}

impl H2Peer {
    /// A maker of peers that one HTTP/2 service of `app`, `HttpService::h2`,
    /// serves on the current runtime, each over a new transport.
    pub fn connector<U, S>(app: U) -> impl Fn() -> Self
    where
        U: IntoServiceFactory<S, (), Request>,
        S: ServiceFactory<(), Request> + 'static,
        S::Error: ResponseError + 'static,
        S::InitError: IntoFailure,
        S::Res: Into<Response>,
    {
        let service = Rc::new(Pipeline::new((), HttpService::<_, Io, S::Error>::h2(app)));
        move || {
            let (client, server) = IoTest::create();
            client.remote_buffer_cap(usize::MAX);
            server.remote_buffer_cap(usize::MAX);
            let io = Io::new(server, SharedCfg::default());
            let service = Rc::clone(&service);
            ntex::rt::spawn(async move {
                let _ = service.call(io).await;
            });
            let client = IoBoxed::from(Io::new(client, SharedCfg::default()));
            Self {
                client: SimpleClient::new(client, false, ByteString::from_static(AUTHORITY)),
            }
        }
    }

    /// Sends `call`, its method, its target and its header lines, as a
    /// request whose headers end its stream, and reads its response to the
    /// end of its stream, as the named step `the response` of
    /// `super::runtime::within`.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when `call` has a body,
    /// when its method or a header line is not one that HTTP/2 carries, and
    /// when the stream or the connection fails before the response ends.
    pub async fn response(&self, call: &Call) -> Streamed {
        if !call.body.is_empty() {
            fail("the HTTP/2 stand sends requests without a body".to_owned());
        }
        let method = Method::from_bytes(call.method.as_bytes())
            .unwrap_or_else(|_| fail(format!("{} is not a method", call.method)));
        let mut headers = HeaderMap::new();
        for (name, value) in &call.headers {
            match (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_bytes(value),
            ) {
                (Ok(name), Ok(value)) => headers.append(name, value),
                _ => fail(format!(
                    "the header line {name} is not one that HTTP/2 carries"
                )),
            }
        }
        within("the response", async {
            let (_send, receive) = self
                .client
                .send(method, call.target.clone().into(), headers, true)
                .await
                .unwrap_or_else(|error| fail(format!("the request was not sent: {error}")));
            let mut head = None;
            let mut ended_by_its_head = false;
            let mut data = Vec::new();
            while let Some(message) = receive.recv().await {
                match message.kind {
                    MessageKind::Headers {
                        pseudo,
                        headers,
                        eof,
                    } => {
                        head = Some(Head {
                            status: pseudo.status.map_or(0, |status| status.as_u16()),
                            reason: String::new(),
                            headers: headers
                                .iter()
                                .map(|(name, value)| {
                                    (name.as_str().to_owned(), value.as_bytes().to_vec())
                                })
                                .collect(),
                        });
                        if eof {
                            ended_by_its_head = true;
                            break;
                        }
                    }
                    MessageKind::Data(bytes, _) => data.extend_from_slice(&bytes),
                    MessageKind::Eof(StreamEof::Data(bytes, _)) => {
                        data.extend_from_slice(&bytes);
                        break;
                    }
                    MessageKind::Eof(StreamEof::Trailers(_)) => break,
                    MessageKind::Eof(StreamEof::Error(error)) => {
                        fail(format!("the stream failed: {error}"))
                    }
                    MessageKind::Disconnect(error) => {
                        fail(format!("the connection failed: {error}"))
                    }
                }
            }
            let head = head.unwrap_or_else(|| {
                fail("the stream ended before the headers of the response".to_owned())
            });
            Streamed {
                head,
                ended_by_its_head,
                data,
            }
        })
        .await
    }
}
