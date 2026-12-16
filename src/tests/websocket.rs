use super::{
    scope_probe::{Destroyed, ScopeProbe},
    *,
};
use crate::server_fn::websocket::ConnectionScope;
use crate::{NtexRequest, NtexServerResponse, handle_server_fns};
use lets_expect::*;
use ntex::web::{App as NtexApp, ws};
use ntex::ws::Item;
use server_fn::ServerFn;
use std::sync::{Arc, Mutex};

fn encoded(value: &str) -> Vec<u8> {
    let mut bytes = vec![0];
    bytes.extend(serde_json::to_vec(value).unwrap());
    bytes
}
fn binary(value: &str) -> ws::Message {
    ws::Message::Binary(encoded(value).into())
}
fn text(value: &str) -> ws::Message {
    ws::Message::Text(String::from_utf8(encoded(value)).unwrap().into())
}
fn first(bytes: Vec<u8>, is_text: bool) -> ws::Message {
    ws::Message::Continuation(if is_text {
        Item::FirstText(bytes.into())
    } else {
        Item::FirstBinary(bytes.into())
    })
}
fn last(bytes: Vec<u8>) -> ws::Message {
    ws::Message::Continuation(Item::Last(bytes.into()))
}
fn middle(bytes: Vec<u8>) -> ws::Message {
    ws::Message::Continuation(Item::Continue(bytes.into()))
}

fn one(a: ws::Message) -> Vec<ws::Message> {
    vec![a]
}
fn two(a: ws::Message, b: ws::Message) -> Vec<ws::Message> {
    vec![a, b]
}
fn three(a: ws::Message, b: ws::Message, c: ws::Message) -> Vec<ws::Message> {
    vec![a, b, c]
}

#[derive(Debug, PartialEq)]
enum Observation {
    Data(Result<String, String>),
    Pong(Vec<u8>),
    Close(Option<(u16, Option<String>)>),
    Other(String),
    /// The connection ended.
    Ended,
    /// No frame came within the step deadline.
    NoFrame,
}

impl Observation {
    /// Whether a client reads nothing after this observation.
    fn ends_the_reading(&self) -> bool {
        matches!(self, Self::Close(_) | Self::Ended | Self::NoFrame)
    }
}
fn observe(frame: ws::Frame) -> Observation {
    match frame {
        ws::Frame::Binary(bytes) => Observation::Data(if bytes.first() == Some(&0) {
            serde_json::from_slice(&bytes[1..]).map_err(|error| error.to_string())
        } else {
            Err(format!("missing success marker: {bytes:?}"))
        }),
        ws::Frame::Pong(bytes) => Observation::Pong(bytes.to_vec()),
        ws::Frame::Close(reason) => {
            Observation::Close(reason.map(|reason| (reason.code.into(), reason.description)))
        }
        other => Observation::Other(format!("{other:?}")),
    }
}
/// The frames of the server as the client of a leaf reads them. After the
/// first read that found no frame within the step deadline, every later read
/// answers [`Observation::NoFrame`] at once, so a leaf waits for a missing
/// frame once and stays inside its run.
struct Frames<E> {
    receiver: ntex::channel::mpsc::Receiver<Result<ws::Frame, E>>,
    silent: bool,
}

impl<E: std::fmt::Debug> Frames<E> {
    fn new(receiver: ntex::channel::mpsc::Receiver<Result<ws::Frame, E>>) -> Self {
        Self {
            receiver,
            silent: false,
        }
    }

    /// The next frame of the server, the end of the connection, or
    /// [`Observation::NoFrame`].
    async fn next(&mut self) -> Observation {
        if self.silent {
            return Observation::NoFrame;
        }
        match ntex::time::timeout(super::step_deadline(), self.receiver.recv()).await {
            Ok(Some(Ok(frame))) => observe(frame),
            Ok(Some(Err(error))) => Observation::Other(format!("{error:?}")),
            Ok(None) => Observation::Ended,
            Err(_) => {
                self.silent = true;
                Observation::NoFrame
            }
        }
    }

    /// Every later observation up to and including the first after which a
    /// client reads nothing: a Close of the server, the end of the
    /// connection or [`Observation::NoFrame`]. One step deadline covers the
    /// whole rest; once it passes, [`Observation::NoFrame`] is the last.
    async fn rest(mut self) -> Vec<Observation> {
        let mut read = Vec::new();
        let reading = async {
            loop {
                let observed = self.next().await;
                let ended = observed.ends_the_reading();
                read.push(observed);
                if ended {
                    break;
                }
            }
        };
        if ntex::time::timeout(super::step_deadline(), reading)
            .await
            .is_err()
        {
            read.push(Observation::NoFrame);
        }
        read
    }
}
async fn exchange(frames: Vec<ws::Message>, limit: usize) -> Observation {
    let server = support::wire::server(move |_: &()| async move {
        NtexApp::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(limit)),
            )
            .route("/api/{tail}*", handle_server_fns())
    });
    let connection = server.ws_at(EchoWebsocket::PATH).await.unwrap();
    let sink = connection.sink();
    let mut frames_of_the_server = Frames::new(connection.receiver());
    for frame in frames {
        sink.send(frame).await.unwrap();
    }
    let observed = frames_of_the_server.next().await;
    if !matches!(observed, Observation::Close(_)) {
        let _ = sink.send(ws::Message::Close(None)).await;
    }
    observed
}
fn echo(expected: impl Into<String>) -> impl Fn(&Observation) -> AssertionResult {
    equal(Observation::Data(Ok(expected.into())))
}
fn close_with(expected: u16) -> impl Fn(&Observation) -> AssertionResult {
    move |observed| {
        if matches!(observed, Observation::Close(Some((code, _))) if *code == expected) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected Close({expected}), got {observed:?}"
            )]))
        }
    }
}
async fn selected_protocol(
    configured: Option<&'static str>,
    offers: Vec<&'static str>,
) -> Option<String> {
    let server = support::wire::server(move |_: &()| async move {
        NtexApp::new()
            .with_config(
                ntex::web::WebAppConfig::new().set_value(crate::LeptosServerFnConfig {
                    ws_subprotocol: configured,
                    ..Default::default()
                }),
            )
            .route("/api/{tail}*", handle_server_fns())
    });
    let mut config = ntex::ws::WsClientConfig::new()
        .set_address(server.addr())
        .set_handshake_timeout(0);
    if !offers.is_empty() {
        config = config.set_protocols(offers).unwrap();
    }
    let client = ntex::ws::WsClient::new(
        server.url(EchoWebsocket::PATH),
        ntex::SharedCfg::new("protocol-spec").add(config),
    );
    let connection = support::runtime::within("the handshake of the client", client.connect())
        .await
        .unwrap();
    let selected = support::http::field(
        connection.response().headers(),
        ntex::http::header::SEC_WEBSOCKET_PROTOCOL,
    );
    connection
        .sink()
        .send(ws::Message::Close(None))
        .await
        .unwrap();
    selected
}

lets_expect! {
    expect(support::runtime::run(move || exchange(frames, 16))) as complete_message {
        let frames = one(binary("hello"));
        to deliver_binary { echo("hello") }
        when size_equals_limit { let frames = one(binary("aaaaaaaaaaaaa")); to deliver_inclusive_limit { echo("aaaaaaaaaaaaa") } }
        when size_exceeds_limit { let frames = one(ws::Message::Binary(vec![b'X';64].into())); to close_message_too_big { close_with(1009) } }
        when message_is_text {
            let frames = one(text("hello"));
            to deliver_text { echo("hello") }
            when size_equals_limit { let frames = one(text("aaaaaaaaaaaaa")); to deliver_inclusive_limit { echo("aaaaaaaaaaaaa") } }
            when size_exceeds_limit { let frames = one(ws::Message::Text("X".repeat(64).into())); to close_message_too_big { close_with(1009) } }
        }
    }
    expect(support::runtime::run(move || exchange(frames, 16))) as fragmented_message {
        let is_text = false;
        let frames = three(first(encoded("hello")[..3].to_vec(), is_text), middle(encoded("hello")[3..5].to_vec()), last(encoded("hello")[5..].to_vec()));
        to reassemble_binary { echo("hello") }
        when opening_fragment_equals_limit {
            let frames = two(first(encoded("aaaaaaaaaaaaa"), is_text), last(Vec::new()));
            to accept_empty_terminal_fragment { echo("aaaaaaaaaaaaa") }
        }
        when continuation_reaches_limit {
            let frames = three(first(encoded("aaaaaaaaaaaaa")[..8].to_vec(), is_text), middle(encoded("aaaaaaaaaaaaa")[8..].to_vec()), last(Vec::new()));
            to accept_inclusive_total { echo("aaaaaaaaaaaaa") }
        }
        when opening_fragment_exceeds_limit {
            let frames = one(first(vec![b'A';64], is_text));
            to close_message_too_big { close_with(1009) }
        }
        when continuation_exceeds_limit {
            let frames = two(first(vec![b'A';8], is_text), middle(vec![b'B';12]));
            to close_message_too_big { close_with(1009) }
        }
        when terminal_fragment_exceeds_limit {
            let frames = three(first(vec![b'A';8], is_text), middle(vec![b'B';4]), last(vec![b'C';8]));
            to close_message_too_big { close_with(1009) }
        }
        when message_is_text {
            let is_text = true;
            to reassemble_text { echo("hello") }
            when opening_fragment_equals_limit {
                let frames = two(first(encoded("aaaaaaaaaaaaa"), is_text), last(Vec::new()));
                to accept_empty_terminal_fragment { echo("aaaaaaaaaaaaa") }
            }
            when opening_fragment_exceeds_limit {
                let frames = one(first(vec![b'A';64], is_text));
                to close_message_too_big { close_with(1009) }
            }
            when continuation_reaches_limit {
                    let frames = three(first(encoded("aaaaaaaaaaaaa")[..8].to_vec(), is_text), middle(encoded("aaaaaaaaaaaaa")[8..].to_vec()), last(Vec::new()));
                to accept_inclusive_total { echo("aaaaaaaaaaaaa") }
            }
            when continuation_exceeds_limit {
                let frames = two(first(vec![b'A';8], is_text), middle(vec![b'B';12]));
                to close_message_too_big { close_with(1009) }
            }
            when terminal_fragment_exceeds_limit {
                let frames = three(first(vec![b'A';8], is_text), middle(vec![b'B';4]), last(vec![b'C';8]));
                to close_message_too_big { close_with(1009) }
            }
        }
    }
    expect(support::runtime::run(move || exchange(frames, 4))) as assembled_text_validity {
        let frames = two(first(vec![0, 34], true), last(vec![34]));
        to deliver_valid_text { echo("") }
        when text_is_invalid {
            let frames = two(first(vec![0xff], true), last(vec![0xfe]));
            to close_invalid_text { close_with(1007) }
            when total_also_exceeds_limit {
                let frames = two(first(vec![97,98], true), last(vec![0xff,0xfe,99,100]));
                to enforce_size_before_text_decoding { close_with(1009) }
            }
        }
    }
    expect(support::runtime::run(move || exchange(vec![ws::Message::Ping(ntex::util::Bytes::from_static("ping-data".as_bytes()))], 1024))) as ping_response {
        to preserve_pong_payload { equal(Observation::Pong("ping-data".as_bytes().to_vec())) }
    }
    expect(support::runtime::run(move || exchange(frames, 1024))) as client_close {
        let frames = one(ws::Message::Close(Some(ws::CloseReason { code: ws::CloseCode::Normal, description: Some("bye".into()) })));
        to echo_code_and_description { equal(Observation::Close(Some((1000,Some("bye".into()))))) }
        when code_is_one_that_only_a_client_sends {
            let frames = one(ws::Message::Close(Some(ws::CloseReason { code: ws::CloseCode::Extension, description: Some("bye".into()) })));
            to answer_with_1000_without_description { equal(Observation::Close(Some((1000,None)))) }
        }
    }
    expect(support::runtime::run(move || selected_protocol(configured, offers))) as subprotocol_selection {
        let configured = Some("graphql-ws");
        let offers = vec!["graphql-ws"];
        to select_matching_protocol { equal(Some("graphql-ws".to_owned())) }
        when matching_offer_is_not_first { let offers = vec!["other-ws","graphql-ws"]; to select_matching_protocol { equal(Some("graphql-ws".to_owned())) } }
        when offers_are_missing { let offers = Vec::new(); to select_no_protocol { equal(None) } }
        when offers_differ { let offers = vec!["other-ws"]; to select_no_protocol { equal(None) } }
        when configured_protocol_is_absent {
            let configured = None;
            to select_no_protocol { equal(None) }
            when offers_are_missing { let offers = Vec::new(); to select_no_protocol { equal(None) } }
        }
    }
}
/// The permits of `paced_echo_websocket`, one for each message it gives.
#[derive(Clone)]
struct Permits(Arc<Mutex<Option<futures::channel::mpsc::UnboundedReceiver<()>>>>);

#[server(
    name = PacedEchoWebsocket,
    prefix = "/api",
    endpoint = "paced_echo_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn paced_echo_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::StreamExt;

    let permits = use_context::<Permits>()
        .expect("permits provided")
        .0
        .lock()
        .unwrap()
        .take()
        .expect("one connection");
    let input: std::pin::Pin<
        Box<dyn futures::Stream<Item = Result<String, ServerFnError>> + Send>,
    > = input.into();
    Ok(input.zip(permits).map(|(item, ())| item).into())
}

#[server(
    name = FiniteEchoWebsocket,
    prefix = "/api",
    endpoint = "finite_echo_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn finite_echo_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::StreamExt;

    let input: std::pin::Pin<
        Box<dyn futures::Stream<Item = Result<String, ServerFnError>> + Send>,
    > = input.into();
    Ok(input.take(2).into())
}
// These exercise delivery with a small channel and a paced producer. The client
// drains network frames internally, so whole-chain bounds belong to flow_specs.
/// The echoes of `message-0` to `message-{count - 1}` in order, then the
/// Close without a code with which the server answers that of the client.
fn expected_sequence(count: usize) -> Vec<Observation> {
    (0..count)
        .map(|i| Observation::Data(Ok(format!("message-{i}"))))
        .chain([Observation::Close(None)])
        .collect()
}
async fn ordered_delivery(paced: bool) -> Vec<Observation> {
    let (permits, permitted) = futures::channel::mpsc::unbounded();
    let permitted = Permits(Arc::new(Mutex::new(Some(permitted))));
    let server = support::wire::server(move |_: &()| {
        let permitted = permitted.clone();
        async move {
            NtexApp::new()
                .with_config(
                    ntex::web::WebAppConfig::new()
                        .set_value(crate::LeptosServerFnConfig::new().with_ws_channel_buffer(1)),
                )
                .route(
                    "/api/{tail}*",
                    crate::handle_server_fns_with_context(move || {
                        provide_context(permitted.clone());
                    }),
                )
        }
    });
    let path = if paced {
        PacedEchoWebsocket::PATH
    } else {
        EchoWebsocket::PATH
    };
    let connection = server.ws_at(path).await.unwrap();
    let sink = connection.sink();
    let mut frames = Frames::new(connection.receiver());
    let count = if paced { 5 } else { 20 };
    for index in 0..count {
        sink.send(binary(&format!("message-{index}")))
            .await
            .unwrap();
    }
    // A paced function gives each message only after every message was sent
    // and the client read the one before it. After `count` frames the client
    // closes and reads the rest up to the Close of the server; the reads end
    // earlier at a Close, the end of the connection or a missing frame.
    let mut received = Vec::new();
    let mut ended = false;
    for _ in 0..count {
        if paced {
            let _ = permits.unbounded_send(());
        }
        let observed = frames.next().await;
        ended = observed.ends_the_reading();
        received.push(observed);
        if ended {
            break;
        }
    }
    if ended {
        let _ = sink.send(ws::Message::Close(None)).await;
    } else {
        sink.send(ws::Message::Close(None)).await.unwrap();
        received.extend(frames.rest().await);
    }
    received
}
async fn finite_output() -> Vec<Observation> {
    let server = support::wire::server(async |_: &()| {
        NtexApp::new().route("/api/{tail}*", handle_server_fns())
    });
    let connection = server.ws_at(FiniteEchoWebsocket::PATH).await.unwrap();
    let sink = connection.sink();
    let mut frames = Frames::new(connection.receiver());
    let mut received = Vec::new();
    for value in ["one", "two"] {
        sink.send(binary(value)).await.unwrap();
        received.push(frames.next().await);
    }
    received.push(frames.next().await);
    received
}
lets_expect! {
    expect(support::runtime::run(move || ordered_delivery(paced))) as ordered_delivery {
        let paced = false;
        to deliver_entire_burst { equal(expected_sequence(20)) }
        when producer_is_paced {
            let paced = true;
            to deliver_entire_sequence { equal(expected_sequence(5)) }
        }
    }
    expect(support::runtime::run(finite_output)) as output_completion {
        to close_after_final_message { equal(vec![Observation::Data(Ok("one".into())),Observation::Data(Ok("two".into())),Observation::Close(None)]) }
    }
}

