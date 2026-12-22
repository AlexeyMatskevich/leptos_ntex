//! HTTP/2 over the transport of `ntex::io::testing`: [`H2Peer`], a client of
//! ntex-h2 that sends a request, with its body when it has one, and reads
//! how its stream ends.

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
    util::{ByteString, Bytes},
};
use ntex_h2::{MessageKind, StreamEof, StreamError, client::SimpleClient, frame::Reason};

use super::{
    http::{Call, Head},
    runtime::{fail, settle, within},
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

/// How the stream of an [`Exchange`] ended for the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEnd {
    /// The headers of the response ended it.
    Head,
    /// A DATA frame of the response ended it.
    Data,
    /// The trailers of the response ended it.
    Trailers,
    /// The server reset it with `RST_STREAM` and this reason.
    Reset(Reason),
    /// Another error of the stream ended it, with its text.
    Failed(String),
    /// The connection failed, with the text of its error.
    Disconnected(String),
    /// The stream gave no further message and no end, as after a reset by
    /// the client itself.
    Closed,
}

/// What [`H2Peer::exchange`] observed of the stream of a call.
#[derive(Debug)]
pub struct Exchange {
    /// The status and the header lines of the response, as
    /// [`Streamed::head`] has them; `None` when the stream ended before
    /// them.
    pub head: Option<Head>,
    /// The bytes of the DATA frames of the response, joined.
    pub data: Vec<u8>,
    /// How the stream ended.
    pub end: StreamEnd,
    /// The chunks of the body of the call that were not sent: the one whose
    /// send the stream refused and those after it.
    pub unsent: usize,
}

impl H2Peer {
    /// A maker of peers that one HTTP/2 service of `app`, `HttpService::h2`,
    /// serves on the current runtime, each over a new transport whose server
    /// half carries `shared` as its configuration.
    pub fn connector<U, S>(shared: SharedCfg, app: U) -> impl Fn() -> Self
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
            let io = Io::new(server, shared.clone());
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

    /// Sends `call` on a new stream and reads that stream to its end, as the
    /// named step `the response` of `super::runtime::within`.
    ///
    /// The headers are the header lines of `call` as it has them; the stand
    /// adds no `content-length`. A call without chunks is sent as headers
    /// that end the stream. A call with chunks is sent as headers without
    /// that end, and then each chunk as DATA, the last one with
    /// `END_STREAM`; ntex-h2 sends nothing for an empty chunk that is not
    /// the last. Before each chunk the runtime settles, so the server has
    /// acted on what was sent before it. When the stream refuses a chunk,
    /// that chunk and the ones after it are counted in [`Exchange::unsent`]
    /// and the stand goes on to read.
    ///
    /// # Panics
    ///
    /// Fails the leaf through `super::runtime::fail` when the method of
    /// `call` or a header line is not one that HTTP/2 carries, and when the
    /// stream cannot be opened.
    pub async fn exchange(&self, call: &Call) -> Exchange {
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
            let (send, receive) = self
                .client
                .send(
                    method,
                    call.target.clone().into(),
                    headers,
                    call.body.is_empty(),
                )
                .await
                .unwrap_or_else(|error| fail(format!("the request was not sent: {error}")));
            let mut unsent = 0;
            for (index, chunk) in call.body.iter().enumerate() {
                if unsent == 0 {
                    settle().await;
                    let last = index + 1 == call.body.len();
                    if send
                        .send_payload(Bytes::copy_from_slice(chunk), last)
                        .await
                        .is_err()
                    {
                        unsent += 1;
                    }
                } else {
                    unsent += 1;
                }
            }
            let mut head = None;
            let mut data = Vec::new();
            let mut end = StreamEnd::Closed;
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
                            end = StreamEnd::Head;
                            break;
                        }
                    }
                    MessageKind::Data(bytes, _) => data.extend_from_slice(&bytes),
                    MessageKind::Eof(StreamEof::Data(bytes, _)) => {
                        data.extend_from_slice(&bytes);
                        end = StreamEnd::Data;
                        break;
                    }
                    MessageKind::Eof(StreamEof::Trailers(_)) => {
                        end = StreamEnd::Trailers;
                        break;
                    }
                    MessageKind::Eof(StreamEof::Error(error)) => {
                        end = match &*error {
                            StreamError::Reset(reason) => StreamEnd::Reset(*reason),
                            other => StreamEnd::Failed(other.to_string()),
                        };
                        break;
                    }
                    MessageKind::Disconnect(error) => {
                        end = StreamEnd::Disconnected(error.to_string());
                        break;
                    }
                }
            }
            drop(send);
            Exchange {
                head,
                data,
                end,
                unsent,
            }
        })
        .await
    }

    /// The response to `call`, which [`H2Peer::exchange`] sends and reads.
    ///
    /// # Panics
    ///
    /// Fails the leaf as [`H2Peer::exchange`] does, and when the stream ends
    /// before the headers of a response or otherwise than with those
    /// headers, a DATA frame or trailers.
    pub async fn response(&self, call: &Call) -> Streamed {
        let exchange = self.exchange(call).await;
        let ended_by_its_head = match exchange.end {
            StreamEnd::Head => true,
            StreamEnd::Data | StreamEnd::Trailers => false,
            other => fail(format!("the stream ended before its response: {other:?}")),
        };
        let head = exchange.head.unwrap_or_else(|| {
            fail("the stream ended before the headers of the response".to_owned())
        });
        Streamed {
            head,
            ended_by_its_head,
            data: exchange.data,
        }
    }
}