// ---------------------------------------------------------------------------
// When a WebSocket server function runs, and what answers its handshake.
// ---------------------------------------------------------------------------

/// What the body of `shaped_websocket` does.
#[derive(Clone, Copy, Debug)]
enum Body {
    /// Returns the echo of its input after `n` suspensions, each a
    /// [`Suspension`].
    ReturnsAfter(usize),
    /// Returns an error.
    Fails,
    /// Waits at the gate of the fixture, then sets the line `x-app: body`
    /// through `ResponseOptions` and returns the echo of its input.
    SetsAFieldAfterItsGate,
    /// Sets the status `401` through `ResponseOptions` and returns a probed
    /// output.
    SetsAStatus,
    /// Calls `redirect("/elsewhere")` and returns the echo of its input.
    Redirects,
    /// Returns a probed output.
    ReturnsAProbedOutput,
    /// Holds the probe, announces that it waits, and never returns; after
    /// `resumed` suspensions.
    Waits { resumed: usize },
    /// Holds the probe, announces that it waits, and returns the echo of its
    /// input once its input yields a message or ends.
    WaitsForItsInput,
}

/// What the server-function middleware of `shaped_websocket` does with the
/// response of the function.
#[derive(Clone, Copy, Debug)]
enum Layer {
    Passes,
    /// Appends the line `x-app: layer`.
    SetsAField,
    /// Appends the line of the name and the value that it holds.
    SetsALine(&'static str, &'static str),
    /// Sets the status `403` on the response it got.
    SetsAStatus,
    /// Answers a response with status `500` with `200` and the body
    /// `recovered`.
    Recovers,
    /// Answers with a new response, `200` with the body `replaced`.
    Replaces,
    /// Announces that it waits, and never returns.
    WaitsAfterTheFunction,
    /// Polls the function only after one [`Suspension`] of its own.
    CallsTheFunctionAfterASuspension,
    /// After one [`Suspension`] of its own, announces that it waits, and
    /// polls the function from its first poll after the latch of the fixture
    /// is raised. Raising the latch wakes no task, so that poll is one that
    /// another event, such as bytes of the client, caused. Before that, it
    /// does with the ntex request and payload of its request what the
    /// [`Pair`] names.
    CallsTheFunctionOnceItsLatchIsRaised(Pair),
    /// Drops the future of the function before it polls it, holds the probe,
    /// announces that it waits, and never returns.
    DropsTheFunctionAndWaits,
    /// Once the function announces that it waits, drops the future of the
    /// function and answers with a new response, `408`.
    AnswersOnceTheFunctionWaits,
    /// Panics once the function has returned.
    PanicsAfterTheFunction,
}

/// What [`Layer::CallsTheFunctionOnceItsLatchIsRaised`] does with the ntex
/// request and payload of its request.
#[derive(Clone, Copy, Debug)]
enum Pair {
    /// Hands the function the request that it got.
    PassesTheRequest,
    /// Takes them with `NtexRequest::take` and hands the function an
    /// `NtexRequest` built from them again.
    BuildsTheRequestAgain,
    /// Takes them with `NtexRequest::take`, hands the function an
    /// `NtexRequest` of the ntex request with `Payload::None`, keeps the
    /// payload, and drops it in the poll in which it finds the latch raised,
    /// before it polls the function.
    KeepsThePayload,
}

/// Who runs the service of the function.
#[derive(Clone, Copy, Debug)]
enum Runner {
    /// The route of `handle_server_fns_with_context`.
    CatchAll,
    /// The route that `leptos_routes_with_context` registers for the path of
    /// the function.
    ByPath,
    /// A handler of the application that runs the service of
    /// `get_server_fn_service` and returns its response.
    OwnHandler,
    /// [`Runner::OwnHandler`] that drops the payload of the request and
    /// hands the service `Payload::None`.
    OwnHandlerWithoutThePayload,
    /// [`Runner::OwnHandler`] that polls the future of the service in a task
    /// that it spawns on its thread with `ntex::rt::spawn`, and returns the
    /// response of that task.
    SpawnedHandler,
}

/// One handshake to `shaped_websocket`.
#[derive(Clone, Copy, Debug)]
struct Case {
    body: Body,
    layer: Layer,
    runner: Runner,
    /// A header line that the context callback of the route sets through
    /// `ResponseOptions`.
    callback_field: Option<(&'static str, &'static str)>,
    /// Whether the application wraps its routes in an ntex middleware that
    /// adds the line `x-app: ntex` to the responses that lack it.
    ntex_middleware: bool,
    /// The `referer` of a handshake that carries `accept: text/html` with
    /// it, as a form of a page would; `None` for a handshake without both.
    html_referer: Option<&'static str>,
}

fn case(
    body: Body,
    layer: Layer,
    runner: Runner,
    callback_field: Option<(&'static str, &'static str)>,
    ntex_middleware: bool,
    html_referer: Option<&'static str>,
) -> Case {
    Case {
        body,
        layer,
        runner,
        callback_field,
        ntex_middleware,
        html_referer,
    }
}

/// What the route gives the function and its middleware through the
/// context: the case, the gate of [`Body::SetsAFieldAfterItsGate`], the
/// latch of [`Layer::CallsTheFunctionOnceItsLatchIsRaised`], the
/// acknowledgment of the probe, and the announcements of waits to the leaf
/// and of the first one to [`Layer::AnswersOnceTheFunctionWaits`].
#[derive(Clone)]
struct Fixture {
    case: Case,
    pass: Arc<Mutex<Option<support::gate::Pass>>>,
    latch: Arc<std::sync::atomic::AtomicBool>,
    /// Told of each poll in which [`Layer::CallsTheFunctionOnceItsLatchIsRaised`]
    /// finds the latch down.
    latch_polls: futures::channel::mpsc::UnboundedSender<()>,
    dropped: Arc<Mutex<Option<futures::channel::oneshot::Sender<Destroyed>>>>,
    waits: futures::channel::mpsc::UnboundedSender<()>,
    tells_the_layer: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
    heard_by_the_layer: Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
}

impl Fixture {
    /// A probe that acknowledges its drop with what its destructor found of
    /// this fixture in the context and of the scope it was made in.
    fn probe(&self) -> ScopeProbe {
        let sender = self.dropped.lock().unwrap().take();
        let dropped = Arc::clone(&self.dropped);
        ScopeProbe::of(
            move |seen: &Fixture| Arc::ptr_eq(&seen.dropped, &dropped),
            move |destroyed| {
                if let Some(sender) = sender {
                    let _ = sender.send(destroyed);
                }
            },
        )
    }

    /// An output that yields nothing and holds a [`ScopeProbe`].
    fn probed_output(&self) -> server_fn::BoxedStream<String, ServerFnError> {
        use futures::StreamExt;
        let probe = self.probe();
        futures::stream::pending::<Result<String, ServerFnError>>()
            .map(move |item| {
                let _ = &probe;
                item
            })
            .into()
    }

    fn announce_the_wait(&self) {
        let _ = self.waits.unbounded_send(());
        if let Some(tells) = self.tells_the_layer.lock().unwrap().take() {
            let _ = tells.send(());
        }
    }

    /// The fields of a fixture that tell [`Layer::AnswersOnceTheFunctionWaits`]
    /// of the announcement of a wait.
    #[allow(clippy::type_complexity)]
    fn told_to_the_layer() -> (
        Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
        Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
    ) {
        let (tells, heard) = futures::channel::oneshot::channel();
        (
            Arc::new(Mutex::new(Some(tells))),
            Arc::new(Mutex::new(Some(heard))),
        )
    }
}

/// One suspension: pending once, after it wakes its task, then ready.
#[derive(Default)]
struct Suspension(bool);

impl std::future::Future for Suspension {
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if self.0 {
            std::task::Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    }
}

const APPLICATION_FIELD: &str = "x-app";

struct Step;
struct Stepped(server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>);

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for Step {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, Stepped(inner))
    }
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for Stepped {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        let fixture = use_context::<Fixture>().expect("the route provides the fixture");
        let (req, kept) = match fixture.case.layer {
            Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::BuildsTheRequestAgain) => {
                (NtexRequest::from(req.take()), None)
            }
            Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::KeepsThePayload) => {
                let (request, payload) = req.take();
                let kept = crate::request::Affine::try_new(payload)
                    .expect("the request scope of the thread holds the payload");
                (
                    NtexRequest::from((request, ntex::http::Payload::None)),
                    Some(kept),
                )
            }
            _ => (req, None),
        };
        let answer = self.0.run(req);
        Box::pin(async move {
            if let Layer::AnswersOnceTheFunctionWaits = fixture.case.layer {
                let heard = fixture
                    .heard_by_the_layer
                    .lock()
                    .unwrap()
                    .take()
                    .expect("the fixture tells the layer of the wait");
                return match futures::future::select(answer, heard).await {
                    futures::future::Either::Left((response, _)) => response,
                    futures::future::Either::Right((_, answer)) => {
                        drop(answer);
                        NtexServerResponse::from(ntex::web::HttpResponse::RequestTimeout().build())
                    }
                };
            }
            match fixture.case.layer {
                Layer::CallsTheFunctionAfterASuspension => Suspension::default().await,
                Layer::CallsTheFunctionOnceItsLatchIsRaised(_) => {
                    Suspension::default().await;
                    fixture.announce_the_wait();
                    std::future::poll_fn(|_| {
                        if fixture.latch.load(std::sync::atomic::Ordering::SeqCst) {
                            std::task::Poll::Ready(())
                        } else {
                            let _ = fixture.latch_polls.unbounded_send(());
                            std::task::Poll::Pending
                        }
                    })
                    .await;
                    drop(kept);
                }
                Layer::DropsTheFunctionAndWaits => {
                    drop(answer);
                    let _probe = fixture.probe();
                    fixture.announce_the_wait();
                    return futures::future::pending().await;
                }
                _ => {}
            }
            let mut response = answer.await;
            match fixture.case.layer {
                Layer::Passes
                | Layer::CallsTheFunctionAfterASuspension
                | Layer::CallsTheFunctionOnceItsLatchIsRaised(_)
                | Layer::DropsTheFunctionAndWaits => {}
                Layer::SetsAField => {
                    response.with_mut(|native| {
                        native.headers_mut().append(
                            ntex::http::header::HeaderName::from_static(APPLICATION_FIELD),
                            ntex::http::header::HeaderValue::from_static("layer"),
                        )
                    });
                }
                Layer::SetsALine(name, value) => {
                    response.with_mut(|native| {
                        native.headers_mut().append(
                            ntex::http::header::HeaderName::from_static(name),
                            ntex::http::header::HeaderValue::from_static(value),
                        )
                    });
                }
                Layer::SetsAStatus => {
                    response.with_mut(|native| {
                        *native.status_mut() = ntex::http::StatusCode::FORBIDDEN;
                    });
                }
                Layer::Recovers => {
                    if response.with(ntex::web::HttpResponse::status)
                        == Ok(ntex::http::StatusCode::INTERNAL_SERVER_ERROR)
                    {
                        response = NtexServerResponse::from(
                            ntex::web::HttpResponse::Ok().body("recovered"),
                        );
                    }
                }
                Layer::Replaces => {
                    response =
                        NtexServerResponse::from(ntex::web::HttpResponse::Ok().body("replaced"));
                }
                Layer::WaitsAfterTheFunction => {
                    fixture.announce_the_wait();
                    futures::future::pending::<()>().await;
                }
                Layer::AnswersOnceTheFunctionWaits => {}
                // Resumed rather than raised, so the panic prints nothing
                // into the output of the leaf that a failed leaf reports.
                Layer::PanicsAfterTheFunction => {
                    std::panic::resume_unwind(Box::new("the layer panics after the function"))
                }
            }
            response
        })
    }
}

#[server(
    name = ShapedWebsocket,
    prefix = "/api",
    endpoint = "shaped_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
#[middleware(Step)]
async fn shaped_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    let fixture = use_context::<Fixture>().expect("the route provides the fixture");
    let options =
        || use_context::<crate::ResponseOptions>().expect("the route provides ResponseOptions");
    match fixture.case.body {
        Body::ReturnsAfter(suspensions) => {
            for _ in 0..suspensions {
                Suspension::default().await;
            }
            Ok(input)
        }
        Body::Fails => Err(ServerFnError::new("the body failed")),
        Body::SetsAFieldAfterItsGate => {
            let pass = fixture.pass.lock().unwrap().take();
            if let Some(pass) = pass {
                pass.through().await;
            }
            options().insert_header(
                ntex::http::header::HeaderName::from_static(APPLICATION_FIELD),
                ntex::http::header::HeaderValue::from_static("body"),
            );
            Ok(input)
        }
        Body::SetsAStatus => {
            options().set_status(ntex::http::StatusCode::UNAUTHORIZED);
            Ok(fixture.probed_output())
        }
        Body::Redirects => {
            crate::redirect("/elsewhere");
            Ok(input)
        }
        Body::ReturnsAProbedOutput => Ok(fixture.probed_output()),
        Body::Waits { resumed } => {
            for _ in 0..resumed {
                Suspension::default().await;
            }
            let _probe = fixture.probe();
            fixture.announce_the_wait();
            futures::future::pending::<()>().await;
            Ok(input)
        }
        Body::WaitsForItsInput => {
            use futures::StreamExt;
            let mut input = input;
            let _probe = fixture.probe();
            fixture.announce_the_wait();
            let _ = input.next().await;
            Ok(input)
        }
    }
}

/// The handler of an application that runs the service of a server function
/// itself, as `runner` names it, with the fixture in the context of an Owner
/// of its own.
async fn own_handler(
    runner: Runner,
    fixture: Fixture,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let mut service =
        crate::get_server_fn_service(req.path(), req.method()).expect("the function is registered");
    let payload = match runner {
        Runner::OwnHandler | Runner::SpawnedHandler => payload.into_inner(),
        Runner::OwnHandlerWithoutThePayload => {
            drop(payload);
            ntex::http::Payload::None
        }
        Runner::CatchAll | Runner::ByPath => {
            unreachable!("the routes of the adapter run the service themselves")
        }
    };
    let owner = Owner::new();
    owner.with(|| provide_context(fixture));
    let answer = owner.with(|| {
        leptos::reactive::computed::ScopedFuture::new(
            service.run(NtexRequest::from((req, payload))),
        )
    });
    let response = match runner {
        Runner::SpawnedHandler => ntex::rt::spawn(answer)
            .await
            .expect("the spawned task returns"),
        _ => answer.await,
    };
    response.take()
}

/// A transport over which a stand serves its application.
trait Serving {
    type Peer;

    /// Serves `app` with the HTTP/1 service of ntex, `HttpService::h1`, on
    /// the current runtime, over a new connection whose client the peer is.
    async fn serve<U, S>(app: U) -> Self::Peer
    where
        U: ntex::service::IntoServiceFactory<S, (), ntex::http::Request>,
        S: ntex::service::ServiceFactory<(), ntex::http::Request> + 'static,
        S::Error: ntex::http::ResponseError + 'static,
        S::InitError: ntex::error::IntoFailure,
        S::Res: Into<ntex::http::Response>;
}

/// The transport of `ntex::io::testing`, `support::wire::MemoryPeer`.
struct InMemory;

impl Serving for InMemory {
    type Peer = support::wire::MemoryPeer;

    async fn serve<U, S>(app: U) -> Self::Peer
    where
        U: ntex::service::IntoServiceFactory<S, (), ntex::http::Request>,
        S: ntex::service::ServiceFactory<(), ntex::http::Request> + 'static,
        S::Error: ntex::http::ResponseError + 'static,
        S::InitError: ntex::error::IntoFailure,
        S::Res: Into<ntex::http::Response>,
    {
        support::wire::MemoryPeer::serve(app).await
    }
}

/// A TCP connection over the loopback interface, which the server accepts
/// with `ntex::rt::from_tcp_stream`; `support::wire::TcpPeer` blocks the
/// thread that drives it, here the thread of the server.
struct OverTcp;

impl Serving for OverTcp {
    type Peer = support::wire::TcpPeer;

    async fn serve<U, S>(app: U) -> Self::Peer
    where
        U: ntex::service::IntoServiceFactory<S, (), ntex::http::Request>,
        S: ntex::service::ServiceFactory<(), ntex::http::Request> + 'static,
        S::Error: ntex::http::ResponseError + 'static,
        S::InitError: ntex::error::IntoFailure,
        S::Res: Into<ntex::http::Response>,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port binds");
        let peer = support::wire::TcpPeer::connect(
            listener
                .local_addr()
                .expect("a bound listener has an address"),
        );
        let (accepted, _) = listener.accept().expect("the listener accepts the peer");
        let io = ntex::rt::from_tcp_stream(accepted, ntex::SharedCfg::default())
            .expect("ntex takes the accepted stream");
        let service = ntex::service::Pipeline::new(
            (),
            ntex::http::HttpService::<_, ntex::io::Io, S::Error>::h1(app),
        );
        ntex::rt::spawn(async move {
            let _ = service.call(io).await;
        });
        peer
    }
}

/// A peer of the application that serves `shaped_websocket` for `case`
/// with `fixture` over the transport `T`, whose context callback sends to
/// `cleanups` when the context of its request is cleaned up.
async fn shaped_peer<T: Serving>(
    case: Case,
    fixture: Fixture,
    cleanups: futures::channel::mpsc::UnboundedSender<()>,
) -> T::Peer {
    use crate::LeptosRoutes;
    let context = {
        let fixture = fixture.clone();
        move || {
            provide_context(fixture.clone());
            if let Some((name, value)) = case.callback_field {
                use_context::<crate::ResponseOptions>()
                    .expect("the route provides ResponseOptions")
                    .insert_header(
                        ntex::http::header::HeaderName::from_static(name),
                        ntex::http::header::HeaderValue::from_static(value),
                    );
            }
            let cleanups = cleanups.clone();
            on_cleanup(move || {
                let _ = cleanups.unbounded_send(());
            });
        }
    };
    let mut middleware = ntex::web::middleware::DefaultHeaders::new();
    if case.ntex_middleware {
        middleware = middleware.header(APPLICATION_FIELD, "ntex");
    }
    let app = NtexApp::new().middleware(middleware);
    match case.runner {
        Runner::CatchAll => {
            T::serve(app.route(
                "/api/{tail}*",
                crate::handle_server_fns_with_context(context),
            ))
            .await
        }
        Runner::ByPath => {
            T::serve(app.leptos_routes_with_context(Vec::new(), context, || ())).await
        }
        runner @ (Runner::OwnHandler
        | Runner::OwnHandlerWithoutThePayload
        | Runner::SpawnedHandler) => {
            T::serve(app.route(
                "/api/{tail}*",
                ntex::web::get().to(
                    move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                        own_handler(runner, fixture.clone(), req, payload)
                    },
                ),
            ))
            .await
        }
    }
}

/// What a client sees of the answer to a handshake to `shaped_websocket`.
#[derive(Debug, PartialEq)]
struct Seen {
    status: u16,
    /// The header lines of the head other than `date`, by name, the lines of
    /// one name in their order.
    lines: Vec<(String, String)>,
    /// The body of an answer that is not `101`.
    body: Vec<u8>,
    /// The frames that answer one message of the client after a `101`
    /// whose function returned an echo.
    frames: Vec<support::ws::Frame>,
    /// For a function that returned a probed output or holds the probe while
    /// it waits for its input, and an answer that is not `101`: what the
    /// destructor of the probe found as the output or the function was
    /// dropped.
    output_dropped_in_its_context: Option<Destroyed>,
}

/// A message of a client of the echo: the success marker and a JSON string.
const ECHOED: &[u8] = b"\0\"hello\"";

/// The handshake of `case`, with the fixture that `case` needs.
fn handshake(case: Case) -> Seen {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, Version};
        let (mut gate, pass) = support::gate::gate();
        let (dropped, dropped_rx) = futures::channel::oneshot::channel();
        let (waits, _waits_rx) = futures::channel::mpsc::unbounded();
        let (tells_the_layer, heard_by_the_layer) = Fixture::told_to_the_layer();
        let (cleanups, _cleanups_rx) = futures::channel::mpsc::unbounded();
        let fixture = Fixture {
            case,
            pass: Arc::new(Mutex::new(Some(pass))),
            latch: Arc::default(),
            latch_polls: futures::channel::mpsc::unbounded().0,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits,
            tells_the_layer,
            heard_by_the_layer,
        };
        let mut peer = shaped_peer::<InMemory>(case, fixture, cleanups).await;
        let mut call = support::ws::handshake(ShapedWebsocket::PATH);
        if let Some(referer) = case.html_referer {
            call = call
                .header("accept", "text/html")
                .header("referer", referer);
        }
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        if matches!(case.body, Body::SetsAFieldAfterItsGate) {
            gate.reached("the body at its gate").await;
            gate.open();
        }
        let framed = peer.response(&call).await;
        let probed = matches!(
            case.body,
            Body::SetsAStatus | Body::ReturnsAProbedOutput | Body::WaitsForItsInput
        );
        let lines: Vec<(String, String)> = framed
            .head
            .fields()
            .into_iter()
            .filter(|(name, _)| name != "date")
            .collect();
        let status = framed.head.status;
        let (body, frames, output_dropped_in_its_context) = match (status, probed) {
            (101, true) => (Vec::new(), Vec::new(), None),
            (101, false) => {
                peer.send(&support::ws::client_frame(0x82, ECHOED));
                (Vec::new(), peer.frames(1).await, None)
            }
            (_, probed) => {
                let body = match framed.body {
                    support::wire::Body::Complete(body) => body,
                    support::wire::Body::Forbidden => Vec::new(),
                };
                let dropped = if probed {
                    Some(
                        support::runtime::within("the drop of the output", dropped_rx)
                            .await
                            .expect("the probe acknowledges its drop"),
                    )
                } else {
                    None
                };
                (body, Vec::new(), dropped)
            }
        };
        Seen {
            status,
            lines,
            body,
            frames,
            output_dropped_in_its_context,
        }
    })
}

/// What a function whose client left before its handshake was answered
/// leaves behind.
#[derive(Debug, PartialEq)]
struct Left {
    /// What the destructor of the probe found, once the runtime settled
    /// after the client left; `None` when the probe was not dropped by then.
    /// Over TCP, the drop is awaited up to the step deadline instead.
    dropped_in_its_context: Option<Destroyed>,
    /// How many times the context of the request was cleaned up by then.
    cleanups: usize,
    /// Whether the client received bytes of an answer from the
    /// announcement of the wait until the runtime settled after it left;
    /// over TCP, until the server ended the connection after the drop of
    /// the probe, and `false` for a client that no longer reads or a probe
    /// that was not dropped.
    answered: bool,
}

/// The transport of the connection of [`left`].
#[derive(Clone, Copy, Debug)]
enum Transport {
    /// [`InMemory`].
    Memory,
    /// [`OverTcp`].
    Tcp,
}

/// How the client of [`left`] leaves.
#[derive(Clone, Copy, Debug)]
enum Leaving {
    /// It ends its stream and still reads.
    EndsItsStream,
    /// It closes its socket: it ends its stream and reads no more.
    ClosesItsSocket,
    /// It resets the connection.
    ResetsTheConnection,
}

impl Leaving {
    async fn leave(self, peer: &support::wire::MemoryPeer) {
        match self {
            Self::EndsItsStream => peer.finish_writing().await,
            Self::ResetsTheConnection => peer.reset(),
            Self::ClosesItsSocket => {
                unreachable!("the client of the memory transport has no socket to close")
            }
        }
    }

    /// Leaves over `peer`, and returns it while it still reads.
    fn leave_over_tcp(self, mut peer: support::wire::TcpPeer) -> Option<support::wire::TcpPeer> {
        match self {
            Self::EndsItsStream => {
                peer.finish_writing();
                Some(peer)
            }
            Self::ClosesItsSocket => None,
            Self::ResetsTheConnection => {
                peer.reset();
                None
            }
        }
    }
}

/// What the request of [`left`] asks for.
#[derive(Clone, Copy, Debug)]
enum Asks {
    /// A WebSocket handshake, `support::ws::handshake`.
    AHandshake,
    /// That request with the line `upgrade: h2c` in place of
    /// `upgrade: websocket`, which ntex still flags as an upgrade.
    AnUpgradeWithoutAHandshake,
}

impl Asks {
    fn call(self) -> support::http::Call {
        let mut call = support::ws::handshake(ShapedWebsocket::PATH);
        if let Self::AnUpgradeWithoutAHandshake = self {
            for (name, value) in &mut call.headers {
                if name == "upgrade" {
                    *value = b"h2c".to_vec();
                }
            }
        }
        call
    }
}

/// The byte that the client of [`left`] sends once it raised the latch of
/// [`Layer::CallsTheFunctionOnceItsLatchIsRaised`].
const LATCHED_BYTE: &[u8] = b"x";

/// The request of `case` over `transport` that asks as `asks` names, whose
/// client leaves as `leaving` names once the function or its middleware
/// announces that it waits. For [`Layer::CallsTheFunctionOnceItsLatchIsRaised`],
/// the leaf then raises the latch, the client sends [`LATCHED_BYTE`], and the
/// client leaves once the function announces that it waits too.
///
/// Over memory, the client leaves once the runtime has settled with the
/// allowance of a read, and what is left is read once the runtime settled
/// again with that allowance, so that a probe that is never dropped is seen
/// as not dropped. Over TCP, the drop of the probe is awaited up to the step
/// deadline, the end of the connection for a client that still reads is then
/// a named step, and what is left is read once the runtime settled after
/// them.
fn left(case: Case, transport: Transport, leaving: Leaving, asks: Asks) -> Left {
    support::runtime::run(move || async move {
        use futures::StreamExt;
        use support::wire::{self, Framing, Version};
        let (_gate, pass) = support::gate::gate();
        let (dropped, mut dropped_rx) = futures::channel::oneshot::channel();
        let (waits, mut waits_rx) = futures::channel::mpsc::unbounded();
        let (tells_the_layer, heard_by_the_layer) = Fixture::told_to_the_layer();
        let (cleanups, mut cleaned) = futures::channel::mpsc::unbounded();
        let latch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fixture = Fixture {
            case,
            pass: Arc::new(Mutex::new(Some(pass))),
            latch: Arc::clone(&latch),
            latch_polls: futures::channel::mpsc::unbounded().0,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits,
            tells_the_layer,
            heard_by_the_layer,
        };
        let latched = matches!(case.layer, Layer::CallsTheFunctionOnceItsLatchIsRaised(_));
        let raise_the_latch = || latch.store(true, std::sync::atomic::Ordering::SeqCst);
        let request = wire::request(&asks.call(), Version::Http11, Framing::ContentLength);
        let announced = "the announcement of the wait";
        let called = "the announcement of the wait of the function that the latch let call";
        let (dropped_in_its_context, answered) = match transport {
            Transport::Memory => {
                let mut peer = shaped_peer::<InMemory>(case, fixture, cleanups).await;
                peer.send(&request);
                support::runtime::within(announced, waits_rx.next())
                    .await
                    .expect("the function announces its wait");
                if latched {
                    raise_the_latch();
                    peer.send(LATCHED_BYTE);
                    support::runtime::within(called, waits_rx.next())
                        .await
                        .expect("the function announces its wait");
                }
                let mut answered = !peer.written_while_settling().await.is_empty();
                leaving.leave(&peer).await;
                answered |= !peer.written_while_settling().await.is_empty();
                (dropped_rx.try_recv().ok().flatten(), answered)
            }
            Transport::Tcp => {
                let mut peer = shaped_peer::<OverTcp>(case, fixture, cleanups).await;
                peer.send(&request).expect("the server takes the request");
                support::runtime::within(announced, waits_rx.next())
                    .await
                    .expect("the function announces its wait");
                if latched {
                    raise_the_latch();
                    peer.send(LATCHED_BYTE).expect("the server takes the byte");
                    support::runtime::within(called, waits_rx.next())
                        .await
                        .expect("the function announces its wait");
                }
                let reading = leaving.leave_over_tcp(peer);
                let dropped = ntex::time::timeout(super::step_deadline(), dropped_rx)
                    .await
                    .ok()
                    .and_then(Result::ok);
                let answered = match reading.filter(|_| dropped.is_some()) {
                    Some(mut peer) => {
                        let (carried, carried_rx) = futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            let _ = carried.send(peer.read_to_end(Ok(())).head.is_some());
                        });
                        support::runtime::within("the end of the connection", carried_rx)
                            .await
                            .expect("the reader of the client reports what it read")
                    }
                    None => false,
                };
                support::runtime::settle().await;
                (dropped, answered)
            }
        };
        let mut cleanups = 0;
        while cleaned.try_recv().is_ok() {
            cleanups += 1;
        }
        Left {
            dropped_in_its_context,
            cleanups,
            answered,
        }
    })
}

/// The header lines of the `101` to `support::ws::handshake`, by name, the
/// lines of one name in their order.
fn handshake_lines() -> Vec<(String, String)> {
    vec![
        ("connection".to_owned(), "upgrade".to_owned()),
        (
            "sec-websocket-accept".to_owned(),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_owned(),
        ),
        ("upgrade".to_owned(), "websocket".to_owned()),
    ]
}

/// [`handshake_lines`] with `extra`, by name, the lines of one name in
/// their order.
fn handshake_lines_with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut lines = handshake_lines();
    lines.extend(
        extra
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    lines.sort_by(|(left, _), (right, _)| left.cmp(right));
    lines
}

/// The echo of [`ECHOED`] in one binary frame.
fn the_echo() -> Vec<support::ws::Frame> {
    vec![support::ws::Frame {
        fin: true,
        opcode: ntex::ws::OpCode::Binary,
        payload: ECHOED.to_vec(),
    }]
}

/// The body of the answer of [`Layer::Recovers`].
fn recovered() -> Vec<u8> {
    b"recovered".to_vec()
}

/// The body of the answer of [`Layer::Replaces`].
fn replaced() -> Vec<u8> {
    b"replaced".to_vec()
}

/// Whether `seen` has the line `name: value`.
fn have_line(name: &'static str, value: &'static str) -> impl Fn(&Seen) -> AssertionResult {
    move |seen| {
        if seen
            .lines
            .iter()
            .any(|(line, found)| line == name && found == value)
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected the line {name}: {value}, got {:?}",
                seen.lines
            )]))
        }
    }
}

lets_expect! {
    expect(handshake(case(body, layer, runner, callback_field, ntex_middleware, html_referer))) as websocket_function_handshake {
        let body = Body::ReturnsAfter(0);
        let layer = Layer::Passes;
        let runner = Runner::CatchAll;
        let callback_field: Option<(&'static str, &'static str)> = None;
        let ntex_middleware = false;
        let html_referer: Option<&'static str> = None;
        to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
        when the_body_suspends_before_returning {
            when once {
                let body = Body::ReturnsAfter(1);
                to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            }
            when twice {
                let body = Body::ReturnsAfter(2);
                to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            }
            when five_times {
                let body = Body::ReturnsAfter(5);
                to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            }
        }
        when the_function_is_registered_by_its_path {
            let runner = Runner::ByPath;
            let body = Body::ReturnsAfter(2);
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
        }
        when the_service_is_run_by_the_applications_own_handler {
            let runner = Runner::OwnHandler;
            let body = Body::ReturnsAfter(2);
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
        }
        when the_body_fails {
            let body = Body::Fails;
            to answers_the_handshake_with_the_function_error {
                have(status) equal(500),
                have_line("serverfnerror", "/api/shaped_websocket"),
                have(frames) equal(Vec::new()),
            }
            when a_layer_turns_the_error_into_a_success {
                let layer = Layer::Recovers;
                to answers_over_http_without_upgrading {
                    have(status) equal(200),
                    have(body) equal(recovered()),
                }
            }
        }
        when the_application_sets_a_response_field {
            when in_the_context_callback {
                let callback_field = Some((APPLICATION_FIELD, "callback"));
                to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[(APPLICATION_FIELD, "callback")])) }
                when the_function_is_registered_by_its_path {
                    let runner = Runner::ByPath;
                    to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[(APPLICATION_FIELD, "callback")])) }
                }
            }
            when in_the_function_body {
                let body = Body::SetsAFieldAfterItsGate;
                to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[(APPLICATION_FIELD, "body")])) }
            }
            when in_a_server_function_middleware {
                let layer = Layer::SetsAField;
                to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[(APPLICATION_FIELD, "layer")])) }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[(APPLICATION_FIELD, "layer")])) }
                }
            }
            when in_an_ntex_middleware {
                let ntex_middleware = true;
                to is_not_sent_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines()) }
            }
            when the_field_belongs_to_the_handshake {
                when it_is_upgrade {
                    let layer = Layer::SetsALine("upgrade", "h2c");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_connection {
                    let layer = Layer::SetsALine("connection", "close");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_keep_alive {
                    let layer = Layer::SetsALine("keep-alive", "timeout=5");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_proxy_connection {
                    let layer = Layer::SetsALine("proxy-connection", "keep-alive");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_te {
                    let layer = Layer::SetsALine("te", "trailers");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_trailer {
                    let layer = Layer::SetsALine("trailer", "expires");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_sec_websocket_accept {
                    let layer = Layer::SetsALine("sec-websocket-accept", "forged");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_sec_websocket_protocol {
                    let layer = Layer::SetsALine("sec-websocket-protocol", "chat");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_sec_websocket_extensions {
                    let layer = Layer::SetsALine("sec-websocket-extensions", "permessage-deflate");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_sec_websocket_version {
                    let layer = Layer::SetsALine("sec-websocket-version", "13");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_an_unknown_sec_websocket_field {
                    let layer = Layer::SetsALine("sec-websocket-x", "1");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_length {
                    let layer = Layer::SetsALine("content-length", "5");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                }
                when it_is_content_type {
                    let layer = Layer::SetsALine("content-type", "text/plain");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_encoding {
                    let layer = Layer::SetsALine("content-encoding", "gzip");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_range {
                    let layer = Layer::SetsALine("content-range", "bytes 0-4/5");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_accept_ranges {
                    let layer = Layer::SetsALine("accept-ranges", "bytes");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_etag {
                    let layer = Layer::SetsALine("etag", "\"tag\"");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_last_modified {
                    let layer = Layer::SetsALine("last-modified", "Wed, 21 Oct 2015 07:28:00 GMT");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_digest {
                    let layer = Layer::SetsALine("content-digest", "sha-256=:aGVsbG8=:");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_digest {
                    let layer = Layer::SetsALine("digest", "sha-256=aGVsbG8=");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_language {
                    let layer = Layer::SetsALine("content-language", "en");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_content_location {
                    let layer = Layer::SetsALine("content-location", "/elsewhere");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_repr_digest {
                    let layer = Layer::SetsALine("repr-digest", "sha-256=:aGVsbG8=:");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_transfer_encoding {
                    let layer = Layer::SetsALine("transfer-encoding", "chunked");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                }
                when it_is_content_disposition {
                    let layer = Layer::SetsALine("content-disposition", "attachment");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_an_unknown_content_field {
                    let layer = Layer::SetsALine("content-x-unknown", "1");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_cache_control {
                    let layer = Layer::SetsALine("cache-control", "no-store");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
                when it_is_expires {
                    let layer = Layer::SetsALine("expires", "Wed, 21 Oct 2015 07:28:00 GMT");
                    to keeps_the_handshake_fields { have(status) equal(101), have(lines) equal(handshake_lines()) }
                }
            }
            when the_field_frames_a_body {
                when it_is_set_through_response_options {
                    when it_is_transfer_encoding {
                        let callback_field = Some(("transfer-encoding", "chunked"));
                        to sends_the_101_without_framing_lines_and_echoes { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                    }
                    when it_is_content_length {
                        let callback_field = Some(("content-length", "5"));
                        to sends_the_101_without_framing_lines_and_echoes { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                    }
                }
                // Both from one source is not walked: the middleware of the
                // fixture sets one line.
                when a_middleware_sets_one_and_response_options_the_other {
                    when the_middleware_sets_transfer_encoding {
                        let layer = Layer::SetsALine("transfer-encoding", "chunked");
                        let callback_field = Some(("content-length", "5"));
                        to sends_the_101_without_framing_lines_and_echoes { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                    }
                    when the_middleware_sets_content_length {
                        let layer = Layer::SetsALine("content-length", "5");
                        let callback_field = Some(("transfer-encoding", "chunked"));
                        to sends_the_101_without_framing_lines_and_echoes { have(status) equal(101), have(lines) equal(handshake_lines()), have(frames) equal(the_echo()) }
                    }
                }
            }
            when the_field_is_a_content_security_policy {
                let layer = Layer::SetsALine("content-security-policy", "default-src 'self'");
                to sends_it_with_the_101 { have(status) equal(101), have(lines) equal(handshake_lines_with(&[("content-security-policy", "default-src 'self'")])) }
            }
        }
        when the_handshake_accepts_html_from_a_page_of_another_origin {
            let html_referer = Some("http://other.test/form");
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
        }
        when the_body_redirects {
            let body = Body::Redirects;
            to sends_the_redirect_fields_with_the_101 {
                have(status) equal(101),
                have(lines) equal(handshake_lines_with(&[("location", "/elsewhere"), ("serverfnredirect", ""), ("vary", "Accept")])),
            }
        }
        when the_application_answers_instead_of_upgrading {
            let body = Body::ReturnsAProbedOutput;
            when the_body_sets_a_status {
                let body = Body::SetsAStatus;
                to answers_with_that_status_and_drops_the_output { have(status) equal(401), have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)) }
                when the_function_is_registered_by_its_path {
                    let runner = Runner::ByPath;
                    to answers_with_that_status_and_drops_the_output { have(status) equal(401), have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)) }
                }
            }
            when a_middleware_sets_a_status_on_the_response {
                let layer = Layer::SetsAStatus;
                to answers_with_that_status_and_drops_the_output { have(status) equal(403), have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)) }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    let body = Body::ReturnsAfter(0);
                    to answers_with_that_status { have(status) equal(403), have(frames) equal(Vec::new()) }
                }
            }
            when a_middleware_replaces_the_response {
                let layer = Layer::Replaces;
                to answers_with_that_response_and_drops_the_output {
                    have(status) equal(200),
                    have(body) equal(replaced()),
                    have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)),
                }
                when the_handshake_accepts_html {
                    let html_referer = Some("http://example.test/form");
                    to answers_with_that_response_and_drops_the_output {
                        have(status) equal(200),
                        have(body) equal(replaced()),
                        have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)),
                    }
                }
            }
            when a_middleware_panics_after_the_function_returned {
                let layer = Layer::PanicsAfterTheFunction;
                to answers_with_500_and_drops_the_output { have(status) equal(500), have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)) }
            }
            when the_handshake_accepts_html {
                let html_referer = Some("http://example.test/form");
                to answers_with_a_redirect_to_the_form_and_drops_the_output {
                    have(status) equal(302),
                    have_line("location", "/form"),
                    have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)),
                }
            }
        }
        when the_body_waits_for_its_input {
            let body = Body::WaitsForItsInput;
            when a_middleware_drops_the_function_and_answers_once_it_waits {
                let layer = Layer::AnswersOnceTheFunctionWaits;
                to answers_with_that_response_and_drops_the_function_in_its_context {
                    have(status) equal(408),
                    have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)),
                }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to answers_with_that_response_and_drops_the_function_in_its_context {
                        have(status) equal(408),
                        have(output_dropped_in_its_context) equal(Some(Destroyed::IN_ITS_SCOPE)),
                    }
                }
            }
        }
    }
    expect(left(case(body, layer, runner, None, false, None), transport, leaving, asks)) as a_websocket_function_whose_client_leaves_before_the_answer {
        let layer = Layer::Passes;
        let runner = Runner::CatchAll;
        let transport = Transport::Memory;
        let leaving = Leaving::EndsItsStream;
        let asks = Asks::AHandshake;
        when the_body_waits_at_its_first_suspension {
            let body = Body::Waits { resumed: 0 };
            to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            when the_function_is_registered_by_its_path {
                let runner = Runner::ByPath;
                to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            }
            when the_client_resets_the_connection {
                let leaving = Leaving::ResetsTheConnection;
                to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            }
            when the_service_is_run_by_the_applications_own_handler {
                let runner = Runner::OwnHandler;
                to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                when the_client_resets_the_connection {
                    let leaving = Leaving::ResetsTheConnection;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
            }
            when the_applications_handler_drops_the_payload_before_the_service_runs {
                let runner = Runner::OwnHandlerWithoutThePayload;
                to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
            }
            when the_service_is_polled_in_a_task_that_the_applications_handler_spawns {
                let runner = Runner::SpawnedHandler;
                // The end of the stream of the client alone wakes no task
                // but the one of the connection.
                to keeps_the_body_that_waits { equal(Left { dropped_in_its_context: None, cleanups: 0, answered: false }) }
                when the_client_resets_the_connection {
                    let leaving = Leaving::ResetsTheConnection;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
            }
            // A client over memory has no socket to close.
            when the_connection_is_a_tcp_connection {
                let transport = Transport::Tcp;
                to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                when the_function_is_registered_by_its_path {
                    let runner = Runner::ByPath;
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                }
                when the_client_closes_its_socket {
                    let leaving = Leaving::ClosesItsSocket;
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                }
                when the_client_resets_the_connection {
                    let leaving = Leaving::ResetsTheConnection;
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                    when the_client_closes_its_socket {
                        let leaving = Leaving::ClosesItsSocket;
                        to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                    }
                    when the_client_resets_the_connection {
                        let leaving = Leaving::ResetsTheConnection;
                        to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                    }
                }
                when the_applications_handler_drops_the_payload_before_the_service_runs {
                    let runner = Runner::OwnHandlerWithoutThePayload;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
                // Only the reset is opened: a drop is awaited over TCP, and
                // the leaf over memory holds that the end of the stream keeps
                // the body.
                when the_service_is_polled_in_a_task_that_the_applications_handler_spawns {
                    let runner = Runner::SpawnedHandler;
                    let leaving = Leaving::ResetsTheConnection;
                    to drops_the_body_in_its_context_once_the_client_resets_the_connection { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
            }
        }
        when a_middleware_polls_the_function_after_a_suspension {
            let body = Body::Waits { resumed: 0 };
            let layer = Layer::CallsTheFunctionAfterASuspension;
            to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            when the_connection_is_a_tcp_connection {
                let transport = Transport::Tcp;
                to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
            }
        }
        when a_middleware_calls_the_function_in_a_poll_that_bytes_of_the_client_caused {
            let body = Body::Waits { resumed: 0 };
            let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::PassesTheRequest);
            // Only TCP is opened: the memory transport wakes the task of the
            // connection otherwise than a socket does.
            when the_connection_is_a_tcp_connection {
                let transport = Transport::Tcp;
                to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                when the_function_is_registered_by_its_path {
                    let runner = Runner::ByPath;
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
                when the_middleware_builds_the_request_again_from_its_parts {
                    let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::BuildsTheRequestAgain);
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                    when the_function_is_registered_by_its_path {
                        let runner = Runner::ByPath;
                        to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                    }
                    when the_service_is_run_by_the_applications_own_handler {
                        let runner = Runner::OwnHandler;
                        to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                    }
                }
                // The route by the path of the function hands the middleware
                // its request as the catch-all route does; it is opened for
                // the request built again only.
                when the_middleware_keeps_the_payload_and_drops_it_later {
                    let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::KeepsThePayload);
                    to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                    when the_service_is_run_by_the_applications_own_handler {
                        let runner = Runner::OwnHandler;
                        to drops_the_body_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                    }
                }
            }
        }
        when a_middleware_drops_the_function_and_waits {
            let body = Body::Waits { resumed: 0 };
            let layer = Layer::DropsTheFunctionAndWaits;
            to drops_the_middleware_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            when the_connection_is_a_tcp_connection {
                let transport = Transport::Tcp;
                to drops_the_middleware_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
                when the_service_is_run_by_the_applications_own_handler {
                    let runner = Runner::OwnHandler;
                    to drops_the_middleware_in_its_context { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 0, answered: false }) }
                }
            }
        }
        when the_body_waits_after_it_resumed_once {
            let body = Body::Waits { resumed: 1 };
            to drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
        }
        when the_body_waits_for_its_input {
            let body = Body::WaitsForItsInput;
            to answers_nothing_drops_the_body_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
        }
        when a_middleware_waits_after_the_function_returned {
            let body = Body::ReturnsAProbedOutput;
            let layer = Layer::WaitsAfterTheFunction;
            to drops_the_output_in_its_context_and_cleans_the_context_once { equal(Left { dropped_in_its_context: Some(Destroyed::IN_ITS_SCOPE), cleanups: 1, answered: false }) }
            // The function refuses the request, so only the middleware waits.
            // A reset of the connection is not opened here: the work is
            // dropped once ntex released the transport.
            when the_request_has_the_upgrade_flag_without_a_handshake {
                let asks = Asks::AnUpgradeWithoutAHandshake;
                to keeps_the_work_that_waits { equal(Left { dropped_in_its_context: None, cleanups: 0, answered: false }) }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What the function gets of the messages that its client sends before the
// `101`.
// ---------------------------------------------------------------------------

/// What the client of [`heard`] read after its handshake.
#[derive(Debug, PartialEq)]
struct Heard {
    /// The status of the answer to the handshake.
    status: u16,
    /// After a `101`, the payloads of the frames of the server up to the
    /// echo of the message `last`.
    echoed: Vec<Vec<u8>>,
}

/// The handshake to the echo of `shaped_websocket` over TCP, with `layer`,
/// a [`Layer::CallsTheFunctionOnceItsLatchIsRaised`], and `runner`. Once
/// the middleware announces that it waits, the client sends the message
/// `first`; once the middleware tells of the poll that it caused, the leaf
/// raises the latch and the client sends the message `second`; after a
/// `101`, the client sends the message `last`.
fn heard(layer: Layer, runner: Runner) -> Heard {
    support::runtime::run(move || async move {
        use futures::StreamExt;
        use support::wire::{self, Framing, Version};
        let (_gate, pass) = support::gate::gate();
        let (dropped, _dropped_rx) = futures::channel::oneshot::channel();
        let (waits, mut waits_rx) = futures::channel::mpsc::unbounded();
        let (latch_polls, mut latch_polls_rx) = futures::channel::mpsc::unbounded();
        let (tells_the_layer, heard_by_the_layer) = Fixture::told_to_the_layer();
        let (cleanups, _cleaned) = futures::channel::mpsc::unbounded();
        let latch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let case = case(Body::ReturnsAfter(0), layer, runner, None, false, None);
        let fixture = Fixture {
            case,
            pass: Arc::new(Mutex::new(Some(pass))),
            latch: Arc::clone(&latch),
            latch_polls,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits,
            tells_the_layer,
            heard_by_the_layer,
        };
        let call = support::ws::handshake(ShapedWebsocket::PATH);
        let mut peer = shaped_peer::<OverTcp>(case, fixture, cleanups).await;
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the server takes the request");
        support::runtime::within("the announcement of the wait", waits_rx.next())
            .await
            .expect("the middleware announces its wait");
        while latch_polls_rx.try_recv().is_ok() {}
        peer.send(&a_message("first"))
            .expect("the server takes the message");
        support::runtime::within("the poll that the message caused", latch_polls_rx.next())
            .await
            .expect("the middleware tells of its poll");
        latch.store(true, std::sync::atomic::Ordering::SeqCst);
        peer.send(&a_message("second"))
            .expect("the server takes the message");
        let (read, read_rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let status = peer.response(&call).head.status;
            let mut echoed = Vec::new();
            if status == 101 {
                let last = encoded("last");
                peer.send(&a_message("last"))
                    .expect("the server takes the message");
                while echoed.last() != Some(&last) {
                    echoed.extend(peer.frames(1).into_iter().map(|frame| frame.payload));
                }
            }
            let _ = read.send(Heard { status, echoed });
        });
        support::runtime::within("the echo of the message last", read_rx)
            .await
            .expect("the reader of the client reports what it read")
    })
}

lets_expect! {
    expect(heard(layer, runner)) as the_messages_that_a_client_sends_while_a_middleware_holds_its_handshake {
        let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::PassesTheRequest);
        let runner = Runner::CatchAll;
        // Only TCP is opened: the memory transport wakes the task of the
        // connection otherwise than a socket does. The route by the path of
        // the function hands the middleware its request as the catch-all
        // route does. More bytes than the read buffer of ntex holds are not
        // opened: ntex then stops reading the connection until the `101`.
        to reach_the_function_in_their_order {
            equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
        }
        when the_service_is_run_by_the_applications_own_handler {
            let runner = Runner::OwnHandler;
            to reach_the_function_in_their_order {
                equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
            }
        }
        when the_middleware_builds_the_request_again_from_its_parts {
            let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::BuildsTheRequestAgain);
            to reach_the_function_in_their_order {
                equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
            }
            when the_service_is_run_by_the_applications_own_handler {
                let runner = Runner::OwnHandler;
                to reach_the_function_in_their_order {
                    equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
                }
            }
        }
        when the_middleware_keeps_the_payload_and_drops_it_later {
            let layer = Layer::CallsTheFunctionOnceItsLatchIsRaised(Pair::KeepsThePayload);
            to reach_the_function_in_their_order {
                equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
            }
            when the_service_is_run_by_the_applications_own_handler {
                let runner = Runner::OwnHandler;
                to reach_the_function_in_their_order {
                    equal(Heard { status: 101, echoed: vec![encoded("first"), encoded("second"), encoded("last")] })
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// When a server-function middleware runs the service of another WebSocket
// server function.
// ---------------------------------------------------------------------------

/// How many services of other functions stand between the function that a
/// handshake addresses and the body that answers it.
#[derive(Clone, Copy, Debug)]
enum Depth {
    /// The handshake addresses `nested_echo`, whose body answers it.
    None,
    /// The handshake addresses `nesting_once`, whose middleware runs the
    /// service of `nested_echo`.
    Once,
    /// The handshake addresses `nesting_twice`, whose middleware runs the
    /// service of `nesting_once`.
    Twice,
}

impl Depth {
    /// The path of the function that the handshake addresses.
    fn path(self) -> &'static str {
        match self {
            Self::None => "/api/nested_echo",
            Self::Once => "/api/nesting_once",
            Self::Twice => "/api/nesting_twice",
        }
    }
}

/// What the middleware of the function that a handshake addresses does with
/// the response it got.
#[derive(Clone, Copy, Debug)]
enum Outermost {
    Passes,
    /// Sets the status `403` on the response it got.
    SetsAStatus,
    /// Announces that it waits once it got the response, and never returns.
    Waits,
}

/// What the route gives the functions and their middleware through the
/// context: what the outermost middleware does, the acknowledgment of the
/// drop of the output of `nested_echo` and the announcement of a wait.
#[derive(Clone)]
struct Nesting {
    outermost: Outermost,
    dropped: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
    waits: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
}

/// The middleware of a function at the path `own`: it runs the service of
/// the function at `next` in place of its own function when `next` is
/// given, and applies [`Nesting::outermost`] to the response when the
/// request addresses `own`.
struct Delegates {
    own: &'static str,
    next: Option<&'static str>,
}

struct Delegating {
    own: &'static str,
    next: Option<&'static str>,
    function: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
}

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for Delegates {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(
            inner.ser,
            Delegating {
                own: self.own,
                next: self.next,
                function: inner,
            },
        )
    }
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for Delegating {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        let addressed = req
            .head()
            .expect("the request is read on its thread")
            .path()
            == self.own;
        let answer = match self.next {
            Some(next) => crate::get_server_fn_service(next, &ntex::http::Method::GET)
                .expect("the next function is registered")
                .run(req),
            None => self.function.run(req),
        };
        Box::pin(async move {
            let mut response = answer.await;
            let nesting = use_context::<Nesting>().expect("the route provides the nesting");
            match (addressed, nesting.outermost) {
                (true, Outermost::SetsAStatus) => {
                    response.with_mut(|native| {
                        *native.status_mut() = ntex::http::StatusCode::FORBIDDEN;
                    });
                }
                (true, Outermost::Waits) => {
                    if let Some(waits) = nesting.waits.lock().unwrap().take() {
                        let _ = waits.send(());
                    }
                    futures::future::pending::<()>().await;
                }
                (true, Outermost::Passes) | (false, _) => {}
            }
            response
        })
    }
}

/// A value that sends to its sender when it is dropped.
struct DropProbe(Option<futures::channel::oneshot::Sender<()>>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

#[server(
    name = NestedEcho,
    prefix = "/api",
    endpoint = "nested_echo",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
#[middleware(Delegates { own: "/api/nested_echo", next: None })]
async fn nested_echo(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::StreamExt;
    let nesting = use_context::<Nesting>().expect("the route provides the nesting");
    let probe = DropProbe(nesting.dropped.lock().unwrap().take());
    let input: std::pin::Pin<Box<dyn futures::Stream<Item = _> + Send>> = input.into();
    Ok(input
        .map(move |item| {
            let _ = &probe;
            item
        })
        .into())
}

#[server(
    name = NestingOnce,
    prefix = "/api",
    endpoint = "nesting_once",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
#[middleware(Delegates { own: "/api/nesting_once", next: Some("/api/nested_echo") })]
async fn nesting_once(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    Ok(input)
}

#[server(
    name = NestingTwice,
    prefix = "/api",
    endpoint = "nesting_twice",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
#[middleware(Delegates { own: "/api/nesting_twice", next: Some("/api/nesting_once") })]
async fn nesting_twice(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    Ok(input)
}

/// Who answers a handshake to one of the nesting functions.
#[derive(Clone, Copy, Debug)]
enum Answerer {
    /// The route of `handle_server_fns_with_context`.
    CatchAll,
    /// A handler of the application that runs the service of the addressed
    /// function, and then, on a clone of the request, the service of
    /// `nested_echo`, whose response it returns.
    OwnHandlerThatRunsAnotherServiceAfterwards,
}

/// The handler of [`Answerer::OwnHandlerThatRunsAnotherServiceAfterwards`].
async fn rerunning_handler(
    nesting: Nesting,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let owner = Owner::new();
    owner.with(|| provide_context(nesting));
    let run = |path: &str, request: NtexRequest| {
        let mut service = crate::get_server_fn_service(path, &ntex::http::Method::GET)
            .expect("the function is registered");
        owner.with(|| leptos::reactive::computed::ScopedFuture::new(service.run(request)))
    };
    let first = run(
        req.path(),
        NtexRequest::from((req.clone(), payload.into_inner())),
    )
    .await;
    drop(first);
    run(
        Depth::None.path(),
        NtexRequest::from((req, ntex::http::Payload::None)),
    )
    .await
    .take()
}

/// What a client sees of the answer to a handshake to a nesting function.
#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    /// The frames that answer one message of the client after a `101`.
    frames: Vec<support::ws::Frame>,
    /// For an answer that is not `101`: whether the output of `nested_echo`
    /// was dropped.
    output_dropped: Option<bool>,
}

/// The handshake to the function at `depth`, answered by `answerer`, whose
/// outermost middleware does `outermost`.
fn nested_handshake(depth: Depth, outermost: Outermost, answerer: Answerer) -> Answer {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let (dropped, dropped_rx) = futures::channel::oneshot::channel();
        let nesting = Nesting {
            outermost,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits: Arc::new(Mutex::new(None)),
        };
        let app = NtexApp::new();
        let mut peer = match answerer {
            Answerer::CatchAll => {
                MemoryPeer::serve(app.route(
                    "/api/{tail}*",
                    crate::handle_server_fns_with_context(move || {
                        provide_context(nesting.clone());
                    }),
                ))
                .await
            }
            Answerer::OwnHandlerThatRunsAnotherServiceAfterwards => {
                MemoryPeer::serve(app.route(
                    "/api/{tail}*",
                    ntex::web::get().to(
                        move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                            rerunning_handler(nesting.clone(), req, payload)
                        },
                    ),
                ))
                .await
            }
        };
        let call = support::ws::handshake(depth.path());
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let framed = peer.response(&call).await;
        let status = framed.head.status;
        if status == 101 {
            peer.send(&support::ws::client_frame(0x82, ECHOED));
            Answer {
                status,
                frames: peer.frames(1).await,
                output_dropped: None,
            }
        } else {
            let dropped = support::runtime::within("the drop of the output", dropped_rx)
                .await
                .is_ok();
            Answer {
                status,
                frames: Vec::new(),
                output_dropped: Some(dropped),
            }
        }
    })
}

/// What a function whose client left before its handshake was answered
/// leaves behind when it was run through the services of other functions.
#[derive(Debug, PartialEq)]
struct NestedLeft {
    /// Whether the output of `nested_echo` was dropped once the runtime
    /// settled after the client left.
    output_dropped: bool,
    /// Whether the client received bytes of an answer from the
    /// announcement of the wait until the runtime settled after it left.
    answered: bool,
}

/// The handshake to the function at `depth`, answered by the route of
/// `handle_server_fns_with_context`, whose client ends its stream once the
/// outermost middleware announces that it waits after it got its response
/// and the runtime has settled with the allowance of a read.
fn nested_left(depth: Depth) -> NestedLeft {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let (dropped, dropped_rx) = futures::channel::oneshot::channel();
        let (waits, waits_rx) = futures::channel::oneshot::channel();
        let nesting = Nesting {
            outermost: Outermost::Waits,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits: Arc::new(Mutex::new(Some(waits))),
        };
        let mut peer = MemoryPeer::serve(NtexApp::new().route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(move || {
                provide_context(nesting.clone());
            }),
        ))
        .await;
        let call = support::ws::handshake(depth.path());
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        support::runtime::within("the announcement of the wait", waits_rx)
            .await
            .expect("the outermost middleware announces its wait");
        let mut answered = !peer.written_while_settling().await.is_empty();
        peer.finish_writing().await;
        answered |= !peer.written_while_settling().await.is_empty();
        let mut dropped_rx = dropped_rx;
        NestedLeft {
            output_dropped: matches!(dropped_rx.try_recv(), Ok(Some(()))),
            answered,
        }
    })
}

lets_expect! {
    expect(nested_handshake(depth, outermost, answerer)) as websocket_function_handshake_through_the_services_of_other_functions {
        let outermost = Outermost::Passes;
        let answerer = Answerer::CatchAll;
        when the_addressed_function_answers_with_its_own_body {
            let depth = Depth::None;
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            when its_middleware_sets_a_status {
                let outermost = Outermost::SetsAStatus;
                to answers_with_that_status_and_drops_the_output { have(status) equal(403), have(output_dropped) equal(Some(true)) }
            }
        }
        when its_middleware_runs_the_service_of_another_function {
            let depth = Depth::Once;
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            when that_middleware_sets_a_status_after_the_other_service_returned {
                let outermost = Outermost::SetsAStatus;
                to answers_with_that_status_and_drops_the_output { have(status) equal(403), have(output_dropped) equal(Some(true)) }
                when the_application_runs_another_service_of_the_request_afterwards {
                    let answerer = Answerer::OwnHandlerThatRunsAnotherServiceAfterwards;
                    to switches_protocols_with_that_service { have(status) equal(101), have(frames) equal(the_echo()) }
                }
            }
        }
        when that_other_function_runs_the_service_of_a_third_function {
            let depth = Depth::Twice;
            to switches_protocols_and_echoes { have(status) equal(101), have(frames) equal(the_echo()) }
            when the_outermost_middleware_sets_a_status_after_the_other_service_returned {
                let outermost = Outermost::SetsAStatus;
                to answers_with_that_status_and_drops_the_output { have(status) equal(403), have(output_dropped) equal(Some(true)) }
            }
        }
    }
    expect(nested_left(depth)) as a_websocket_function_whose_client_leaves_while_the_outermost_middleware_waits {
        when the_addressed_function_answers_with_its_own_body {
            let depth = Depth::None;
            to drops_the_output_and_answers_nothing { equal(NestedLeft { output_dropped: true, answered: false }) }
        }
        when its_middleware_runs_the_service_of_another_function {
            let depth = Depth::Once;
            to drops_the_output_and_answers_nothing { equal(NestedLeft { output_dropped: true, answered: false }) }
        }
        when that_other_function_runs_the_service_of_a_third_function {
            let depth = Depth::Twice;
            to drops_the_output_and_answers_nothing { equal(NestedLeft { output_dropped: true, answered: false }) }
        }
    }
}

// ---------------------------------------------------------------------------
// When the upgrade of a request is prepared again.
// ---------------------------------------------------------------------------

/// The middleware of `retried_echo`: it runs the function, and runs it again
/// for a clone of the request once the first run returned, and returns the
/// response that the [`Returned`] of the context names.
struct RunsTwice;

/// Which response the middleware of `retried_echo` returns, which the route
/// gives it through the context.
#[derive(Clone, Copy, Debug)]
enum Returned {
    /// The response of the second run; the response of the first run is
    /// dropped before the second run.
    Second,
    /// The response of the first run; the response of the second run is
    /// dropped.
    First,
    /// The response of the first run with the status `403`; the response of
    /// the second run is dropped.
    FirstWithAnotherStatus,
}

struct RunningTwice(server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>);

impl server_fn::middleware::Layer<NtexRequest, NtexServerResponse> for RunsTwice {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<NtexRequest, NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, RunningTwice(inner))
    }
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for RunningTwice {
    fn run(
        &mut self,
        req: NtexRequest,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        let again = NtexRequest::from((
            req.head().expect("the request is read on its thread"),
            ntex::http::Payload::None,
        ));
        let first = self.0.run(req);
        let second = self.0.run(again);
        Box::pin(async move {
            let returned =
                use_context::<Returned>().expect("the route provides the returned response");
            match returned {
                Returned::Second => {
                    drop(first.await);
                    second.await
                }
                Returned::First | Returned::FirstWithAnotherStatus => {
                    let mut kept = first.await;
                    drop(second.await);
                    if matches!(returned, Returned::FirstWithAnotherStatus) {
                        kept.with_mut(|native| {
                            *native.status_mut() = ntex::http::StatusCode::FORBIDDEN;
                        });
                    }
                    kept
                }
            }
        })
    }
}

#[server(
    name = RetriedEcho,
    prefix = "/api",
    endpoint = "retried_echo",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
#[middleware(RunsTwice)]
async fn retried_echo(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    Ok(input)
}

/// What the route gives `reports_and_waits` through the context: the
/// sender of the report that its body runs.
#[derive(Clone)]
struct BodyReport(Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>);

#[server(
    name = ReportsAndWaits,
    prefix = "/api",
    endpoint = "reports_and_waits",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn reports_and_waits(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    let report = use_context::<BodyReport>().expect("the route provides the report");
    if let Some(sender) = report.0.lock().unwrap().take() {
        let _ = sender.send(());
    }
    futures::future::pending::<()>().await;
    Ok(input)
}

/// Which route of this crate dispatches a function.
#[derive(Clone, Copy, Debug)]
enum CrateRoute {
    /// The route of `handle_server_fns_with_context`.
    CatchAll,
    /// The route that `leptos_routes_with_context` registers for the path of
    /// the function.
    ByPath,
}

/// Who prepares the upgrade of a handshake a second time.
#[derive(Clone, Copy, Debug)]
enum Again {
    /// The middleware of `retried_echo`, in a dispatch of the [`CrateRoute`],
    /// which returns the [`Returned`] response.
    TheMiddlewareOfTheFunction(CrateRoute, Returned),
    /// A handler of the application that runs the service of
    /// `reports_and_waits` for a clone of the request after the
    /// [`Switcher`] switched protocols.
    TheApplicationAfterItSwitchedProtocols(Switcher),
}

/// What switches the protocols of the connection of a request before the
/// handler of [`Again::TheApplicationAfterItSwitchedProtocols`] runs the
/// service of `reports_and_waits` for a clone of that request.
#[derive(Clone, Copy, Debug)]
enum Switcher {
    /// The service of `nested_echo`.
    AnotherService,
    /// A call of `try_into_websocket` of the handler, whose input the handler
    /// echoes.
    ACallOfTheHandler,
}

/// What the handler of [`Again::TheApplicationAfterItSwitchedProtocols`]
/// saw of its run of `reports_and_waits`.
#[derive(Debug, PartialEq)]
struct SecondRun {
    /// Whether the run returned before the body of the function reported
    /// that it ran, or in the same poll.
    returned: bool,
    /// Whether the body of the function ran.
    ran_the_body: bool,
    /// The requirement that the request records as the one that its
    /// handshake missed, once the run returned or the body ran.
    recorded: Option<crate::server_fn::websocket::Requirement>,
}

/// The handler of [`Again::TheApplicationAfterItSwitchedProtocols`]: it
/// switches protocols for the request with `switcher` and then runs the
/// service of `reports_and_waits` for a clone of the request, sends what it
/// saw of that run to `second`, and returns the response of `switcher`.
async fn handler_that_runs_another_service_afterwards(
    switcher: Switcher,
    nesting: Nesting,
    second: Arc<Mutex<Option<futures::channel::oneshot::Sender<SecondRun>>>>,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let (report, ran) = futures::channel::oneshot::channel();
    let owner = Owner::new();
    owner.with(|| {
        provide_context(nesting);
        provide_context(BodyReport(Arc::new(Mutex::new(Some(report)))));
    });
    let run = |path: &str, request: NtexRequest| {
        let mut service = crate::get_server_fn_service(path, &ntex::http::Method::GET)
            .expect("the function is registered");
        owner.with(|| leptos::reactive::computed::ScopedFuture::new(service.run(request)))
    };
    let clone = req.clone();
    let request = NtexRequest::from((req, payload.into_inner()));
    let first = match switcher {
        Switcher::AnotherService => run(Depth::None.path(), request).await,
        Switcher::ACallOfTheHandler => {
            use futures::{SinkExt, StreamExt};
            let (mut input, mut output, response) = <NtexRequest as server_fn::request::Req<
                ServerFnError,
                ServerFnError,
                ServerFnError,
            >>::try_into_websocket(request)
            .await
            .expect("the call switches protocols");
            ntex::rt::spawn(async move {
                while let Some(Ok(bytes)) = input.next().await {
                    if output.send(bytes).await.is_err() {
                        break;
                    }
                }
            });
            response
        }
    };
    let again = run(
        ReportsAndWaits::PATH,
        NtexRequest::from((clone.clone(), ntex::http::Payload::None)),
    );
    let mut ran = ran;
    let returned = matches!(
        futures::future::select(again, &mut ran).await,
        futures::future::Either::Left(_)
    );
    let seen = SecondRun {
        returned,
        ran_the_body: !returned || matches!(ran.try_recv(), Ok(Some(()))),
        recorded: clone
            .extensions()
            .get::<crate::server_fn::websocket::Requirement>()
            .copied(),
    };
    if let Some(sender) = second.lock().unwrap().take() {
        let _ = sender.send(seen);
    }
    first.take()
}

/// What a client sees of the answer to a handshake whose upgrade is
/// prepared a second time.
#[derive(Debug, PartialEq)]
struct Repeated {
    status: u16,
    reason: String,
    /// The frames that answer one message of the client after a `101`.
    frames: Vec<support::ws::Frame>,
    /// What the handler of the application saw of its second run.
    second: Option<SecondRun>,
}

/// The handshake whose upgrade `again` prepares a second time.
fn prepared_again(again: Again) -> Repeated {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let (dropped, _dropped_rx) = futures::channel::oneshot::channel();
        let nesting = Nesting {
            outermost: Outermost::Passes,
            dropped: Arc::new(Mutex::new(Some(dropped))),
            waits: Arc::new(Mutex::new(None)),
        };
        let (second, second_rx) = futures::channel::oneshot::channel();
        let second = Arc::new(Mutex::new(Some(second)));
        let (path, mut peer, reports) = match again {
            Again::TheMiddlewareOfTheFunction(route, returned) => {
                use crate::LeptosRoutes;
                let context = move || provide_context(returned);
                let peer = match route {
                    CrateRoute::CatchAll => {
                        MemoryPeer::serve(NtexApp::new().route(
                            "/api/{tail}*",
                            crate::handle_server_fns_with_context(context),
                        ))
                        .await
                    }
                    CrateRoute::ByPath => {
                        MemoryPeer::serve(NtexApp::new().leptos_routes_with_context(
                            Vec::new(),
                            context,
                            || (),
                        ))
                        .await
                    }
                };
                (RetriedEcho::PATH, peer, false)
            }
            Again::TheApplicationAfterItSwitchedProtocols(switcher) => (
                Depth::None.path(),
                MemoryPeer::serve(NtexApp::new().route(
                    "/api/{tail}*",
                    ntex::web::get().to(
                        move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                            handler_that_runs_another_service_afterwards(
                                switcher,
                                nesting.clone(),
                                second.clone(),
                                req,
                                payload,
                            )
                        },
                    ),
                ))
                .await,
                true,
            ),
        };
        let call = support::ws::handshake(path);
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let framed = peer.response(&call).await;
        let frames = if framed.head.status == 101 {
            peer.send(&support::ws::client_frame(0x82, ECHOED));
            peer.frames(1).await
        } else {
            Vec::new()
        };
        let second = if reports {
            support::runtime::within("the report of the second run", second_rx)
                .await
                .ok()
        } else {
            None
        };
        Repeated {
            status: framed.head.status,
            reason: framed.head.reason,
            frames,
            second,
        }
    })
}

lets_expect! {
    expect(prepared_again(again)) as websocket_function_handshake_whose_upgrade_is_prepared_again {
        when the_middleware_of_the_function_runs_it_twice_in_one_dispatch {
            when it_returns_the_response_of_the_second_run {
                let again = Again::TheMiddlewareOfTheFunction(CrateRoute::CatchAll, Returned::Second);
                to refuses_the_handshake_as_one_whose_connection_is_not_available {
                    equal(Repeated {
                        status: 400,
                        reason: "Connection upgrade is not available".to_owned(),
                        frames: Vec::new(),
                        second: None,
                    })
                }
                when the_function_is_registered_by_its_path {
                    let again = Again::TheMiddlewareOfTheFunction(CrateRoute::ByPath, Returned::Second);
                    to refuses_the_handshake_as_one_whose_connection_is_not_available {
                        equal(Repeated {
                            status: 400,
                            reason: "Connection upgrade is not available".to_owned(),
                            frames: Vec::new(),
                            second: None,
                        })
                    }
                }
            }
            when it_returns_the_response_of_the_first_run {
                let again = Again::TheMiddlewareOfTheFunction(CrateRoute::CatchAll, Returned::First);
                to switches_protocols_with_the_first_run {
                    equal(Repeated {
                        status: 101,
                        reason: "Switching Protocols".to_owned(),
                        frames: the_echo(),
                        second: None,
                    })
                }
                when the_function_is_registered_by_its_path {
                    let again = Again::TheMiddlewareOfTheFunction(CrateRoute::ByPath, Returned::First);
                    to switches_protocols_with_the_first_run {
                        equal(Repeated {
                            status: 101,
                            reason: "Switching Protocols".to_owned(),
                            frames: the_echo(),
                            second: None,
                        })
                    }
                }
            }
            when it_returns_the_response_of_the_first_run_with_another_status {
                let again = Again::TheMiddlewareOfTheFunction(CrateRoute::CatchAll, Returned::FirstWithAnotherStatus);
                to refuses_the_handshake_as_one_whose_connection_is_not_available {
                    equal(Repeated {
                        status: 400,
                        reason: "Connection upgrade is not available".to_owned(),
                        frames: Vec::new(),
                        second: None,
                    })
                }
                when the_function_is_registered_by_its_path {
                    let again = Again::TheMiddlewareOfTheFunction(CrateRoute::ByPath, Returned::FirstWithAnotherStatus);
                    to refuses_the_handshake_as_one_whose_connection_is_not_available {
                        equal(Repeated {
                            status: 400,
                            reason: "Connection upgrade is not available".to_owned(),
                            frames: Vec::new(),
                            second: None,
                        })
                    }
                }
            }
        }
        when the_application_runs_the_service_of_a_function_after_another_switched_protocols {
            let again = Again::TheApplicationAfterItSwitchedProtocols(Switcher::AnotherService);
            to switches_protocols_with_the_other_and_refuses_the_function_before_its_body {
                equal(Repeated {
                    status: 101,
                    reason: "Switching Protocols".to_owned(),
                    frames: the_echo(),
                    second: Some(SecondRun {
                        returned: true,
                        ran_the_body: false,
                        recorded: Some(
                            crate::server_fn::websocket::Requirement::ConnectionHandedOver,
                        ),
                    }),
                })
            }
        }
        when the_application_runs_the_service_of_a_function_after_its_own_call_switched_protocols {
            let again = Again::TheApplicationAfterItSwitchedProtocols(Switcher::ACallOfTheHandler);
            to switches_protocols_with_its_call_and_refuses_the_function_before_its_body {
                equal(Repeated {
                    status: 101,
                    reason: "Switching Protocols".to_owned(),
                    frames: the_echo(),
                    second: Some(SecondRun {
                        returned: true,
                        ran_the_body: false,
                        recorded: Some(
                            crate::server_fn::websocket::Requirement::ConnectionHandedOver,
                        ),
                    }),
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What a WebSocket server function reads of its input once the exchange of
// its connection ended.
// ---------------------------------------------------------------------------

/// What `recording_websocket` read from its input, in order; the route
/// provides it through its context.
#[derive(Clone, Default)]
struct ReadByTheFunction(Arc<Mutex<Vec<Result<String, ServerFnError>>>>);

#[server(
    name = RecordingWebsocket,
    prefix = "/api",
    endpoint = "recording_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn recording_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::StreamExt;

    let read = use_context::<ReadByTheFunction>().expect("the route provides the record");
    let input: std::pin::Pin<
        Box<dyn futures::Stream<Item = Result<String, ServerFnError>> + Send>,
    > = input.into();
    Ok(input
        .map(move |item| {
            read.0.lock().unwrap().push(item.clone());
            item
        })
        .into())
}

/// The bytes of a final binary frame of a client that carries the message
/// `value` of the echo: the success marker and `value` as a JSON string.
fn a_message(value: &str) -> Vec<u8> {
    support::ws::client_frame(0x82, &encoded(value))
}

/// What a client writes in one write once its handshake is answered.
#[derive(Clone, Copy, Debug)]
enum LastWrite {
    /// The message `one` and a Close frame with code 1000.
    AMessageAndAClose,
    /// The message `one`, after which the client half of the transport is
    /// dropped, so the server reads the end of the stream after it.
    AMessageAndTheEndOfTheStream,
    /// The message `one` and a binary frame with the RSV1 bit set.
    AMessageAndAnInvalidFrame,
    /// The messages `one` and `two`, as many as an input with 1 as
    /// `ws_channel_buffer` holds, and a binary frame with the RSV1 bit set.
    AsManyMessagesAsTheInputHoldsAndAnInvalidFrame,
}

impl LastWrite {
    fn bytes(self) -> Vec<u8> {
        let invalid = support::ws::client_frame(0xc2, b"x");
        match self {
            Self::AMessageAndAClose => [
                a_message("one"),
                support::ws::client_frame(0x88, &1000_u16.to_be_bytes()),
            ]
            .concat(),
            Self::AMessageAndTheEndOfTheStream => a_message("one"),
            Self::AMessageAndAnInvalidFrame => [a_message("one"), invalid].concat(),
            Self::AsManyMessagesAsTheInputHoldsAndAnInvalidFrame => {
                [a_message("one"), a_message("two"), invalid].concat()
            }
        }
    }
}

/// A client of `recording_websocket`, served through
/// `handle_server_fns_with_context` with `config`, whose handshake is
/// answered; with what the function reads from its input and the receiver
/// that the cleanup of the context of its request settles.
async fn a_recorded_connection(
    config: crate::LeptosServerFnConfig,
) -> (
    support::wire::MemoryPeer,
    ReadByTheFunction,
    futures::channel::oneshot::Receiver<()>,
) {
    use support::wire::{self, Framing, MemoryPeer, Version};
    let read = ReadByTheFunction::default();
    let (cleaned, cleaned_rx) = futures::channel::oneshot::channel();
    let cleaned = Arc::new(Mutex::new(Some(cleaned)));
    let context = {
        let read = read.clone();
        move || {
            provide_context(read.clone());
            let cleaned = cleaned.clone();
            on_cleanup(move || {
                if let Some(cleaned) = cleaned.lock().unwrap().take() {
                    let _ = cleaned.send(());
                }
            });
        }
    };
    let mut peer = MemoryPeer::serve(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(config))
            .route(
                "/api/{tail}*",
                crate::handle_server_fns_with_context(context),
            ),
    )
    .await;
    let call = support::ws::handshake(RecordingWebsocket::PATH);
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ));
    let status = peer.response(&call).await.head.status;
    assert_eq!(status, 101, "the handshake switches protocols");
    (peer, read, cleaned_rx)
}

/// Serves `recording_websocket` through `handle_server_fns_with_context`
/// with 1 as `ws_channel_buffer`, answers its handshake, writes the bytes of
/// `last` and returns what the function read from its input once the
/// context of its request was cleaned up.
fn read_by_the_function(last: LastWrite) -> Vec<Result<String, ServerFnError>> {
    support::runtime::run(move || async move {
        let (peer, read, cleaned_rx) =
            a_recorded_connection(crate::LeptosServerFnConfig::new().with_ws_channel_buffer(1))
                .await;
        peer.send(&last.bytes());
        let peer = match last {
            LastWrite::AMessageAndTheEndOfTheStream => {
                drop(peer);
                None
            }
            _ => Some(peer),
        };
        support::runtime::within("the cleanup of the context of the request", cleaned_rx)
            .await
            .expect("the context of the request is cleaned up once");
        drop(peer);
        read.0.lock().unwrap().clone()
    })
}

lets_expect! {
    expect(read_by_the_function(last)) as input_at_the_end_of_a_connection {
        when a_message_and_a_close_arrive_in_one_write {
            let last = LastWrite::AMessageAndAClose;
            to reads_the_message { equal(vec![Ok("one".to_owned())]) }
        }
        when a_message_and_the_end_of_the_stream_arrive_in_one_write {
            let last = LastWrite::AMessageAndTheEndOfTheStream;
            to reads_the_message { equal(vec![Ok("one".to_owned())]) }
        }
        when a_frame_is_invalid_after_a_valid_message {
            let last = LastWrite::AMessageAndAnInvalidFrame;
            to reads_the_message_then_the_error_of_the_refusal {
                equal(vec![
                    Ok("one".to_owned()),
                    Err(ServerFnError::Args("reserved frame bits without an extension".to_owned())),
                ])
            }
        }
        when a_frame_is_invalid_after_as_many_messages_as_the_input_holds {
            let last = LastWrite::AsManyMessagesAsTheInputHoldsAndAnInvalidFrame;
            to reads_the_messages_then_the_error_of_the_refusal {
                equal(vec![
                    Ok("one".to_owned()),
                    Ok("two".to_owned()),
                    Err(ServerFnError::Args("reserved frame bits without an extension".to_owned())),
                ])
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What the client of a WebSocket server function and the function receive
// when the client breaks the protocol, by the check that the frame fails and
// by `payload_limit`.
// ---------------------------------------------------------------------------

/// What a connection answered to a client that broke the protocol.
#[derive(Debug, PartialEq)]
struct Refusal {
    /// The code and the description of the first frame that the client
    /// received, when it is a Close frame with a code; that frame otherwise.
    answer: Result<(u16, String), support::ws::Frame>,
    /// What the function read from its input.
    read: Vec<Result<String, ServerFnError>>,
}

/// The refusal with `code` and `description`: a Close frame with them, and
/// the error with `description` as the one item of the input of the
/// function.
fn refused(code: u16, description: &str) -> Refusal {
    Refusal {
        answer: Ok((code, description.to_owned())),
        read: vec![Err(ServerFnError::Args(description.to_owned()))],
    }
}

/// The head of a masked binary frame of a client with a payload of `length`
/// bytes, in its shortest form, without the masking key and the payload.
fn a_head(length: u64) -> Vec<u8> {
    match length {
        0..=125 => vec![FINAL_BINARY, 0x80 | length as u8],
        126..=0xffff => [
            &[FINAL_BINARY, 0x80 | 126][..],
            &(length as u16).to_be_bytes(),
        ]
        .concat(),
        _ => [&[FINAL_BINARY, 0x80 | 127][..], &length.to_be_bytes()].concat(),
    }
}

/// The first byte of a final binary frame.
const FINAL_BINARY: u8 = 0x82;

/// The head and the masking key of a masked Ping of 2^32 bytes, whose
/// length is written in 64 bits.
const A_PING_OF_4_GIB: [u8; 14] = [0x89, 0x80 | 127, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];

/// The bytes of the client frames with the first byte and the payload of
/// each of `frames`, in order.
fn frames(frames: &[(u8, &[u8])]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|(first, payload)| support::ws::client_frame(*first, payload))
        .collect()
}

/// Serves `recording_websocket` with `limit` as `payload_limit`, answers
/// its handshake, writes `bytes` and a Close frame with code 1000 in one
/// write, and returns the first frame that the client receives and what the
/// function read from its input once the context of its request was cleaned
/// up.
fn refusal_of(limit: usize, bytes: Vec<u8>) -> Refusal {
    support::runtime::run(move || async move {
        let (mut peer, read, cleaned) =
            a_recorded_connection(crate::LeptosServerFnConfig::new().with_payload_limit(limit))
                .await;
        peer.send(
            &[
                bytes,
                support::ws::client_frame(0x88, &1000_u16.to_be_bytes()),
            ]
            .concat(),
        );
        let frame = peer.frames(1).await.remove(0);
        support::runtime::within("the cleanup of the context of the request", cleaned)
            .await
            .expect("the context of the request is cleaned up once");
        drop(peer);
        let answer = match frame.payload.as_slice() {
            [high, low, description @ ..] if frame.opcode == ntex::ws::OpCode::Close => Ok((
                u16::from_be_bytes([*high, *low]),
                String::from_utf8_lossy(description).into_owned(),
            )),
            _ => Err(frame),
        };
        let read = read.0.lock().unwrap().clone();
        Refusal { answer, read }
    })
}

lets_expect! {
    expect(refusal_of(limit, bytes)) as a_connection_whose_client_breaks_the_protocol {
        let limit = 256;
        when a_frame_is_longer_than_the_limit {
            let bytes = a_head(257);
            to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 256 bytes")) }
        }
        when a_fragmented_message_is_longer_than_the_limit {
            let bytes = frames(&[(0x02, &[b'a'; 200]), (0x80, &[b'b'; 57])]);
            to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 256 bytes")) }
        }
        when a_text_message_is_not_utf_8 {
            let bytes = frames(&[(0x81, &[0xff])]);
            to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
            when in_the_first_fragment_of_a_message_that_goes_on {
                let bytes = frames(&[(0x01, &[0xff])]);
                to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
            }
            when across_the_boundary_of_two_fragments {
                let bytes = frames(&[(0x01, &[b'a', 0xc3]), (0x80, b"(")]);
                to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
            }
            when at_its_end_inside_a_character {
                let bytes = frames(&[(0x01, &[b'a', 0xc3]), (0x80, b"")]);
                to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
            }
            when the_message_is_also_longer_than_the_limit {
                let bytes = frames(&[(0x01, b"ab"), (0x80, &[0xff; 255])]);
                to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 256 bytes")) }
            }
        }
        when a_data_frame_comes_inside_a_fragmented_message {
            let bytes = frames(&[(0x02, b"hel"), (FINAL_BINARY, b"lo")]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            when it_is_text {
                let bytes = frames(&[(0x02, b"hel"), (0x81, b"lo")]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            }
            when it_opens_another_message {
                let bytes = frames(&[(0x02, b"hel"), (0x02, b"lo")]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            }
            when it_opens_another_text_message {
                let bytes = frames(&[(0x01, b"hel"), (0x01, b"lo")]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            }
        }
        when a_continuation_comes_without_a_fragmented_message {
            let bytes = frames(&[(0x80, b"lo")]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "fragment not started")) }
            when it_is_not_the_last_fragment {
                let bytes = frames(&[(0x00, b"lo")]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "fragment not started")) }
            }
        }
        when a_control_frame_is_fragmented {
            let bytes = frames(&[(0x09, b"ping")]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
        }
        when a_control_frame_is_longer_than_125_bytes {
            let bytes = frames(&[(0x89, &[b'p'; 126])]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
            when its_length_is_written_in_64_bits_and_is_longer_than_the_limit {
                let bytes = A_PING_OF_4_GIB.to_vec();
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
            }
        }
        when the_opcode_is_unknown {
            let bytes = frames(&[(0x83, b"")]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "unknown frame opcode")) }
        }
        when a_reserved_bit_is_set {
            let bytes = frames(&[(0xc2, b"x")]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "reserved frame bits without an extension")) }
        }
        when the_frame_is_not_masked {
            let bytes = vec![FINAL_BINARY, 0x00];
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "frame without a mask")) }
        }
        when the_16_bit_length_is_below_126 {
            let bytes = vec![FINAL_BINARY, 0x80 | 126, 0x00, 0x05];
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid extended frame length")) }
        }
        when the_64_bit_length_is_below_65536 {
            let bytes = vec![FINAL_BINARY, 0x80 | 127, 0, 0, 0, 0, 0, 0, 0x00, 0x05];
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid extended frame length")) }
        }
        when the_64_bit_length_has_its_most_significant_bit_set {
            let bytes = vec![FINAL_BINARY, 0x80 | 127, 0x80, 0, 0, 0, 0, 0, 0, 0];
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid extended frame length")) }
        }
        when a_close_carries_one_byte {
            let bytes = frames(&[(0x88, &[3])]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "incomplete close code")) }
        }
        when a_close_carries_a_code_that_is_never_sent {
            let bytes = frames(&[(0x88, &1006_u16.to_be_bytes())]);
            to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid close code")) }
        }
        when a_close_carries_a_reason_that_is_not_utf_8 {
            let bytes = frames(&[(0x88, &[0x03, 0xe8, 0xff])]);
            to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
        }
        when the_limit_is_below_125_bytes {
            let limit = 16;
            when a_frame_is_longer_than_125_bytes {
                let bytes = a_head(126);
                to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 16 bytes")) }
            }
            when a_message_of_one_frame_is_longer_than_the_limit {
                let bytes = frames(&[(FINAL_BINARY, &[b'a'; 17])]);
                to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 16 bytes")) }
            }
            when a_fragmented_message_is_longer_than_the_limit {
                let bytes = frames(&[(0x02, &[b'a'; 10]), (0x80, &[b'b'; 7])]);
                to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 16 bytes")) }
            }
            when a_text_message_is_not_utf_8 {
                let bytes = frames(&[(0x81, &[0xff])]);
                to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
                when the_message_is_also_longer_than_the_limit {
                    let bytes = frames(&[(0x81, &[0xff; 17])]);
                    to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 16 bytes")) }
                }
            }
            when a_data_frame_longer_than_the_limit_comes_inside_a_fragmented_message {
                let bytes = frames(&[(0x02, b"hel"), (FINAL_BINARY, &[b'x'; 64])]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            }
            when a_control_frame_is_longer_than_125_bytes {
                let bytes = frames(&[(0x89, &[b'p'; 126])]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
                when its_length_is_written_in_64_bits_and_is_longer_than_the_limit {
                    let bytes = A_PING_OF_4_GIB.to_vec();
                    to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
                }
            }
        }
        when the_limit_is_above_4_mib {
            let limit = 5_242_880;
            when a_frame_is_longer_than_the_limit {
                let bytes = a_head(5_242_881);
                to closes_with_1009_and_ends_the_input_with_the_description { equal(refused(1009, "message exceeds limit of 5242880 bytes")) }
            }
            when a_text_message_is_not_utf_8 {
                let bytes = frames(&[(0x81, &[0xff])]);
                to closes_with_1007_and_ends_the_input_with_the_description { equal(refused(1007, "text frame payload is not valid UTF-8")) }
            }
            when a_data_frame_comes_inside_a_fragmented_message {
                let bytes = frames(&[(0x02, b"hel"), (FINAL_BINARY, b"lo")]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "data frame interrupts a fragmented message")) }
            }
            when a_control_frame_is_longer_than_125_bytes {
                let bytes = frames(&[(0x89, &[b'p'; 126])]);
                to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
                when its_length_is_written_in_64_bits_and_is_longer_than_the_limit {
                    let bytes = A_PING_OF_4_GIB.to_vec();
                    to closes_with_1002_and_ends_the_input_with_the_description { equal(refused(1002, "invalid control frame")) }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// What the client of a WebSocket server function receives when the output
// of the function ends, by what ends it.
// ---------------------------------------------------------------------------

/// The message at which `ending_websocket` acts on each [`OutputEnd`]
/// whose documentation names it.
const LAST: &str = "last";

/// What ends the output of `ending_websocket`; the route provides it
/// through its context.
#[derive(Clone, Copy, Debug)]
enum OutputEnd {
    /// The output stream ends once it reads [`LAST`] from its input.
    TheStreamEnds,
    /// The output stream panics once it reads [`LAST`] from its input.
    TheStreamPanics,
    /// A task that the function started through the `Server::spawn` of
    /// `NtexServerFnBackend` before it returned panics once the output
    /// stream reads [`LAST`] from its input; the output stream stays open.
    AServerSpawnTaskPanics,
    /// A task that the function started through
    /// `leptos::task::spawn_local` before it returned panics once the
    /// output stream reads [`LAST`] from its input; the output stream stays
    /// open.
    AnExecutorTaskPanics,
    /// The `RequestScope` in which the request of the dispatch is registered,
    /// opened by hand in the root future of the System, closes in that
    /// future; the client writes nothing after what [`Earlier`] names.
    TheRequestScopeClosesInTheRootFuture,
    /// The `RequestScope` in which the request of the dispatch is registered,
    /// opened by hand in the root future of the System, closes in a task
    /// that the root future spawns on the thread of the System through
    /// `ntex::rt::spawn`; the client writes nothing after what [`Earlier`]
    /// names.
    TheRequestScopeClosesInATaskOfTheThread,
    /// Once the output stream reads [`LAST`] from its input, code of the
    /// function that the [`Closer`] names closes the `RequestScope` that
    /// [`KEPT_SCOPE`] keeps in one of its polls, and that poll then goes as
    /// the [`AfterTheClose`] says.
    TheFunctionClosesTheRequestScope(Closer, AfterTheClose),
}

/// The code of `ending_websocket` that closes the `RequestScope` that
/// [`KEPT_SCOPE`] keeps.
#[derive(Clone, Copy, Debug)]
enum Closer {
    /// The output stream, in the poll in which it reads [`LAST`].
    TheOutputStream,
    /// A task that the function started through the `Server::spawn` of
    /// `NtexServerFnBackend` before it returned; the output stream stays
    /// open.
    AServerSpawnTask,
    /// A task that the function started through `leptos::task::spawn_local`
    /// before it returned; the output stream stays open.
    AnExecutorTask,
}

/// What the poll in which the [`Closer`] closed the `RequestScope` gives
/// after the close.
#[derive(Clone, Copy, Debug)]
enum AfterTheClose {
    /// `Pending`, and every later poll of that code gives `Pending` too.
    Pending,
    /// The message [`LAST`], and every later poll gives `Pending`; only the
    /// output stream gives messages.
    AMessage,
    /// The end of the stream or of the task.
    TheEnd,
    /// A panic.
    APanic,
}

/// Where the `RequestScope` that the fixture opens by hand in the root
/// future of the System, and in which the request of the dispatch is
/// registered, closes.
#[derive(Clone, Copy)]
enum ScopeCloser {
    /// The root future.
    TheRootFuture,
    /// A task that the root future spawns on the thread of the System
    /// through `ntex::rt::spawn`.
    ATaskOfTheThread,
    /// Code of `ending_websocket`, through [`close_the_kept_scope`].
    TheFunction,
}

impl OutputEnd {
    /// Where the `RequestScope` that the fixture opens for this end closes;
    /// `None` when the fixture opens none.
    fn scope_closer(self) -> Option<ScopeCloser> {
        match self {
            Self::TheRequestScopeClosesInTheRootFuture => Some(ScopeCloser::TheRootFuture),
            Self::TheRequestScopeClosesInATaskOfTheThread => Some(ScopeCloser::ATaskOfTheThread),
            Self::TheFunctionClosesTheRequestScope(..) => Some(ScopeCloser::TheFunction),
            Self::TheStreamEnds
            | Self::TheStreamPanics
            | Self::AServerSpawnTaskPanics
            | Self::AnExecutorTaskPanics => None,
        }
    }
}

std::thread_local! {
    /// The `RequestScope` that the fixture keeps on the thread of the System
    /// for code of `ending_websocket` to close, as [`ScopeCloser::TheFunction`]
    /// names.
    static KEPT_SCOPE: std::cell::RefCell<Option<crate::RequestScope>> =
        const { std::cell::RefCell::new(None) };
    /// Whether [`close_the_kept_scope`] closed a `RequestScope` that
    /// [`KEPT_SCOPE`] kept.
    static KEPT_SCOPE_CLOSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Closes the `RequestScope` that [`KEPT_SCOPE`] keeps on this thread, and
/// then records that in [`KEPT_SCOPE_CLOSED`]; does nothing when it keeps
/// none.
fn close_the_kept_scope() {
    if let Some(scope) = KEPT_SCOPE.with(|kept| kept.borrow_mut().take()) {
        drop(scope);
        KEPT_SCOPE_CLOSED.with(|closed| closed.set(true));
    }
}

/// Whether `item` is [`LAST`].
fn is_last(item: &Result<String, ServerFnError>) -> bool {
    matches!(item, Ok(message) if message == LAST)
}

#[server(
    name = EndingWebsocket,
    prefix = "/api",
    endpoint = "ending_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn ending_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::Stream;
    use std::task::Poll;

    let end = use_context::<OutputEnd>().expect("the route provides the end of the output");
    let (fail, failed) = futures::channel::oneshot::channel::<()>();
    // Resumed rather than raised, so the panic prints nothing into the
    // output of the leaf that a failed leaf reports.
    let task = async move {
        if failed.await.is_err() {
            return;
        }
        let OutputEnd::TheFunctionClosesTheRequestScope(_, after) = end else {
            std::panic::resume_unwind(Box::new("a task of the function panics"));
        };
        close_the_kept_scope();
        match after {
            AfterTheClose::Pending => std::future::pending().await,
            AfterTheClose::AMessage => unreachable!("a task gives no message"),
            AfterTheClose::TheEnd => {}
            AfterTheClose::APanic => {
                std::panic::resume_unwind(Box::new("a task of the function panics"));
            }
        }
    };
    match end {
        OutputEnd::AServerSpawnTaskPanics
        | OutputEnd::TheFunctionClosesTheRequestScope(Closer::AServerSpawnTask, _) => {
            <crate::NtexServerFnBackend as server_fn::server::Server<ServerFnError>>::spawn(task)?;
        }
        OutputEnd::AnExecutorTaskPanics
        | OutputEnd::TheFunctionClosesTheRequestScope(Closer::AnExecutorTask, _) => {
            leptos::task::spawn_local(task);
        }
        OutputEnd::TheStreamEnds
        | OutputEnd::TheStreamPanics
        | OutputEnd::TheRequestScopeClosesInTheRootFuture
        | OutputEnd::TheRequestScopeClosesInATaskOfTheThread
        | OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, _) => drop(task),
    }
    let mut fail = Some(fail);
    let mut waits = false;
    let mut input: std::pin::Pin<Box<dyn Stream<Item = Result<String, ServerFnError>> + Send>> =
        input.into();
    let output = futures::stream::poll_fn(move |cx| {
        if waits {
            return Poll::Pending;
        }
        loop {
            let Some(item) = std::task::ready!(input.as_mut().poll_next(cx)) else {
                return Poll::Ready(None);
            };
            if !is_last(&item) {
                return Poll::Ready(Some(item));
            }
            match end {
                OutputEnd::TheStreamEnds => return Poll::Ready(None),
                OutputEnd::TheStreamPanics => {
                    std::panic::resume_unwind(Box::new("the output stream panics"));
                }
                OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, after) => {
                    close_the_kept_scope();
                    return match after {
                        AfterTheClose::Pending => {
                            waits = true;
                            Poll::Pending
                        }
                        AfterTheClose::AMessage => {
                            waits = true;
                            Poll::Ready(Some(item))
                        }
                        AfterTheClose::TheEnd => Poll::Ready(None),
                        AfterTheClose::APanic => {
                            std::panic::resume_unwind(Box::new("the output stream panics"));
                        }
                    };
                }
                _ => {
                    if let Some(fail) = fail.take() {
                        let _ = fail.send(());
                    }
                }
            }
        }
    });
    Ok(output.into())
}

/// What the client writes first after the handshake.
#[derive(Clone, Copy, Debug)]
enum Earlier {
    /// Nothing.
    Nothing,
    /// The message `one`, whose echo it reads before the output ends.
    AMessage,
}

/// Serves `ending_websocket` through `handle_server_fns_with_context` with
/// `end` in its context, answers its handshake, writes what `earlier` names
/// and then, for the ends whose [`ScopeCloser`] is the root future or a
/// task of its thread, closes the `RequestScope` that it opened before it
/// served the route there and, for the other ends, writes [`LAST`]; returns
/// the frames that the server writes up to and with its Close frame.
fn the_end_of_the_output(end: OutputEnd, earlier: Earlier) -> Vec<support::ws::Frame> {
    the_close_after(end, earlier).1
}

/// [`the_end_of_the_output`] after nothing that the client writes first,
/// with whether code of `ending_websocket` closed the `RequestScope` that
/// [`KEPT_SCOPE`] kept.
fn the_end_after_a_close_by_the_function(end: OutputEnd) -> (bool, Vec<support::ws::Frame>) {
    the_close_after(end, Earlier::Nothing)
}

/// As [`the_end_of_the_output`] says, with whether code of
/// `ending_websocket` closed the `RequestScope` that [`KEPT_SCOPE`] kept;
/// for the ends whose [`ScopeCloser`] is the function, the fixture keeps
/// the `RequestScope` that it opened in [`KEPT_SCOPE`] before it writes
/// [`LAST`], and closes it once it has read the Close frame when the
/// function did not.
fn the_close_after(end: OutputEnd, earlier: Earlier) -> (bool, Vec<support::ws::Frame>) {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let scope = end
            .scope_closer()
            .map(|closer| (closer, crate::RequestScope::new()));
        let mut peer = MemoryPeer::serve(NtexApp::new().route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(move || provide_context(end)),
        ))
        .await;
        let call = support::ws::handshake(EndingWebsocket::PATH);
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let status = peer.response(&call).await.head.status;
        assert_eq!(status, 101, "the handshake switches protocols");
        let mut frames = Vec::new();
        if let Earlier::AMessage = earlier {
            peer.send(&a_message("one"));
            frames.extend(peer.frames(1).await);
        }
        match scope {
            Some((ScopeCloser::TheRootFuture, scope)) => drop(scope),
            Some((ScopeCloser::ATaskOfTheThread, scope)) => {
                let (dropped, done) = futures::channel::oneshot::channel::<()>();
                drop(ntex::rt::spawn(async move {
                    drop(scope);
                    let _ = dropped.send(());
                }));
                done.await
                    .expect("the spawned task drops the request scope");
            }
            Some((ScopeCloser::TheFunction, scope)) => {
                KEPT_SCOPE.with(|kept| *kept.borrow_mut() = Some(scope));
                peer.send(&a_message(LAST));
            }
            None => peer.send(&a_message(LAST)),
        }
        loop {
            let frame = peer.frames(1).await.remove(0);
            let closing = frame.opcode == ntex::ws::OpCode::Close;
            frames.push(frame);
            if closing {
                break;
            }
        }
        drop(KEPT_SCOPE.with(|kept| kept.borrow_mut().take()));
        (KEPT_SCOPE_CLOSED.with(std::cell::Cell::take), frames)
    })
}

/// The echo of the message `value` in one binary frame of the server.
fn echo_frame(value: &str) -> support::ws::Frame {
    support::ws::Frame {
        fin: true,
        opcode: ntex::ws::OpCode::Binary,
        payload: encoded(value),
    }
}

/// A Close frame of the server whose payload is `payload`.
fn close_frame(payload: &[u8]) -> support::ws::Frame {
    support::ws::Frame {
        fin: true,
        opcode: ntex::ws::OpCode::Close,
        payload: payload.to_vec(),
    }
}

lets_expect! {
    expect(the_end_of_the_output(end, earlier)) as the_close_of_a_connection_at_the_end_of_its_output {
        let earlier = Earlier::Nothing;
        when the_output_stream_ends {
            let end = OutputEnd::TheStreamEnds;
            to closes_without_a_code { equal(vec![close_frame(&[])]) }
            when after_a_message {
                let earlier = Earlier::AMessage;
                to sends_the_message_then_closes_without_a_code {
                    equal(vec![echo_frame("one"), close_frame(&[])])
                }
            }
        }
        when the_output_stream_panics {
            let end = OutputEnd::TheStreamPanics;
            to closes_with_1011 { equal(vec![close_frame(&1011_u16.to_be_bytes())]) }
            when after_a_message {
                let earlier = Earlier::AMessage;
                to sends_the_message_then_closes_with_1011 {
                    equal(vec![echo_frame("one"), close_frame(&1011_u16.to_be_bytes())])
                }
            }
        }
        when a_task_that_the_function_started_through_server_spawn_panics {
            let end = OutputEnd::AServerSpawnTaskPanics;
            to closes_with_1011 { equal(vec![close_frame(&1011_u16.to_be_bytes())]) }
            when after_a_message {
                let earlier = Earlier::AMessage;
                to sends_the_message_then_closes_with_1011 {
                    equal(vec![echo_frame("one"), close_frame(&1011_u16.to_be_bytes())])
                }
            }
        }
        when a_task_that_the_function_started_through_the_executor_panics {
            let end = OutputEnd::AnExecutorTaskPanics;
            to closes_with_1011 { equal(vec![close_frame(&1011_u16.to_be_bytes())]) }
            when after_a_message {
                let earlier = Earlier::AMessage;
                to sends_the_message_then_closes_with_1011 {
                    equal(vec![echo_frame("one"), close_frame(&1011_u16.to_be_bytes())])
                }
            }
        }
        when the_request_scope_of_the_dispatch_closes {
            when in_the_root_future_of_the_system {
                let end = OutputEnd::TheRequestScopeClosesInTheRootFuture;
                to closes_with_1001 { equal(vec![close_frame(&1001_u16.to_be_bytes())]) }
                when after_a_message {
                    let earlier = Earlier::AMessage;
                    to sends_the_message_then_closes_with_1001 {
                        equal(vec![echo_frame("one"), close_frame(&1001_u16.to_be_bytes())])
                    }
                }
            }
            when in_a_task_spawned_on_the_thread_of_the_system {
                let end = OutputEnd::TheRequestScopeClosesInATaskOfTheThread;
                to closes_with_1001 { equal(vec![close_frame(&1001_u16.to_be_bytes())]) }
                when after_a_message {
                    let earlier = Earlier::AMessage;
                    to sends_the_message_then_closes_with_1001 {
                        equal(vec![echo_frame("one"), close_frame(&1001_u16.to_be_bytes())])
                    }
                }
            }
        }
    }
}

lets_expect! {
    expect(the_end_after_a_close_by_the_function(end)) as the_close_of_a_connection_whose_function_closes_the_request_scope {
        when in_a_poll_of_the_output_stream {
            when that_then_waits {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, AfterTheClose::Pending);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_gives_a_message {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, AfterTheClose::AMessage);
                to sends_the_message_then_closes_with_1001 {
                    equal((true, vec![echo_frame(LAST), close_frame(&1001_u16.to_be_bytes())]))
                }
            }
            when that_then_ends_the_stream {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, AfterTheClose::TheEnd);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_panics {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::TheOutputStream, AfterTheClose::APanic);
                to closes_with_1011 { equal((true, vec![close_frame(&1011_u16.to_be_bytes())])) }
            }
        }
        when in_a_poll_of_a_task_that_the_function_started_through_server_spawn {
            when that_then_waits {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AServerSpawnTask, AfterTheClose::Pending);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_ends_the_task {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AServerSpawnTask, AfterTheClose::TheEnd);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_panics {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AServerSpawnTask, AfterTheClose::APanic);
                to closes_with_1011 { equal((true, vec![close_frame(&1011_u16.to_be_bytes())])) }
            }
        }
        when in_a_poll_of_a_task_that_the_function_started_through_the_executor {
            when that_then_waits {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AnExecutorTask, AfterTheClose::Pending);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_ends_the_task {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AnExecutorTask, AfterTheClose::TheEnd);
                to closes_with_1001 { equal((true, vec![close_frame(&1001_u16.to_be_bytes())])) }
            }
            when that_then_panics {
                let end = OutputEnd::TheFunctionClosesTheRequestScope(Closer::AnExecutorTask, AfterTheClose::APanic);
                to closes_with_1011 { equal((true, vec![close_frame(&1011_u16.to_be_bytes())])) }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The future of the outermost service of a server function that cannot read
// its request, for a request that carries its connection.
// ---------------------------------------------------------------------------

/// A service whose future waits at its first poll and, at its second, sets
/// `finished` and returns a response.
struct AnswersAtItsSecondPoll {
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl server_fn::middleware::Service<NtexRequest, NtexServerResponse> for AnswersAtItsSecondPoll {
    fn run(
        &mut self,
        _: NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>> {
        let finished = self.finished.clone();
        let mut waited = false;
        Box::pin(std::future::poll_fn(move |cx| {
            if !std::mem::replace(&mut waited, true) {
                cx.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            finished.store(true, std::sync::atomic::Ordering::SeqCst);
            std::task::Poll::Ready(NtexServerResponse::of(
                ntex::web::HttpResponse::Ok().build(),
            ))
        }))
    }
}

/// Where the handler of [`upgrading_unable_to_read`] polls the future of the
/// service.
#[derive(Clone, Copy)]
enum PollPlace {
    /// On another thread, while the scope of the request is open.
    AnotherThread,
    /// On the thread of the request, after the scope of the request closed.
    ItsThreadAfterTheScopeClosed,
}

/// What the handler of [`upgrading_unable_to_read`] saw.
#[derive(Debug, PartialEq)]
struct SeenOfTheService {
    /// Whether the request was marked deferred while the future of the
    /// service lived.
    deferred_while_it_lived: bool,
    /// Whether the future of the inner service returned its response.
    inner_service_finished: bool,
    /// What the future of the service gave, as the take of its response on
    /// the thread of the request gives it.
    taken: String,
    /// Whether the request was still marked deferred after a collection or
    /// the close of its scope.
    deferred_after: bool,
}

/// The future of a service polled to its end with a waker that does nothing,
/// at most four times, or `None` when it is still pending.
fn polled_to_its_end(
    mut run: std::pin::Pin<Box<dyn std::future::Future<Output = NtexServerResponse> + Send>>,
) -> Option<NtexServerResponse> {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    (0..4).find_map(|_| match run.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(response) => Some(response),
        std::task::Poll::Pending => None,
    })
}

/// The handler of [`upgrading_unable_to_read`]: in a `RequestScope` of its
/// own, it runs `Upgrading` around [`AnswersAtItsSecondPoll`] for the request
/// and polls the future of that service at `place`.
async fn polls_the_service_where_it_cannot_read(
    place: PollPlace,
    seen: Arc<Mutex<Option<SeenOfTheService>>>,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> ntex::web::HttpResponse {
    let scope = crate::RequestScope::new();
    let probe = req.clone();
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut service =
        crate::server_fn::websocket::Upgrading::around(server_fn::middleware::BoxedService::new(
            |_| bytes::Bytes::new(),
            AnswersAtItsSecondPoll {
                finished: finished.clone(),
            },
        ));
    let run = service.run(NtexRequest::from((req, payload.into_inner())));
    let deferred = crate::server_fn::websocket::deferred(&probe);
    let answer = match place {
        PollPlace::AnotherThread => {
            let answer = std::thread::spawn(move || {
                support::panics::quiet(|| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        polled_to_its_end(run)
                    }))
                })
            })
            .join()
            .expect("the thread of the poll returns");
            scope.collect();
            answer
        }
        PollPlace::ItsThreadAfterTheScopeClosed => {
            drop(scope);
            support::panics::quiet(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    polled_to_its_end(run)
                }))
            })
        }
    };
    let outcome = match answer {
        Ok(Some(response)) => match response.try_take() {
            Ok(native) => format!("Ok({})", native.status().as_u16()),
            Err(error) => format!("Err({error:?})"),
        },
        Ok(None) => "pending".to_owned(),
        Err(_) => "panicked".to_owned(),
    };
    let after = crate::server_fn::websocket::deferred(&probe);
    *seen.lock().unwrap() = Some(SeenOfTheService {
        deferred_while_it_lived: deferred,
        inner_service_finished: finished.load(std::sync::atomic::Ordering::SeqCst),
        taken: outcome,
        deferred_after: after,
    });
    ntex::web::HttpResponse::Ok().build()
}

/// What the handler of a handshake saw of the future of `Upgrading` that it
/// polled at `place`.
fn upgrading_unable_to_read(place: PollPlace) -> Option<SeenOfTheService> {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let seen = Arc::new(Mutex::new(None));
        let handler_seen = seen.clone();
        let mut peer = MemoryPeer::serve(NtexApp::new().route(
            "/api/{tail}*",
            ntex::web::get().to(
                move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                    polls_the_service_where_it_cannot_read(
                        place,
                        handler_seen.clone(),
                        req,
                        payload,
                    )
                },
            ),
        ))
        .await;
        let call = support::ws::handshake("/api/elsewhere");
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let _ = peer.response(&call).await;
        seen.lock().unwrap().take()
    })
}

lets_expect! {
    expect(upgrading_unable_to_read(place)) as the_future_of_the_outermost_service_of_a_handshake_that_cannot_read_its_request {
        when polled_on_another_thread {
            let place = PollPlace::AnotherThread;
            to lets_the_function_finish_gives_an_unavailable_response_and_releases_its_claim_at_the_collection {
                equal(Some(SeenOfTheService { deferred_while_it_lived: true, inner_service_finished: true, taken: "Err(WrongThread)".to_owned(), deferred_after: false }))
            }
        }
        when polled_on_its_thread_after_the_scope_closed {
            let place = PollPlace::ItsThreadAfterTheScopeClosed;
            to lets_the_function_finish_gives_an_unavailable_response_and_releases_its_claim_at_the_close {
                equal(Some(SeenOfTheService { deferred_while_it_lived: true, inner_service_finished: true, taken: "Err(Closed)".to_owned(), deferred_after: false }))
            }
        }
    }
}

/// The `ConnectionScope` of a dispatch, after whether it had built its
/// cancellation channel when the body of the function sent it.
type SentScope = (bool, ConnectionScope);

/// The sender of the [`SentScope`] of a dispatch, and the sender that tells
/// that what the function spawned ran or was dropped.
type ScopeSenders = (
    futures::channel::oneshot::Sender<SentScope>,
    futures::channel::oneshot::Sender<()>,
);

/// Where the body of a function of [`Called`] takes the [`ScopeSenders`] of
/// its dispatch; the route gives it through the context.
#[derive(Clone)]
struct ScopeSink(Arc<Mutex<Option<ScopeSenders>>>);

/// Sends the `ConnectionScope` of the context to the [`ScopeSink`] of the
/// context, once, and returns the sender that the stand awaits before it
/// reads the scope again: the function drops it, or moves it into the future
/// that it spawns.
fn send_the_scope() -> Option<futures::channel::oneshot::Sender<()>> {
    let sink = use_context::<ScopeSink>().expect("the route provides the sink");
    let scope = use_context::<ConnectionScope>();
    match (sink.0.lock().unwrap().take(), scope) {
        (Some((sender, ran)), Some(scope)) => {
            let _ = sender.send((scope.has_a_channel(), scope));
            Some(ran)
        }
        _ => None,
    }
}

#[server(
    name = ScopeOfAnOrdinaryCall,
    prefix = "/api",
    endpoint = "scope_of_an_ordinary_call",
    input = server_fn::codec::GetUrl,
    server = crate::NtexServerFnBackend
)]
async fn scope_of_an_ordinary_call() -> Result<(), ServerFnError> {
    drop(send_the_scope());
    Ok(())
}

#[server(
    name = ScopeOfACallThatSpawns,
    prefix = "/api",
    endpoint = "scope_of_a_call_that_spawns",
    input = server_fn::codec::GetUrl,
    server = crate::NtexServerFnBackend
)]
async fn scope_of_a_call_that_spawns() -> Result<(), ServerFnError> {
    use server_fn::server::Server;
    let ran = send_the_scope();
    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
        if let Some(ran) = ran {
            let _ = ran.send(());
        }
    })?;
    Ok(())
}

#[server(
    name = ScopeOfAWebsocketCall,
    prefix = "/api",
    endpoint = "scope_of_a_websocket_call",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn scope_of_a_websocket_call(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    drop(send_the_scope());
    Ok(input)
}

/// The function that a call of [`the_channel_of_the_scope_of`] calls.
#[derive(Clone, Copy, Debug)]
enum Called {
    /// A function that does nothing with its scope.
    Ordinary,
    /// The function of `Ordinary`, called with a handshake.
    OrdinaryWithAHandshake,
    /// A function that spawns a task through `Server::spawn`.
    Spawning,
    /// A WebSocket function, called with a handshake.
    Websocket,
}

/// Whether the `ConnectionScope` of a dispatch had built its cancellation
/// channel.
#[derive(Debug, PartialEq)]
struct ChannelBuilt {
    /// When the body of the function sent the scope.
    in_the_body: bool,
    /// Once the response arrived and the future that the function gave to
    /// `Server::spawn`, if any, ran or was dropped.
    after_the_response_and_the_task: bool,
}

/// Whether the `ConnectionScope` of the dispatch of `called`, served by the
/// route of `handle_server_fns_with_context`, had built its cancellation
/// channel; `None` when the body of the function sent no scope.
fn the_channel_of_the_scope_of(called: Called) -> Option<ChannelBuilt> {
    support::runtime::run(move || async move {
        use support::wire::{self, Framing, MemoryPeer, Version};
        let (sender, mut receiver) = futures::channel::oneshot::channel();
        let (ran_sender, ran) = futures::channel::oneshot::channel();
        let sink = ScopeSink(Arc::new(Mutex::new(Some((sender, ran_sender)))));
        let mut peer = MemoryPeer::serve(NtexApp::new().route(
            "/api/{tail}*",
            crate::handle_server_fns_with_context(move || provide_context(sink.clone())),
        ))
        .await;
        let call = match called {
            Called::Ordinary => {
                support::http::Call::get(ScopeOfAnOrdinaryCall::PATH).header("host", "example.test")
            }
            Called::OrdinaryWithAHandshake => support::ws::handshake(ScopeOfAnOrdinaryCall::PATH),
            Called::Spawning => support::http::Call::get(ScopeOfACallThatSpawns::PATH)
                .header("host", "example.test"),
            Called::Websocket => support::ws::handshake(ScopeOfAWebsocketCall::PATH),
        };
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        peer.response(&call).await;
        let seen = match receiver.try_recv().ok().flatten() {
            Some((in_the_body, scope)) => {
                // No later poll of a task of the function builds the channel
                // once its future ran or was dropped.
                let _ = support::runtime::within(
                    "the future that the function gave to Server::spawn running, or its drop",
                    ran,
                )
                .await;
                Some(ChannelBuilt {
                    in_the_body,
                    after_the_response_and_the_task: scope.has_a_channel(),
                })
            }
            None => None,
        };
        drop(peer);
        seen
    })
}

lets_expect! {
    expect(the_channel_of_the_scope_of(called)) as the_cancellation_channel_of_the_dispatch_of_a_server_function {
        let called = Called::Ordinary;
        to is_not_built_for_a_function_that_does_not_ask_for_it {
            equal(Some(ChannelBuilt { in_the_body: false, after_the_response_and_the_task: false }))
        }
        when the_call_is_a_handshake {
            let called = Called::OrdinaryWithAHandshake;
            to is_not_built_by_the_check_of_the_handshake {
                equal(Some(ChannelBuilt { in_the_body: false, after_the_response_and_the_task: false }))
            }
        }
        when the_function_spawns_a_task_through_the_backend {
            let called = Called::Spawning;
            to is_built_by_the_spawn {
                equal(Some(ChannelBuilt { in_the_body: false, after_the_response_and_the_task: true }))
            }
        }
        when the_function_is_a_websocket_function {
            let called = Called::Websocket;
            to is_built_before_the_body_of_the_function_runs {
                equal(Some(ChannelBuilt { in_the_body: true, after_the_response_and_the_task: true }))
            }
        }
    }
}
