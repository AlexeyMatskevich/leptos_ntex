//! Messages through a connection over the transport of
//! `ntex::io::testing`: the task that [`serve`] spawns, the exchange
//! that [`pump`] runs, the reads of [`poll_frame`] and the closing that
//! [`close`] does, with the stand in the places of the client and of the
//! server function; and what [`hand_over`] gives the input of the
//! function once an exchange ended. The closing of a connection whose
//! client still writes is also observed over TCP.

use super::*;
use crate::tests::support::{
    runtime,
    wire::{self, MemoryPeer, TcpPeer},
    ws as client,
};
use futures::StreamExt;
use lets_expect::*;
use ntex::io::{Io, testing::IoTest};
use server_fn::error::ServerFnError;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    task::Waker,
};

/// A connection that [`serve`] drives over the transport of
/// `ntex::io::testing`, made by [`Connection::new`].
struct Flow {
    /// The client, over the client half of the transport.
    peer: MemoryPeer,
    /// The server half of the transport.
    io: IoRef,
    /// The input of the server function.
    input: Input,
    /// The output of the server function.
    output: mpsc::Sender<Bytes>,
    /// The receiver of the `cancel` of the connection: [`serve`] drops
    /// that sender when [`hand_over`] returns, or with the task of the
    /// connection.
    ended: oneshot::Receiver<()>,
    /// The [`ScopeStop`] of the connection.
    stop: ScopeStop,
}

/// The connection that `config` describes for a function whose error
/// type is `ServerFnError`, which waits for at most [`A_LONG_CLOSING_WAIT`]
/// while it closes, with its task spawned by [`serve`] on the current
/// runtime.
fn flow(config: &LeptosServerFnConfig) -> Flow {
    let (client, server) = IoTest::create();
    flow_over(
        client,
        server,
        config,
        A_LONG_CLOSING_WAIT,
        ntex::SharedCfg::default(),
    )
}

/// [`flow`] whose server half has the configuration of [`pressing`].
fn pressing_flow(config: &LeptosServerFnConfig) -> Flow {
    let (client, server) = IoTest::create();
    flow_over(client, server, config, A_LONG_CLOSING_WAIT, pressing())
}

/// A closing wait that no step of the specifications that set it reaches:
/// ten minutes.
const A_LONG_CLOSING_WAIT: ntex::time::Millis = ntex::time::Millis(600_000);

/// The write watermark of [`pressing`].
const WRITE_WATERMARK: usize = 8 * 1024;

/// The configuration of a server half whose transport presses back on
/// writes once it holds [`WRITE_WATERMARK`] bytes of output.
fn pressing() -> ntex::SharedCfg {
    ntex::SharedCfg::new("pressing-stand")
        .add(ntex::io::IoConfig::new().set_write_backpressure(WRITE_WATERMARK))
        .build()
}

/// A message whose frame holds more bytes than [`WRITE_WATERMARK`].
fn over_the_write_watermark() -> Bytes {
    Bytes::from(vec![0; WRITE_WATERMARK])
}

/// [`flow`] over the halves `client` and `server` of a transport, whose
/// server half has the configuration `shared`, and whose connection waits
/// for at most `closing_wait` while it closes.
fn flow_over(
    client: IoTest,
    server: IoTest,
    config: &LeptosServerFnConfig,
    closing_wait: ntex::time::Millis,
    shared: ntex::SharedCfg,
) -> Flow {
    let Served {
        io,
        input,
        output,
        ended,
        stop,
    } = served(Io::new(server, shared), config, closing_wait);
    Flow {
        peer: MemoryPeer::over(client),
        io,
        input,
        output,
        ended,
        stop,
    }
}

/// What the server holds of a connection that [`served`] serves: the
/// fields of [`Flow`] without the client.
struct Served {
    io: IoRef,
    input: Input,
    output: mpsc::Sender<Bytes>,
    ended: oneshot::Receiver<()>,
    stop: ScopeStop,
}

/// The connection that `config` describes over `io` for a function whose
/// error type is `ServerFnError`, which waits for at most `closing_wait`
/// while it closes, with its task spawned by [`serve`] on the current
/// runtime.
fn served(io: Io, config: &LeptosServerFnConfig, closing_wait: ntex::time::Millis) -> Served {
    let server_half = io.get_ref();
    let (cancel, ended) = oneshot::channel();
    let stop = ScopeStop::default();
    let (mut connection, (input, output)) =
        Connection::new::<ServerFnError>(config, Some(cancel), stop.clone());
    connection.closing_wait = closing_wait;
    serve(io.boxed(), connection);
    Served {
        io: server_half,
        input,
        output,
        ended,
        stop,
    }
}

/// Awaits, as the named step `step` of `runtime::within`, a poll at
/// which `condition` holds. Nothing wakes the stand when the state that
/// `condition` reads changes, so each poll at which it does not hold
/// wakes the stand again and yields.
async fn reached(step: &'static str, mut condition: impl FnMut() -> bool) {
    runtime::within(
        step,
        poll_fn(|cx| {
            if condition() {
                Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }),
    )
    .await;
}

/// The number of messages that the client sends in
/// [`a_paused_consumer`] and in [`without_its_input`].
const SENT: u32 = 32;

/// The first byte of a final binary frame.
const FINAL_BINARY: u8 = 0x82;

/// The length of a frame of [`message`]: two header bytes, the mask and
/// four bytes of payload.
const MESSAGE_FRAME: usize = 10;

/// The number of output messages that the server function of
/// [`a_paused_consumer`] sends while its output is ready.
const READY_OUTPUT: usize = 4;

/// The payload size of each of those messages.
const READY_PAYLOAD: usize = 1024;

/// The length of the frame of a server that carries one of them: a header
/// of four bytes and the payload.
const READY_FRAME: usize = READY_PAYLOAD + 4;

/// What the server function of [`a_paused_consumer`] gives its output once
/// the input holds messages.
#[derive(Clone, Copy, Debug)]
enum Output {
    /// Nothing.
    Idle,
    /// [`READY_OUTPUT`] messages of [`READY_PAYLOAD`] bytes. Their frames
    /// hold fewer bytes than [`WRITE_WATERMARK`], so the transport takes
    /// writes after them.
    ReadyBelowTheWriteWatermark,
}

/// What the input of a connection did with the messages of a client
/// while the server function did not read them and after it did.
#[derive(Debug)]
struct PausedConsumer {
    /// The number of messages that the input held once it held one and
    /// `runtime::settle` returned.
    held: usize,
    /// The number of messages that the connection had decoded from the
    /// bytes of the client then: those that neither the transport nor the
    /// read buffer of the server half still held.
    taken: usize,
    /// The number of output messages whose frames the write buffer of the
    /// server half held then.
    encoded: usize,
    /// The index that each message of the input carried, in the order
    /// of the input; `u32::MAX` for an error or a message of another
    /// length.
    delivered: Vec<u32>,
    /// Whether the sender of [`Flow::ended`] was dropped after the server
    /// half of the transport was terminated and the input was read to its
    /// end.
    ended: bool,
}

/// Sends [`SENT`] messages, each carrying its index, over a
/// [`pressing_flow`] with `buffer` as `ws_channel_buffer`, gives the output what `output`
/// names once the input holds a message and the runtime settled, counts
/// the messages that the input holds, reads the input until a settled
/// runtime brings no more messages, and then terminates the server half of
/// the transport and reads the input to its end.
fn a_paused_consumer(buffer: usize, output: Output) -> PausedConsumer {
    runtime::run(move || async move {
        let mut flow = pressing_flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        for index in 0..SENT {
            flow.peer
                .send(&client::client_frame(FINAL_BINARY, &index.to_be_bytes()));
        }
        reached("a message in the input", || flow.input.size_hint().0 > 0).await;
        runtime::settle().await;
        if let Output::ReadyBelowTheWriteWatermark = output {
            for _ in 0..READY_OUTPUT {
                runtime::within(
                    "the output taking a message",
                    futures::SinkExt::send(&mut flow.output, Bytes::from(vec![0; READY_PAYLOAD])),
                )
                .await
                .expect("the output stays open while the transport does");
            }
            runtime::settle().await;
            assert!(
                !flow.io.is_wr_backpressure(),
                "the frames of the output stay below the write watermark"
            );
        }
        let undecoded = flow.peer.untaken() + flow.io.with_read_dst(|bytes| bytes.len());
        let taken = SENT as usize - undecoded / MESSAGE_FRAME;
        let encoded = flow
            .io
            .with_write_src(|bytes| bytes.len())
            .expect("the transport is open")
            / READY_FRAME;
        let mut delivered = Vec::new();
        while let Ok(message) = flow.input.queue.try_recv() {
            delivered.push(index_of(&message));
        }
        let held = delivered.len();
        // Each read of the input makes room for more messages; the reads
        // end at the first round of the runtime that brings none.
        loop {
            runtime::settle().await;
            let before = delivered.len();
            while let Ok(message) = flow.input.queue.try_recv() {
                delivered.push(index_of(&message));
            }
            if delivered.len() == before {
                break;
            }
        }
        flow.io.terminate();
        while let Some(message) =
            runtime::within("the next item of the input", flow.input.next()).await
        {
            delivered.push(index_of(&message));
        }
        let ended = runtime::within("the end of the hand-over", &mut flow.ended)
            .await
            .is_err();
        PausedConsumer {
            held,
            taken,
            encoded,
            delivered,
            ended,
        }
    })
}

fn index_of(message: &Result<Bytes, Bytes>) -> u32 {
    message
        .as_ref()
        .ok()
        .and_then(|bytes| bytes.as_ref().try_into().ok())
        .map_or(u32::MAX, u32::from_be_bytes)
}

lets_expect! {
    expect(a_paused_consumer(buffer, output)) as a_paused_consumer {
        let buffer = 1;
        let output = Output::Idle;
        to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
        to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
        to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
        to ends_when_the_transport_is_terminated { have(ended) be_true }
        when the_function_has_output_ready {
            let output = Output::ReadyBelowTheWriteWatermark;
            to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
            to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
            to encodes_the_output_while_it_holds_a_message { have(encoded) equal(READY_OUTPUT) }
            to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
            to ends_when_the_transport_is_terminated { have(ended) be_true }
        }
        when the_channel_buffer_is_zero {
            let buffer = 0;
            to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
            to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
            to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
            to ends_when_the_transport_is_terminated { have(ended) be_true }
            when the_function_has_output_ready {
                let output = Output::ReadyBelowTheWriteWatermark;
                to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
                to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
                to encodes_the_output_while_it_holds_a_message { have(encoded) equal(READY_OUTPUT) }
                to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
                to ends_when_the_transport_is_terminated { have(ended) be_true }
            }
        }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
            to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
            to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
            to ends_when_the_transport_is_terminated { have(ended) be_true }
            when the_function_has_output_ready {
                let output = Output::ReadyBelowTheWriteWatermark;
                to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
                to takes_the_buffer_and_two_messages_from_the_client { have(taken) equal(buffer + 2) }
                to encodes_the_output_while_it_holds_a_message { have(encoded) equal(READY_OUTPUT) }
                to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
                to ends_when_the_transport_is_terminated { have(ended) be_true }
            }
        }
    }
}

/// The number of messages that the producer of
/// [`a_peer_that_stops_reading`] sends.
const PRODUCED: u32 = 64;

/// The size of each message of that producer, more than
/// [`WRITE_WATERMARK`], so that one frame makes the transport press back.
const MESSAGE_SIZE: usize = 16 * 1024;
const _: () = assert!(MESSAGE_SIZE > WRITE_WATERMARK);

/// The length of the frame of a server that carries a message of that
/// producer: a header of four bytes and the payload.
const PRODUCED_FRAME: usize = MESSAGE_SIZE + 4;

/// A message of that producer: its index in the first four bytes,
/// zeros after them.
fn produced(index: u32) -> Vec<u8> {
    let mut bytes = vec![0; MESSAGE_SIZE];
    bytes[..4].copy_from_slice(&index.to_be_bytes());
    bytes
}

/// The producer of [`a_peer_that_stops_reading`], as it reports itself.
#[derive(Default)]
struct Producer {
    /// The number of messages that the output took.
    sent: Cell<usize>,
    /// The wake of the last poll of the output, when the output was
    /// not ready at it.
    waiting: RefCell<Option<Arc<NotedWake>>>,
    finished: Cell<bool>,
}

impl Producer {
    /// Whether the producer has finished, or the output was not ready
    /// at its last poll and has not woken it since.
    fn stopped(&self) -> bool {
        self.finished.get()
            || self
                .waiting
                .borrow()
                .as_ref()
                .is_some_and(|wake| !wake.woken.load(Ordering::SeqCst))
    }
}

/// A waker that records that it woke `task`.
struct NotedWake {
    woken: AtomicBool,
    task: Waker,
}

impl futures::task::ArcWake for NotedWake {
    fn wake_by_ref(arc_self: &Arc<Self>) {
        arc_self.woken.store(true, Ordering::SeqCst);
        arc_self.task.wake_by_ref();
    }
}

/// What a server function that writes output saw while the client read
/// nothing, and what the client read once it did.
#[derive(Debug)]
struct StoppedPeer {
    /// The number of messages that the output had taken when the
    /// transport pressed back on writes while the producer was
    /// stopped, as [`Producer::stopped`] tells.
    sent: usize,
    /// The number of bytes in the write buffer of the transport then.
    encoded: usize,
    /// The index that each frame the client read carried, in order;
    /// `u32::MAX` for a frame shorter than four bytes.
    received: Vec<u32>,
    /// Whether each frame the client read was a final binary frame of
    /// `MESSAGE_SIZE` bytes with zeros after its index.
    intact: bool,
}

/// Produces [`PRODUCED`] messages of [`produced`] on a task of its own
/// over a [`pressing_flow`] with `buffer` as `ws_channel_buffer`, whose
/// client reads nothing until the transport presses back on writes while
/// the producer is stopped, and then reads them all.
fn a_peer_that_stops_reading(buffer: usize) -> StoppedPeer {
    runtime::run(move || async move {
        let Flow {
            mut peer,
            io,
            input: _input,
            mut output,
            ended: _ended,
            stop: _,
        } = pressing_flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        let producer = Rc::new(Producer::default());
        let reports = Rc::clone(&producer);
        ntex::rt::spawn(async move {
            for index in 0..PRODUCED {
                poll_fn(|cx| {
                    let wake = Arc::new(NotedWake {
                        woken: AtomicBool::new(false),
                        task: cx.waker().clone(),
                    });
                    let waker = futures::task::waker(Arc::clone(&wake));
                    let ready = output.poll_ready(&mut Context::from_waker(&waker));
                    *reports.waiting.borrow_mut() = ready.is_pending().then_some(wake);
                    ready
                })
                .await
                .and_then(|()| output.start_send(Bytes::from(produced(index))))
                .expect("the output stays open while the transport does");
                reports.sent.set(reports.sent.get() + 1);
            }
            reports.finished.set(true);
        });
        reached("the transport pressing back on a stopped producer", || {
            io.is_wr_backpressure() && producer.stopped()
        })
        .await;
        let sent = producer.sent.get();
        let encoded = io
            .with_write_src(|buffer| buffer.len())
            .expect("the transport is open");
        let frames = peer.frames(PRODUCED as usize).await;
        StoppedPeer {
            sent,
            encoded,
            received: frames
                .iter()
                .map(|frame| {
                    frame.payload.get(..4).map_or(u32::MAX, |prefix| {
                        u32::from_be_bytes(prefix.try_into().expect("four bytes"))
                    })
                })
                .collect(),
            intact: frames.iter().all(|frame| {
                frame.fin
                    && frame.opcode == ws::OpCode::Binary
                    && frame.payload.len() == MESSAGE_SIZE
                    && frame.payload[4..].iter().all(|byte| *byte == 0)
            }),
        }
    })
}

// The transport takes an output message only while it holds fewer than
// `WRITE_WATERMARK` bytes, so it holds at most one frame more than that.
lets_expect! {
    expect(a_peer_that_stops_reading(buffer)) as a_peer_that_stops_reading {
        let buffer = 1;
        to takes_the_buffer_and_one_reservation_before_the_producer_stops { have(sent) be_greater_or_equal_to(buffer + 1) }
        to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
        to holds_less_than_the_write_watermark_and_one_frame { have(encoded) be_less_or_equal_to(WRITE_WATERMARK - 1 + PRODUCED_FRAME) }
        to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
        to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to takes_the_buffer_and_one_reservation_before_the_producer_stops { have(sent) be_greater_or_equal_to(buffer + 1) }
            to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
            to holds_less_than_the_write_watermark_and_one_frame { have(encoded) be_less_or_equal_to(WRITE_WATERMARK - 1 + PRODUCED_FRAME) }
            to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
            to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        }
    }
}

/// What the input of a connection gave the server function, as a stand
/// reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    /// A message of four bytes, read as a big-endian index.
    Message(u32),
    /// A message of another length.
    Other,
    /// An error.
    Error,
}

fn seen(message: &Result<Bytes, Bytes>) -> Seen {
    match message {
        Ok(bytes) => <[u8; 4]>::try_from(bytes.as_ref()).map_or(Seen::Other, |index| {
            Seen::Message(u32::from_be_bytes(index))
        }),
        Err(_) => Seen::Error,
    }
}

/// The bytes of a final binary frame of a client that carries `index`.
fn message(index: u32) -> Vec<u8> {
    client::client_frame(FINAL_BINARY, &index.to_be_bytes())
}

/// What a client writes right before the end of its stream.
#[derive(Clone, Copy, Debug)]
enum Sent {
    /// A message that carries 0.
    OneMessage,
    /// Messages that carry 0 and 1, then a Close frame with code 1000.
    TwoMessagesAndAClose,
    /// A message that carries 0, then a binary frame with the RSV1 bit set.
    AMessageAndAnInvalidFrame,
    /// Messages that carry 0 to 4.
    FiveMessages,
    /// Messages that carry 0 to 4 and, once the runtime settled, one that
    /// carries 5.
    FiveMessagesThenOneMore,
}

impl Sent {
    /// The message that the client writes once the runtime settled after
    /// [`Sent::bytes`].
    fn later(self) -> Option<Vec<u8>> {
        match self {
            Self::FiveMessagesThenOneMore => Some(message(5)),
            _ => None,
        }
    }

    fn bytes(self) -> Vec<u8> {
        let frames = match self {
            Self::OneMessage => vec![message(0)],
            Self::TwoMessagesAndAClose => vec![
                message(0),
                message(1),
                client::client_frame(0x88, &1000_u16.to_be_bytes()),
            ],
            Self::AMessageAndAnInvalidFrame => {
                vec![message(0), client::client_frame(0xc2, b"x")]
            }
            Self::FiveMessages | Self::FiveMessagesThenOneMore => (0..5).map(message).collect(),
        };
        frames.concat()
    }
}

/// When the server function reads its input.
#[derive(Clone, Copy, Debug)]
enum Application {
    /// Once the client has written, until the input ends.
    Reading,
    /// Once the runtime settled after the end of the stream of the client,
    /// until the input ends.
    ReadingAfterTheEnd,
    /// Never: it drops its input before the client writes.
    Dropped,
}

/// What reached the server function from a client whose stream ended.
#[derive(Debug)]
struct Delivery {
    /// What the input gave, in order, until it ended; nothing when the
    /// function dropped its input.
    delivered: Vec<Seen>,
    /// Whether the sender of [`Flow::ended`] was dropped once the input
    /// ended, or once the function dropped it and the client wrote.
    ended: bool,
    /// For [`Application::ReadingAfterTheEnd`], whether that sender had
    /// been dropped before the function read its input.
    ended_before_reading: Option<bool>,
    /// For [`Application::ReadingAfterTheEnd`], whether ntex had released
    /// the server half of the transport, as `IoRef::is_closed` tells, before
    /// the function read its input.
    released_before_reading: Option<bool>,
}

/// Writes the bytes of `sent` on the client half of the transport of a
/// connection with 1 as `ws_channel_buffer` and then drops that half,
/// with no yield in between, so that the server half reads the end of
/// the stream after those bytes; a message that [`Sent::later`] gives is
/// written once the runtime settled, and the half is dropped once the
/// runtime settled again. The input is read as `application` tells; the
/// function keeps its output open without giving it a message.
fn before_the_end(sent: Sent, application: Application) -> Delivery {
    runtime::run(move || async move {
        let Flow {
            peer,
            io,
            mut input,
            output: _output,
            mut ended,
            stop: _,
        } = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(1));
        if let Application::Dropped = application {
            drop(input);
            peer.send(&sent.bytes());
            drop(peer);
            let ended = runtime::within("the end of the hand-over", &mut ended)
                .await
                .is_err();
            return Delivery {
                delivered: Vec::new(),
                ended,
                ended_before_reading: None,
                released_before_reading: None,
            };
        }
        peer.send(&sent.bytes());
        if let Some(later) = sent.later() {
            runtime::settle().await;
            peer.send(&later);
            runtime::settle().await;
        }
        drop(peer);
        let mut ended_before_reading = None;
        let mut released_before_reading = None;
        if let Application::ReadingAfterTheEnd = application {
            runtime::settle().await;
            ended_before_reading = Some(!matches!(ended.try_recv(), Ok(None)));
            released_before_reading = Some(io.is_closed());
        }
        let mut delivered = Vec::new();
        while let Some(message) = runtime::within("the next item of the input", input.next()).await
        {
            delivered.push(seen(&message));
        }
        let ended = runtime::within("the end of the hand-over", &mut ended)
            .await
            .is_err();
        Delivery {
            delivered,
            ended,
            ended_before_reading,
            released_before_reading,
        }
    })
}

lets_expect! {
    expect(before_the_end(sent, application)) as input_before_the_transport_ends {
        let sent = Sent::OneMessage;
        let application = Application::Reading;
        to delivers_the_message { have(delivered) equal(vec![Seen::Message(0)]) }
        to ends_the_hand_over_once_the_input_ended { have(ended) be_true }
        when two_messages_and_a_close_precede_the_end {
            let sent = Sent::TwoMessagesAndAClose;
            to delivers_both_messages { have(delivered) equal(vec![Seen::Message(0), Seen::Message(1)]) }
            to ends_the_hand_over_once_the_input_ended { have(ended) be_true }
        }
        when a_frame_is_invalid_after_a_valid_message {
            let sent = Sent::AMessageAndAnInvalidFrame;
            to delivers_the_message_then_the_error { have(delivered) equal(vec![Seen::Message(0), Seen::Error]) }
            to ends_the_hand_over_once_the_input_ended { have(ended) be_true }
        }
        when the_application_reads_only_after_the_transport_ended {
            let sent = Sent::FiveMessages;
            let application = Application::ReadingAfterTheEnd;
            to delivers_the_queue_and_the_held_message {
                have(delivered) equal(vec![Seen::Message(0), Seen::Message(1), Seen::Message(2)])
            }
            to does_not_end_the_hand_over_before_the_input_is_read { have(ended_before_reading) equal(Some(false)) }
            to releases_the_transport_before_the_input_is_read { have(released_before_reading) equal(Some(true)) }
            to ends_the_hand_over_once_the_input_ended { have(ended) be_true }
            when the_client_sends_another_message_while_the_connection_holds_one {
                let sent = Sent::FiveMessagesThenOneMore;
                to delivers_the_queue_and_the_held_message {
                    have(delivered) equal(vec![Seen::Message(0), Seen::Message(1), Seen::Message(2)])
                }
                to releases_the_transport_before_the_input_is_read { have(released_before_reading) equal(Some(true)) }
                to ends_the_hand_over_once_the_input_ended { have(ended) be_true }
            }
        }
        when the_application_dropped_its_input {
            let application = Application::Dropped;
            to ends_the_hand_over { have(ended) be_true }
        }
    }
}

/// Flags a timeout on the server half of the transport with
/// `IoRef::notify_timeout` right after [`serve`] spawned the task of the
/// connection, then sends messages that carry 0 and 1, the second once
/// the input gave the first, and returns what the input gave for each,
/// up to its end.
fn after_a_flagged_timeout() -> Vec<Seen> {
    runtime::run(|| async {
        let mut flow = flow(&LeptosServerFnConfig::new());
        flow.io.notify_timeout();
        let mut delivered = Vec::new();
        for index in 0..2 {
            flow.peer.send(&message(index));
            match runtime::within("the next item of the input", flow.input.next()).await {
                Some(message) => delivered.push(seen(&message)),
                None => break,
            }
        }
        delivered
    })
}

lets_expect! {
    expect(after_a_flagged_timeout()) as a_timeout_that_the_connection_did_not_arm {
        to keeps_the_exchange_going { equal(vec![Seen::Message(0), Seen::Message(1)]) }
    }
}

/// The client half and the boxed server half of a new transport of
/// `ntex::io::testing`; the server may write nothing to the client.
fn transport() -> (IoTest, IoBoxed) {
    transport_with(ntex::SharedCfg::default())
}

/// [`transport`] whose server half has the configuration `shared`.
fn transport_with(shared: ntex::SharedCfg) -> (IoTest, IoBoxed) {
    let (client, server) = IoTest::create();
    client.remote_buffer_cap(0);
    (client, Io::new(server, shared).boxed())
}

/// The codec of a connection with the default configuration.
fn codec() -> ConnectionCodec {
    connection_codec(LeptosServerFnConfig::new().payload_limit)
}

/// What a call of [`poll_frame`] returned, without its item or error.
#[derive(Debug, PartialEq, Eq)]
enum Polled {
    Item,
    Invalid,
    Gone,
    Again,
    Pending,
}

fn polled<T, E>(poll: Poll<Recv<T, E>>) -> Polled {
    match poll {
        Poll::Ready(Recv::Item(_)) => Polled::Item,
        Poll::Ready(Recv::Invalid(_)) => Polled::Invalid,
        Poll::Ready(Recv::Gone) => Polled::Gone,
        Poll::Ready(Recv::Again) => Polled::Again,
        Poll::Pending => Polled::Pending,
    }
}

/// What happened on a transport before a read of the server.
#[derive(Clone, Copy, Debug)]
enum BeforeTheRead {
    /// Nothing.
    Nothing,
    /// The client wrote a message.
    AMessage,
    /// The client wrote a binary frame with the RSV1 bit set.
    AnInvalidFrame,
    /// The client half was dropped.
    TheEndOfTheStream,
    /// `IoRef::notify_timeout` flagged a timeout on the server half.
    ATimeoutFlagged,
    /// The client wrote the first [`READ_WATERMARK`] bytes of a binary
    /// frame, which the server half read, and then the rest of it.
    AFrameAcrossTheReadWatermark,
}

/// Lets `before` happen to a transport whose client half is `client` and
/// whose server half is `io`, and waits until the server half took what the
/// client wrote, or read the end of its stream; returns the client half
/// unless `before` dropped it.
async fn arrived(before: BeforeTheRead, client: IoTest, io: &IoBoxed) -> Option<IoTest> {
    let taken = |client: &IoTest| client.remote_buffer(|bytes| bytes.is_empty());
    match before {
        BeforeTheRead::Nothing => {}
        BeforeTheRead::AMessage => client.write(message(0)),
        BeforeTheRead::AnInvalidFrame => client.write(client::client_frame(0xc2, b"x")),
        BeforeTheRead::TheEndOfTheStream => {
            drop(client);
            reached("the end of the stream of the client", || io.is_read_eof()).await;
            return None;
        }
        BeforeTheRead::ATimeoutFlagged => io.notify_timeout(),
        BeforeTheRead::AFrameAcrossTheReadWatermark => {
            let frame = client::client_frame(FINAL_BINARY, &[0; READ_WATERMARK]);
            let (first, rest) = frame.split_at(READ_WATERMARK);
            client.write(first);
            reached(
                "the server half taking the first bytes of the frame",
                || taken(&client),
            )
            .await;
            client.write(rest);
            return Some(client);
        }
    }
    reached("the server half taking the bytes of the client", || {
        taken(&client)
    })
    .await;
    Some(client)
}

/// What [`poll_frame`] returns on the server half of a [`transport`]
/// after `before`: for [`BeforeTheRead::Nothing`], at one call with a
/// waker that wakes no task; otherwise, once [`arrived`] returned, at the
/// first call that is ready, awaited as a named step.
fn first_read(before: BeforeTheRead) -> Polled {
    runtime::run(move || async move {
        let (client, io) = transport();
        let codec = codec();
        if let BeforeTheRead::Nothing = before {
            return polled(poll_frame(
                &io,
                &codec,
                &mut Context::from_waker(Waker::noop()),
            ));
        }
        let _client = arrived(before, client, &io).await;
        runtime::within(
            "a ready read",
            poll_fn(|cx| poll_frame(&io, &codec, cx).map(|recv| polled(Poll::Ready(recv)))),
        )
        .await
    })
}

// `poll_recv` asks ntex IO for more input itself, so a frame across the
// read watermark has a row only under the read of the closing wait.
lets_expect! {
    expect(first_read(before)) as the_read_of_one_frame {
        let before = BeforeTheRead::AMessage;
        to returns_the_frame { equal(Polled::Item) }
        when the_frame_is_invalid {
            let before = BeforeTheRead::AnInvalidFrame;
            to returns_the_error { equal(Polled::Invalid) }
        }
        when the_stream_of_the_peer_ended {
            let before = BeforeTheRead::TheEndOfTheStream;
            to reports_the_peer_gone { equal(Polled::Gone) }
        }
        when a_timeout_was_flagged {
            let before = BeforeTheRead::ATimeoutFlagged;
            to asks_for_another_read { equal(Polled::Again) }
        }
        when nothing_arrived {
            let before = BeforeTheRead::Nothing;
            to waits { equal(Polled::Pending) }
        }
    }
}

/// Starts a timer of one second on the server half of a [`transport`],
/// flags a timeout on it with `IoRef::notify_timeout`, stops the timer
/// with `IoRef::stop_timer`, and calls [`poll_frame`] with a waker that
/// wakes no task.
fn read_after_a_stopped_timer() -> Polled {
    runtime::run(|| async {
        let (_client, io) = transport();
        let codec = codec();
        io.start_timer(ntex::time::Seconds(1));
        io.notify_timeout();
        io.stop_timer();
        polled(poll_frame(
            &io,
            &codec,
            &mut Context::from_waker(Waker::noop()),
        ))
    })
}

lets_expect! {
    expect(read_after_a_stopped_timer()) as a_timeout_flagged_before_its_timer_stopped {
        to is_cleared_by_the_stop_of_the_timer { equal(Polled::Pending) }
    }
}

/// What a read did while the transport pressed back on writes.
#[derive(Debug)]
struct PressedBack {
    /// What [`poll_frame`] returned.
    first: Polled,
    /// Whether the waker of that call was woken once the client took the
    /// bytes of the server.
    woken: bool,
}

/// Fills the write buffer of the server half of a [`transport_with`]
/// [`pressing`] with [`WRITE_WATERMARK`] bytes, calls `poll_flush` with a
/// waker that wakes no task, calls [`poll_frame`] once with a
/// [`NotedWake`], then lets the client take up to 1 MiB and reads those
/// bytes.
fn a_read_while_writes_are_pressed_back() -> PressedBack {
    runtime::run(|| async {
        const WRITTEN: usize = WRITE_WATERMARK;
        let (client, io) = transport_with(pressing());
        let codec = codec();
        io.encode_slice(&[0; WRITTEN])
            .expect("the transport is open");
        let _ = io.poll_flush(&mut Context::from_waker(Waker::noop()), false);
        let wake = Arc::new(NotedWake {
            woken: AtomicBool::new(false),
            task: Waker::noop().clone(),
        });
        let waker = futures::task::waker(Arc::clone(&wake));
        let first = polled(poll_frame(&io, &codec, &mut Context::from_waker(&waker)));
        client.remote_buffer_cap(1 << 20);
        let mut taken = 0;
        while taken < WRITTEN {
            taken += runtime::within("the bytes of the server", client.read())
                .await
                .expect("the transport of ntex::io::testing reads without errors")
                .len();
        }
        PressedBack {
            first,
            woken: wake.woken.load(Ordering::SeqCst),
        }
    })
}

lets_expect! {
    expect(a_read_while_writes_are_pressed_back()) as a_read_while_writes_are_pressed_back {
        to waits_for_write_capacity { have(first) equal(Polled::Pending) }
        to is_woken_once_the_transport_takes_the_writes { have(woken) be_true }
    }
}

/// The configuration of a server half that presses back on writes as
/// [`pressing`] does and reads no more from the transport while its read
/// buffer holds [`READ_WATERMARK`] bytes.
fn pressing_and_reading() -> ntex::SharedCfg {
    ntex::SharedCfg::new("pressing-and-reading-stand")
        .add(
            ntex::io::IoConfig::new()
                .set_write_backpressure(WRITE_WATERMARK)
                .set_read_backpressure(READ_WATERMARK),
        )
        .build()
}

/// What two calls of [`poll_discarded`] returned.
#[derive(Debug)]
struct ClosingRead {
    /// What the first call returned.
    first: Polled,
    /// What the call after it returned once the runtime settled.
    next: Polled,
}

/// Fills the write buffer of the server half of a [`transport_with`]
/// [`pressing_and_reading`] with [`WRITE_WATERMARK`] bytes and calls
/// `poll_flush` with a waker that wakes no task, so that the transport
/// presses back on writes; lets `before` happen as [`arrived`] does; calls
/// [`poll_discarded`] with that waker; lets the runtime settle; and calls
/// it again.
fn a_read_of_the_closing_wait(before: BeforeTheRead) -> ClosingRead {
    runtime::run(move || async move {
        let (client, io) = transport_with(pressing_and_reading());
        let codec = codec();
        io.encode_slice(&[0; WRITE_WATERMARK])
            .expect("the transport is open");
        let _ = io.poll_flush(&mut Context::from_waker(Waker::noop()), false);
        assert!(io.is_wr_backpressure(), "the output presses back on writes");
        let _client = arrived(before, client, &io).await;
        let read = || {
            polled(poll_discarded(
                &io,
                &codec,
                &mut Context::from_waker(Waker::noop()),
            ))
        };
        let first = read();
        runtime::settle().await;
        ClosingRead {
            first,
            next: read(),
        }
    })
}

lets_expect! {
    expect(a_read_of_the_closing_wait(before)) as the_read_of_the_closing_wait_while_writes_are_pressed_back {
        let before = BeforeTheRead::AMessage;
        to returns_the_frame { have(first) equal(Polled::Item) }
        when the_frame_is_invalid {
            let before = BeforeTheRead::AnInvalidFrame;
            to returns_the_error { have(first) equal(Polled::Invalid) }
        }
        when the_stream_of_the_peer_ended {
            let before = BeforeTheRead::TheEndOfTheStream;
            to reports_the_peer_gone { have(first) equal(Polled::Gone) }
        }
        when a_timeout_was_flagged {
            let before = BeforeTheRead::ATimeoutFlagged;
            to waits { have(first) equal(Polled::Pending) }
        }
        when nothing_arrived {
            let before = BeforeTheRead::Nothing;
            to waits { have(first) equal(Polled::Pending) }
        }
        when a_frame_arrives_across_the_read_watermark {
            let before = BeforeTheRead::AFrameAcrossTheReadWatermark;
            to waits_for_the_rest_of_the_frame { have(first) equal(Polled::Pending) }
            to returns_the_frame_once_the_rest_arrived { have(next) equal(Polled::Item) }
        }
    }
}

/// What the client or the function does before an exchange ends.
#[derive(Clone, Copy, Debug)]
enum Departure {
    /// The client half is dropped.
    TheStreamEnds,
    /// The client writes messages that carry 0 to 4, then its half is
    /// dropped.
    TheStreamEndsBehindAFullInput,
    /// The client writes a Close frame with code 1000, then its half is
    /// dropped.
    ACloseThenTheStreamEnds,
    /// The client writes a binary frame with the RSV1 bit set.
    AnInvalidFrame,
    /// The function drops its output.
    TheOutputEnds,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::Panicked`], and then the function drops its output.
    TheScopeStopsThenTheOutputEnds,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::Panicked`] while the output stays open, and then the
    /// client writes a Close frame with code 1000.
    TheScopeStopsThenTheClientCloses,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::ScopeClosed`], and then the function drops its output.
    TheRequestScopeClosesThenTheOutputEnds,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::ScopeClosed`] while the output stays open, and then the
    /// client writes a Close frame with code 1000.
    TheRequestScopeClosesThenTheClientCloses,
}

/// The [`End`] that [`pump`] returns, awaited as a named step, over the
/// server half of a [`transport`] and the channels of a connection with 1
/// as `ws_channel_buffer` whose input nobody reads, once the client or
/// the function did as `departure` tells.
fn the_end_of_an_exchange(departure: Departure) -> End {
    runtime::run(move || async move {
        let (client, io) = transport();
        let stop = ScopeStop::default();
        let (connection, (_input, output)) = Connection::new::<ServerFnError>(
            &LeptosServerFnConfig::new().with_ws_channel_buffer(1),
            None,
            stop.clone(),
        );
        let mut client = Some(client);
        let mut output = Some(output);
        match departure {
            Departure::TheStreamEnds => drop(client.take()),
            Departure::TheStreamEndsBehindAFullInput => {
                let client = client.take().expect("the client half is held");
                client.write(Sent::FiveMessages.bytes());
                drop(client);
            }
            Departure::ACloseThenTheStreamEnds => {
                let client = client.take().expect("the client half is held");
                client.write(client::client_frame(0x88, &1000_u16.to_be_bytes()));
                drop(client);
            }
            Departure::AnInvalidFrame => {
                if let Some(client) = &client {
                    client.write(client::client_frame(0xc2, b"x"));
                }
            }
            Departure::TheOutputEnds => drop(output.take()),
            Departure::TheScopeStopsThenTheOutputEnds => {
                stop.mark(Stopped::Panicked);
                drop(output.take());
            }
            Departure::TheScopeStopsThenTheClientCloses => {
                stop.mark(Stopped::Panicked);
                if let Some(client) = &client {
                    client.write(client::client_frame(0x88, &1000_u16.to_be_bytes()));
                }
            }
            Departure::TheRequestScopeClosesThenTheOutputEnds => {
                stop.mark(Stopped::ScopeClosed);
                drop(output.take());
            }
            Departure::TheRequestScopeClosesThenTheClientCloses => {
                stop.mark(Stopped::ScopeClosed);
                if let Some(client) = &client {
                    client.write(client::client_frame(0x88, &1000_u16.to_be_bytes()));
                }
            }
        }
        let Connection {
            limit,
            input,
            output: from_output,
            ..
        } = connection;
        let codec = connection_codec(limit);
        runtime::within(
            "the end of the exchange",
            pump(&io, &codec, input, from_output, &stop),
        )
        .await
        .0
    })
}

lets_expect! {
    expect(the_end_of_an_exchange(departure)) as the_end_of_an_exchange {
        let departure = Departure::TheStreamEnds;
        to ends_without_a_close_frame { match_pattern!(End::Gone) }
        when the_input_is_full_when_the_stream_ends {
            let departure = Departure::TheStreamEndsBehindAFullInput;
            to ends_without_a_close_frame { match_pattern!(End::Gone) }
        }
        when the_peer_closes_before_its_stream_ends {
            let departure = Departure::ACloseThenTheStreamEnds;
            to ends_with_the_close_of_the_peer {
                match_pattern!(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None })))
            }
        }
        when a_frame_violates_the_protocol {
            let departure = Departure::AnInvalidFrame;
            to ends_with_the_violation {
                match_pattern!(End::Violation(ProtocolError::ReservedBits(_)))
            }
        }
        when the_output_of_the_function_ends {
            let departure = Departure::TheOutputEnds;
            to ends_with_the_output { match_pattern!(End::OutputFinished) }
        }
        when the_output_of_the_function_ends_after_a_stop_of_its_scope {
            let departure = Departure::TheScopeStopsThenTheOutputEnds;
            to ends_with_the_failure { match_pattern!(End::Stopped(Stopped::Panicked)) }
        }
        when the_peer_closes_after_a_stop_of_the_scope_while_the_output_is_open {
            let departure = Departure::TheScopeStopsThenTheClientCloses;
            to ends_with_the_close_of_the_peer {
                match_pattern!(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None })))
            }
        }
        when the_output_of_the_function_ends_after_the_close_of_its_request_scope {
            let departure = Departure::TheRequestScopeClosesThenTheOutputEnds;
            to ends_with_the_close_of_the_request_scope { match_pattern!(End::Stopped(Stopped::ScopeClosed)) }
        }
        when the_peer_closes_after_the_close_of_the_request_scope_while_the_output_is_open {
            let departure = Departure::TheRequestScopeClosesThenTheClientCloses;
            to ends_with_the_close_of_the_peer {
                match_pattern!(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None })))
            }
        }
    }
}

/// The payload limit of the connections of [`a_closing`].
const CLOSING_LIMIT: usize = 64;

/// The bytes that a client may take from the server half while the
/// runtime settles in [`a_closing`].
const CLOSING_ALLOWANCE: usize = 64 * 1024;

/// How the exchange of a connection ends.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// The client writes a Close frame with code 1000 and the description
    /// `bye`.
    TheClientCloses,
    /// The function drops its output.
    TheOutputEnds,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::Panicked`], and then the function drops its output.
    TheScopeStopsThenTheOutputEnds,
    /// The [`ScopeStop`] of the connection is marked with
    /// [`Stopped::ScopeClosed`], and then the function drops its output.
    TheRequestScopeClosesThenTheOutputEnds,
    /// The client writes the first fragment of a binary message, and the
    /// function drops its output once the server half has taken the bytes
    /// of that fragment from the transport.
    AFragmentThenTheOutputEnds,
    /// The client writes a binary frame with the RSV1 bit set.
    AFrameWithReservedBits,
    /// The client writes a text frame whose payload is the byte `0xff`.
    InvalidText,
    /// The client writes a binary frame of [`CLOSING_LIMIT`] + 1 bytes.
    AMessageOverTheLimit,
}

impl Ending {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::TheClientCloses => {
                client::client_frame(0x88, &[&1000_u16.to_be_bytes()[..], b"bye"].concat())
            }
            Self::TheOutputEnds
            | Self::TheScopeStopsThenTheOutputEnds
            | Self::TheRequestScopeClosesThenTheOutputEnds => Vec::new(),
            Self::AFragmentThenTheOutputEnds => client::client_frame(0x02, b"a"),
            Self::AFrameWithReservedBits => client::client_frame(0xc2, b"x"),
            Self::InvalidText => client::client_frame(0x81, &[0xff]),
            Self::AMessageOverTheLimit => {
                client::client_frame(FINAL_BINARY, &[0; CLOSING_LIMIT + 1])
            }
        }
    }
}

/// What happens once the client has read the Close frame of the server.
#[derive(Clone, Copy, Debug)]
enum Then {
    /// Nothing.
    TheClientStaysSilent,
    /// The client writes a Close frame with code 1000.
    TheClientAnswersWithAClose,
    /// The client writes a Ping frame.
    TheClientSendsAPing,
    /// The client writes a binary frame with the RSV1 bit set and then a
    /// Close frame with code 1000.
    TheClientSendsAnInvalidFrameThenAClose,
    /// The client writes the last fragment of a binary message and then a
    /// Close frame with code 1000.
    TheClientEndsAMessageThenCloses,
    /// The client writes the first fragment of a binary message and then a
    /// Close frame with code 1000.
    TheClientStartsAMessageThenCloses,
    /// A timeout is flagged on the server half of the transport with
    /// `IoRef::notify_timeout`.
    ATimeoutIsFlagged,
    /// The client half of the transport is dropped.
    TheStreamOfTheClientEnds,
}

impl Then {
    fn bytes(self) -> Vec<u8> {
        let close = client::client_frame(0x88, &1000_u16.to_be_bytes());
        match self {
            Self::TheClientAnswersWithAClose => close,
            Self::TheClientSendsAPing => client::client_frame(0x89, b"ping"),
            Self::TheClientSendsAnInvalidFrameThenAClose => {
                [client::client_frame(0xc2, b"x"), close].concat()
            }
            Self::TheClientEndsAMessageThenCloses => {
                [client::client_frame(0x80, b"b"), close].concat()
            }
            Self::TheClientStartsAMessageThenCloses => {
                [client::client_frame(0x02, b"c"), close].concat()
            }
            Self::TheClientStaysSilent
            | Self::ATimeoutIsFlagged
            | Self::TheStreamOfTheClientEnds => Vec::new(),
        }
    }
}

/// What a connection did while it closed.
#[derive(Debug)]
struct Closing {
    /// The Close frame of the server: the first frame that the client read
    /// once the exchange ended.
    goodbye: client::Frame,
    /// The bytes that the server half wrote after it, once `then`
    /// happened and the runtime settled.
    written_after: Vec<u8>,
    /// The number of bytes that the client wrote that the server half had
    /// not taken from the transport then.
    untaken: usize,
    /// Whether `IoRef::is_closed` held for the server half then: ntex had
    /// released its transport.
    closing: bool,
    /// Whether the server half had been dropped then, as it is once ntex
    /// terminated the transport.
    released: bool,
}

/// The Close frame of a server with `code` and `description`.
fn close_frame(code: u16, description: &str) -> client::Frame {
    client::Frame {
        fin: true,
        opcode: ws::OpCode::Close,
        payload: [&code.to_be_bytes()[..], description.as_bytes()].concat(),
    }
}

/// The Close frame of a server without a code.
fn close_frame_without_a_code() -> client::Frame {
    client::Frame {
        fin: true,
        opcode: ws::OpCode::Close,
        payload: Vec::new(),
    }
}

/// Ends the exchange of a connection with [`CLOSING_LIMIT`] as
/// `payload_limit` and [`A_LONG_CLOSING_WAIT`] as its closing wait, whose
/// function keeps its input without reading it, as `ending` tells; reads
/// the Close frame of the server as the client; lets `then` happen; lets
/// the client take up to [`CLOSING_ALLOWANCE`] bytes while the runtime
/// settles; and returns what the connection did.
fn a_closing(ending: Ending, then: Then) -> Closing {
    runtime::run(move || async move {
        let (client, server) = IoTest::create();
        let watch = client.clone();
        let Flow {
            peer,
            io,
            input: _input,
            output,
            ended: _ended,
            stop,
        } = flow_over(
            client,
            server,
            &LeptosServerFnConfig::new().with_payload_limit(CLOSING_LIMIT),
            A_LONG_CLOSING_WAIT,
            ntex::SharedCfg::default(),
        );
        let mut peer = Some(peer);
        let mut output = Some(output);
        match ending {
            Ending::TheOutputEnds => drop(output.take()),
            Ending::TheScopeStopsThenTheOutputEnds => {
                stop.mark(Stopped::Panicked);
                drop(output.take());
            }
            Ending::TheRequestScopeClosesThenTheOutputEnds => {
                stop.mark(Stopped::ScopeClosed);
                drop(output.take());
            }
            _ => {}
        }
        let goodbye = {
            let peer = peer.as_mut().expect("the client half is held");
            peer.send(&ending.bytes());
            if let Ending::AFragmentThenTheOutputEnds = ending {
                reached("the server taking every byte of the client", || {
                    peer.untaken() == 0
                })
                .await;
                drop(output.take());
            }
            peer.frames(1).await.remove(0)
        };
        match then {
            Then::ATimeoutIsFlagged => io.notify_timeout(),
            Then::TheStreamOfTheClientEnds => drop(peer.take()),
            then => peer
                .as_ref()
                .expect("the client half is held")
                .send(&then.bytes()),
        }
        watch.remote_buffer_cap(CLOSING_ALLOWANCE);
        runtime::settle().await;
        Closing {
            goodbye,
            written_after: watch.read_any().to_vec(),
            untaken: watch.remote_buffer(|bytes| bytes.len()),
            closing: io.is_closed(),
            released: watch.is_server_dropped(),
        }
    })
}

lets_expect! {
    expect(a_closing(ending, then)) as connection_closing {
        let then = Then::TheClientStaysSilent;
        when the_client_closed_first {
            let ending = Ending::TheClientCloses;
            to echoes_the_code_and_the_description { have(goodbye) equal(close_frame(1000, "bye")) }
            to closes_the_transport { have(closing) be_true }
            to releases_the_transport { have(released) be_true }
            to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
        }
        when the_output_of_the_function_finished {
            let ending = Ending::TheOutputEnds;
            to sends_a_close_without_a_code { have(goodbye) equal(close_frame_without_a_code()) }
            to keeps_the_transport_open_while_the_client_is_silent { have(closing) be_false }
            when the_client_answers_with_a_close {
                let then = Then::TheClientAnswersWithAClose;
                to closes_the_transport { have(closing) be_true }
                to releases_the_transport { have(released) be_true }
            }
            when the_client_sends_a_ping {
                let then = Then::TheClientSendsAPing;
                to keeps_the_transport_open { have(closing) be_false }
                to does_not_answer_it { have(written_after) equal(Vec::<u8>::new()) }
            }
            when the_client_sends_an_invalid_frame_then_a_close {
                let then = Then::TheClientSendsAnInvalidFrameThenAClose;
                to takes_the_bytes_of_the_client { have(untaken) equal(0) }
                to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
                to keeps_the_transport_open { have(closing) be_false }
            }
            when a_timeout_is_flagged_on_the_transport {
                let then = Then::ATimeoutIsFlagged;
                to keeps_the_transport_open { have(closing) be_false }
            }
            when the_stream_of_the_client_ends {
                let then = Then::TheStreamOfTheClientEnds;
                to releases_the_transport { have(released) be_true }
            }
        }
        when the_output_of_the_function_ended_after_a_stop_of_its_scope {
            let ending = Ending::TheScopeStopsThenTheOutputEnds;
            to sends_a_close_with_1011_and_no_reason { have(goodbye) equal(close_frame(1011, "")) }
            to keeps_the_transport_open_while_the_client_is_silent { have(closing) be_false }
            when the_client_answers_with_a_close {
                let then = Then::TheClientAnswersWithAClose;
                to closes_the_transport { have(closing) be_true }
                to releases_the_transport { have(released) be_true }
            }
            when the_client_sends_a_ping {
                let then = Then::TheClientSendsAPing;
                to keeps_the_transport_open { have(closing) be_false }
                to does_not_answer_it { have(written_after) equal(Vec::<u8>::new()) }
            }
            when the_stream_of_the_client_ends {
                let then = Then::TheStreamOfTheClientEnds;
                to releases_the_transport { have(released) be_true }
            }
        }
        when the_output_of_the_function_ended_after_the_close_of_its_request_scope {
            let ending = Ending::TheRequestScopeClosesThenTheOutputEnds;
            to sends_a_close_with_1001_and_no_reason { have(goodbye) equal(close_frame(1001, "")) }
            to keeps_the_transport_open_while_the_client_is_silent { have(closing) be_false }
            when the_client_answers_with_a_close {
                let then = Then::TheClientAnswersWithAClose;
                to closes_the_transport { have(closing) be_true }
                to releases_the_transport { have(released) be_true }
            }
            when the_client_sends_a_ping {
                let then = Then::TheClientSendsAPing;
                to keeps_the_transport_open { have(closing) be_false }
                to does_not_answer_it { have(written_after) equal(Vec::<u8>::new()) }
            }
            when the_stream_of_the_client_ends {
                let then = Then::TheStreamOfTheClientEnds;
                to releases_the_transport { have(released) be_true }
            }
        }
        when the_output_of_the_function_finished_while_a_message_of_the_client_was_open {
            let ending = Ending::AFragmentThenTheOutputEnds;
            to sends_a_close_without_a_code { have(goodbye) equal(close_frame_without_a_code()) }
            when the_client_ends_that_message_then_closes {
                let then = Then::TheClientEndsAMessageThenCloses;
                to closes_the_transport { have(closing) be_true }
                to releases_the_transport { have(released) be_true }
            }
            when the_client_starts_another_message_then_closes {
                let then = Then::TheClientStartsAMessageThenCloses;
                to keeps_the_transport_open { have(closing) be_false }
                to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
            }
        }
        when the_client_broke_the_protocol {
            let then = Then::TheClientAnswersWithAClose;
            when with_reserved_bits {
                let ending = Ending::AFrameWithReservedBits;
                to closes_with_1002 { have(goodbye) equal(close_frame(1002, "reserved frame bits without an extension")) }
                to takes_the_bytes_of_the_client { have(untaken) equal(0) }
                to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
                to keeps_the_transport_open_after_the_close_of_the_client { have(closing) be_false }
                when the_stream_of_the_client_ends {
                    let then = Then::TheStreamOfTheClientEnds;
                    to releases_the_transport { have(released) be_true }
                }
                when a_timeout_is_flagged_on_the_transport {
                    let then = Then::ATimeoutIsFlagged;
                    to keeps_the_transport_open { have(closing) be_false }
                }
            }
            when with_invalid_text {
                let ending = Ending::InvalidText;
                to closes_with_1007 { have(goodbye) equal(close_frame(1007, "text frame payload is not valid UTF-8")) }
                to takes_the_bytes_of_the_client { have(untaken) equal(0) }
                to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
                to keeps_the_transport_open_after_the_close_of_the_client { have(closing) be_false }
                when the_stream_of_the_client_ends {
                    let then = Then::TheStreamOfTheClientEnds;
                    to releases_the_transport { have(released) be_true }
                }
                when a_timeout_is_flagged_on_the_transport {
                    let then = Then::ATimeoutIsFlagged;
                    to keeps_the_transport_open { have(closing) be_false }
                }
            }
            when with_a_message_over_the_limit {
                let ending = Ending::AMessageOverTheLimit;
                to closes_with_1009 { have(goodbye) equal(close_frame(1009, "message exceeds limit of 64 bytes")) }
                to takes_the_bytes_of_the_client { have(untaken) equal(0) }
                to writes_nothing_after_the_close { have(written_after) equal(Vec::<u8>::new()) }
                to keeps_the_transport_open_after_the_close_of_the_client { have(closing) be_false }
                when the_stream_of_the_client_ends {
                    let then = Then::TheStreamOfTheClientEnds;
                    to releases_the_transport { have(released) be_true }
                }
                when a_timeout_is_flagged_on_the_transport {
                    let then = Then::ATimeoutIsFlagged;
                    to keeps_the_transport_open { have(closing) be_false }
                }
            }
        }
    }
}

/// How long [`the_close_for_the_client`] lets the client read up to the
/// end of the connection after the Close frame of the server: above the
/// short closing wait of its table and below [`A_LONG_CLOSING_WAIT`].
const END_CEILING: ntex::time::Millis = ntex::time::Millis(5_000);

/// What the client of a connection read once its exchange ended.
#[derive(Debug)]
struct ClientEnd {
    /// The Close frame of the server, when the client read it within
    /// [`END_CEILING`]; `None` otherwise.
    goodbye: Option<client::Frame>,
    /// The bytes that followed it up to the end of the connection, when
    /// the client read that end within [`END_CEILING`] after it; `None`
    /// otherwise.
    after_the_close: Option<Vec<u8>>,
}

/// Ends the exchange of a connection with `closing_wait` as its closing
/// wait, whose function keeps its input without reading it, as `ending`
/// tells, and reads as the client, for at most [`END_CEILING`] each, the
/// Close frame of the server and then up to the end of the connection;
/// the client writes nothing after `ending`.
fn the_close_for_the_client(ending: Ending, closing_wait: ntex::time::Millis) -> ClientEnd {
    runtime::run(move || async move {
        let (client, server) = IoTest::create();
        let Flow {
            mut peer,
            input: _input,
            output,
            ended: _ended,
            ..
        } = flow_over(
            client,
            server,
            &LeptosServerFnConfig::new(),
            closing_wait,
            ntex::SharedCfg::default(),
        );
        let mut output = Some(output);
        if let Ending::TheOutputEnds = ending {
            drop(output.take());
        }
        peer.send(&ending.bytes());
        let Ok(mut goodbye) = ntex::time::timeout(END_CEILING, peer.frames(1)).await else {
            return ClientEnd {
                goodbye: None,
                after_the_close: None,
            };
        };
        let ended = ntex::time::timeout(END_CEILING, peer.read_to_end()).await;
        ClientEnd {
            goodbye: Some(goodbye.remove(0)),
            after_the_close: ended.ok().map(|ended| ended.after_head),
        }
    })
}

lets_expect! {
    expect(the_close_for_the_client(ending, closing_wait)) as the_end_of_a_connection_for_its_client {
        when the_client_closed_first {
            let ending = Ending::TheClientCloses;
            let closing_wait = A_LONG_CLOSING_WAIT;
            to receives_the_echo_of_its_close { have(goodbye) equal(Some(close_frame(1000, "bye"))) }
            to sees_the_connection_end_after_the_echo_before_the_closing_wait {
                have(after_the_close) equal(Some(Vec::<u8>::new()))
            }
        }
        when the_output_of_the_function_finished_and_the_client_stays_silent {
            let ending = Ending::TheOutputEnds;
            let closing_wait = ntex::time::Millis(100);
            to receives_a_close_without_a_code { have(goodbye) equal(Some(close_frame_without_a_code())) }
            to sees_the_connection_end_after_the_closing_wait {
                have(after_the_close) equal(Some(Vec::<u8>::new()))
            }
        }
        when the_client_broke_the_protocol_and_stays_silent {
            let ending = Ending::AFrameWithReservedBits;
            let closing_wait = ntex::time::Millis(100);
            to receives_a_close_with_1002 {
                have(goodbye) equal(Some(close_frame(1002, "reserved frame bits without an extension")))
            }
            to sees_the_connection_end_after_the_closing_wait {
                have(after_the_close) equal(Some(Vec::<u8>::new()))
            }
        }
    }
}

/// The number of bytes that the client of [`written_through`] writes after
/// the server decided to end the exchange: far more than the 64 KiB at most
/// that ntex-net 4.15.2 reads from a socket and drops before it closes it.
const IN_FLIGHT: usize = 64 * 1024 * 1024;

/// The payload limit of the connections of [`written_through`].
const WIRE_LIMIT: usize = 64 * 1024;

/// How the server ends the exchange of [`written_through`] while the
/// client still writes.
#[derive(Clone, Copy, Debug)]
enum Unfinished {
    /// The client writes one binary message of [`IN_FLIGHT`] bytes, over
    /// [`WIRE_LIMIT`], and then finishes writing once it read a frame.
    AMessageOverTheLimit,
    /// The function drops its output as the connection is served; the
    /// client writes [`IN_FLIGHT`] bytes or more of binary messages of
    /// `WIRE_LIMIT / 2` bytes each and then a Close frame with code 1000,
    /// and does not finish writing.
    TheOutputEnds,
}

impl Unfinished {
    /// The bytes that the client writes.
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::AMessageOverTheLimit => client::client_frame(FINAL_BINARY, &vec![0; IN_FLIGHT]),
            Self::TheOutputEnds => {
                let message = client::client_frame(FINAL_BINARY, &vec![0; WIRE_LIMIT / 2]);
                [
                    message.repeat(IN_FLIGHT.div_ceil(message.len())),
                    client::client_frame(0x88, &1000_u16.to_be_bytes()),
                ]
                .concat()
            }
        }
    }

    /// Whether the client finishes writing once it read a frame.
    fn finishes_writing(self) -> bool {
        matches!(self, Self::AMessageOverTheLimit)
    }
}

/// What the client of [`written_through`] observed on its socket.
#[derive(Debug, PartialEq)]
struct WrittenThrough {
    /// The number of bytes that the socket took before a write failed;
    /// `None` when it took all of them.
    write_stopped_at: Option<usize>,
    /// The first frame of the server.
    goodbye: client::Frame,
    /// Whether the connection carried bytes after that frame:
    /// `wire::Ended::head` is `None` only when it carried none.
    carried_more: bool,
    /// How the connection ended after that frame.
    end: wire::End,
}

/// Serves, with [`served`] on a worker of the stand, a connection over a
/// TCP connection on the loopback interface with [`WIRE_LIMIT`] as
/// `payload_limit` and [`A_LONG_CLOSING_WAIT`] as its closing wait, whose
/// function keeps its input without reading it; has the client write
/// without reading as `unfinished` tells; reads as the client one frame
/// and then up to the end of the connection; and returns what the client
/// observed, or the message with which the stand failed the run, such as
/// for a connection that ended before that frame.
fn written_through(unfinished: Unfinished) -> Result<WrittenThrough, String> {
    std::panic::catch_unwind(move || {
        runtime::run(move || async move {
            let listener =
                std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port binds");
            // The handshake completes in the queue of the listener, so the
            // accept of the server does not block.
            let mut peer = TcpPeer::connect(
                listener
                    .local_addr()
                    .expect("a bound listener has an address"),
            );
            let _server = runtime::worker(move || async move {
                let (accepted, _) = listener.accept().expect("the listener accepts the client");
                let io = ntex::rt::from_tcp_stream(accepted, ntex::SharedCfg::default())
                    .expect("ntex takes the accepted stream");
                let served = served(
                    io,
                    &LeptosServerFnConfig::new().with_payload_limit(WIRE_LIMIT),
                    A_LONG_CLOSING_WAIT,
                );
                let _output = match unfinished {
                    Unfinished::AMessageOverTheLimit => Some(served.output),
                    Unfinished::TheOutputEnds => {
                        drop(served.output);
                        None
                    }
                };
                std::future::pending::<()>().await
            });
            let sent = peer.send(&unfinished.bytes());
            let goodbye = peer.frames(1).remove(0);
            if unfinished.finishes_writing() {
                peer.finish_writing();
            }
            let ended = peer.read_to_end(sent);
            WrittenThrough {
                write_stopped_at: ended.write_stopped_at,
                goodbye,
                carried_more: ended.head.is_some(),
                end: ended.end,
            }
        })
    })
    .map_err(|payload| match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(_) => "a failure whose payload is not a message".to_owned(),
    })
}

lets_expect! {
    expect(written_through(unfinished)) as a_connection_over_tcp_whose_client_still_writes_when_the_server_ends_the_exchange {
        when the_client_sends_a_message_over_the_limit {
            let unfinished = Unfinished::AMessageOverTheLimit;
            to takes_the_whole_message_and_ends_in_order_after_a_close_with_1009 {
                equal(Ok(WrittenThrough {
                    write_stopped_at: None,
                    goodbye: close_frame(1009, "message exceeds limit of 65536 bytes"),
                    carried_more: false,
                    end: wire::End::Eof,
                }))
            }
        }
        when the_output_of_the_function_finished {
            let unfinished = Unfinished::TheOutputEnds;
            to takes_the_messages_up_to_the_close_of_the_client_and_ends_in_order_after_a_close_without_a_code {
                equal(Ok(WrittenThrough {
                    write_stopped_at: None,
                    goodbye: close_frame_without_a_code(),
                    carried_more: false,
                    end: wire::End::Eof,
                }))
            }
        }
    }
}

/// The bytes of the Close frame without a code that a server writes.
const CLOSE_WITHOUT_A_CODE: [u8; 2] = [0x88, 0x00];

/// The bytes of a Close frame of a server with `code` and `description`,
/// whose payload is shorter than 126 bytes.
fn close_bytes(code: u16, description: &str) -> Vec<u8> {
    let payload = [&code.to_be_bytes()[..], description.as_bytes()].concat();
    let length = u8::try_from(payload.len()).expect("a payload shorter than 126 bytes");
    [vec![0x88, length], payload].concat()
}

/// A payload limit above 125 bytes for [`a_close`].
const A_LIMIT_ABOVE_125_BYTES: usize = 256;

/// What happens on a transport while [`close`] runs over its server half.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// Nothing.
    Nothing,
    /// The client writes a Close frame with code 1000.
    AClose,
    /// The client writes a Ping frame.
    APing,
    /// The client writes a Pong frame.
    APong,
    /// The client writes a text frame.
    AText,
    /// The client writes a binary frame.
    ABinary,
    /// The client writes a text message in three fragments: a first one, a
    /// continuation and a last one.
    AFragmentedText,
    /// The client writes a binary message in two fragments: a first one and
    /// a last one.
    AFragmentedBinary,
    /// The client writes a text frame whose payload is the byte `0xff`,
    /// which is not UTF-8.
    ATextThatIsNotUtf8,
    /// The client writes a binary frame of `payload_limit` + 1 bytes.
    ABinaryOverTheLimit,
    /// The client writes the first fragment of a binary message of
    /// `payload_limit` + 1 bytes.
    AFirstFragmentOverTheLimit,
    /// The client writes a binary message in two fragments of
    /// `payload_limit` / 2 + 1 bytes each: a first one and a last one.
    AFragmentedMessageOverTheLimit,
    /// The client writes a text message in two fragments whose payload, the
    /// byte `0xff` and then `a`, is not UTF-8.
    AFragmentedTextThatIsNotUtf8,
    /// The client writes the first fragment of a text message and then a
    /// complete text frame.
    AFragmentThenACompleteText,
    /// The client writes a binary frame of 126 bytes.
    ABinaryLongerThan125Bytes,
    /// The client writes the first fragment of a text message and then the
    /// first fragment of another one.
    AFragmentThenAnotherFirstFragment,
    /// The client writes a Ping frame of 126 bytes.
    APingLongerThan125Bytes,
    /// The client writes a Ping frame without the FIN bit.
    AFragmentedPing,
    /// The client writes a binary frame with the RSV1 bit set and then a
    /// Close frame with code 1000.
    AnInvalidFrameThenAClose,
    /// The client writes a Close frame with code 1000 whose reason is the
    /// byte `0xff`, which is not UTF-8, and then a Close frame with code
    /// 1000.
    ACloseWithAReasonThatIsNotUtf8ThenAClose,
    /// The client writes a continuation frame, while it has started no
    /// fragmented message, and then a Close frame with code 1000.
    ALoneContinuationThenAClose,
    /// A timeout is flagged on the server half with
    /// `IoRef::notify_timeout`.
    ATimeoutFlagged,
    /// The client half of the transport is dropped.
    TheEndOfTheStream,
    /// Reading the server half fails.
    AReadError,
    /// Writing the server half fails, from before [`close`] runs, so that
    /// the write of its Close frame fails.
    AWriteError,
    /// The client writes [`WRITTEN_ON`] bytes or more of binary frames of
    /// `payload_limit` bytes each, without a Close frame, and reads nothing.
    FramesWithoutReading,
}

/// The number of bytes at least that the client writes for
/// [`Event::FramesWithoutReading`].
const WRITTEN_ON: usize = 1024 * 1024;

impl Event {
    /// The bytes that the client writes for this event to a connection with
    /// `limit` as `payload_limit`.
    fn bytes(self, limit: usize) -> Vec<u8> {
        let close = client::client_frame(0x88, &1000_u16.to_be_bytes());
        match self {
            Self::AClose => close,
            Self::APing => client::client_frame(0x89, b"ping"),
            Self::APong => client::client_frame(0x8a, b"pong"),
            Self::AText => client::client_frame(0x81, b"text"),
            Self::ABinary => client::client_frame(FINAL_BINARY, b"binary"),
            Self::AFragmentedText => [
                client::client_frame(0x01, b"a"),
                client::client_frame(0x00, b"b"),
                client::client_frame(0x80, b"c"),
            ]
            .concat(),
            Self::AFragmentedBinary => [
                client::client_frame(0x02, b"a"),
                client::client_frame(0x80, b"b"),
            ]
            .concat(),
            Self::ATextThatIsNotUtf8 => client::client_frame(0x81, &[0xff]),
            Self::ABinaryOverTheLimit => client::client_frame(FINAL_BINARY, &vec![0; limit + 1]),
            Self::AFirstFragmentOverTheLimit => client::client_frame(0x02, &vec![0; limit + 1]),
            Self::AFragmentedMessageOverTheLimit => [
                client::client_frame(0x02, &vec![0; limit / 2 + 1]),
                client::client_frame(0x80, &vec![0; limit / 2 + 1]),
            ]
            .concat(),
            Self::AFragmentedTextThatIsNotUtf8 => [
                client::client_frame(0x01, &[0xff]),
                client::client_frame(0x80, b"a"),
            ]
            .concat(),
            Self::AFragmentThenACompleteText => [
                client::client_frame(0x01, b"a"),
                client::client_frame(0x81, b"text"),
            ]
            .concat(),
            Self::ABinaryLongerThan125Bytes => client::client_frame(FINAL_BINARY, &[0; 126]),
            Self::AFragmentThenAnotherFirstFragment => [
                client::client_frame(0x01, b"a"),
                client::client_frame(0x01, b"b"),
            ]
            .concat(),
            Self::APingLongerThan125Bytes => client::client_frame(0x89, &[0; 126]),
            Self::AFragmentedPing => client::client_frame(0x09, b"ping"),
            Self::AnInvalidFrameThenAClose => [client::client_frame(0xc2, b"x"), close].concat(),
            Self::ACloseWithAReasonThatIsNotUtf8ThenAClose => {
                [client::client_frame(0x88, &[0x03, 0xe8, 0xff]), close].concat()
            }
            Self::ALoneContinuationThenAClose => [client::client_frame(0x00, b"x"), close].concat(),
            Self::FramesWithoutReading => {
                let frame = client::client_frame(FINAL_BINARY, &vec![0; limit]);
                frame.repeat(WRITTEN_ON.div_ceil(frame.len()))
            }
            Self::Nothing
            | Self::ATimeoutFlagged
            | Self::TheEndOfTheStream
            | Self::AReadError
            | Self::AWriteError => Vec::new(),
        }
    }
}

/// What happens to the transport before [`close`] runs over its server half.
#[derive(Clone, Copy, Debug)]
enum Before {
    /// Nothing.
    Nothing,
    /// The client half of the transport is dropped.
    TheEndOfTheStream,
    /// Reading the server half fails.
    AReadError,
    /// Writing the server half fails at a write of a byte.
    AWriteError,
    /// The server half, which has the configuration of [`pressing`], holds
    /// one byte less than [`WRITE_WATERMARK`] of output, which the client
    /// does not take.
    OutputOneByteBelowTheWriteWatermark,
}

/// What the client writes once the runtime settled after the event of
/// [`a_close`].
#[derive(Clone, Copy, Debug)]
enum Next {
    /// Nothing.
    Nothing,
    /// A Close frame with code 1000.
    AClose,
}

/// What [`close`] did over the server half of a transport.
#[derive(Debug)]
struct Closed {
    /// Whether its future had returned.
    returned: bool,
    /// The bytes that the server half wrote to the client.
    written: Vec<u8>,
    /// Whether `IoRef::is_closed` held for the server half: ntex had
    /// released its transport.
    closing: bool,
    /// The number of bytes that the client wrote that the connection had
    /// not discarded: those that the transport or the read buffer of the
    /// server half still held.
    undiscarded: usize,
}

/// Lets `before` happen to a transport of `ntex::io::testing` and waits
/// until the server half read the end of the stream of the client after
/// [`Before::TheEndOfTheStream`], and until it is closed after a failure;
/// runs
/// [`close`] with `goodbye`, `wait`, [`A_LONG_CLOSING_WAIT`] and the codec
/// of a connection with `limit` as `payload_limit` over the server half, in
/// a task of its own that keeps the server half once `close` returned; lets
/// the runtime settle and, after
/// [`Before::OutputOneByteBelowTheWriteWatermark`], waits until the
/// transport presses back on writes; lets `event` happen; lets the runtime
/// settle again, or, after [`Event::FramesWithoutReading`], waits for at
/// most [`END_CEILING`] until the connection discarded every byte of the
/// client; unless `next` is [`Next::Nothing`], has the client write what it
/// names and lets the runtime settle once more; and returns what `close`
/// did by then.
fn a_close(
    before: Before,
    limit: usize,
    goodbye: Goodbye,
    wait: Wait,
    event: Event,
    next: Next,
) -> Closed {
    runtime::run(move || async move {
        let (client, server) = IoTest::create();
        let (allowance, shared) = match before {
            Before::OutputOneByteBelowTheWriteWatermark => (0, pressing()),
            _ => (CLOSING_ALLOWANCE, ntex::SharedCfg::default()),
        };
        client.remote_buffer_cap(allowance);
        // Each half of `ntex::io::testing` that is dropped ends the stream
        // of the other, so the client half is kept until the end, unless
        // `event` drops it.
        let watch = client.clone();
        let mut client = Some(client);
        if let Event::AWriteError = event {
            watch.write_error(std::io::Error::other("the write fails"));
        }
        let io = Io::new(server, shared);
        let server_half = io.get_ref();
        match before {
            Before::Nothing => {}
            Before::TheEndOfTheStream => drop(client.take()),
            Before::AReadError => watch.read_error(std::io::Error::other("the read fails")),
            Before::AWriteError => {
                watch.write_error(std::io::Error::other("the write fails"));
                server_half
                    .encode_slice(b"x")
                    .expect("the transport is open");
            }
            Before::OutputOneByteBelowTheWriteWatermark => {
                server_half
                    .encode_slice(&[0; WRITE_WATERMARK - 1])
                    .expect("the transport is open");
                assert!(
                    !server_half.is_wr_backpressure(),
                    "the output alone does not press back on writes"
                );
            }
        }
        match before {
            Before::Nothing | Before::OutputOneByteBelowTheWriteWatermark => {}
            // ntex IO still takes writes after the end of the stream of the
            // client.
            Before::TheEndOfTheStream => {
                reached("the end of the stream of the client", || {
                    server_half.is_read_eof()
                })
                .await;
            }
            Before::AReadError | Before::AWriteError => {
                reached("the transport stopping", || server_half.is_closed()).await;
            }
        }
        let returned = Rc::new(Cell::new(false));
        let kept = Rc::new(RefCell::new(None));
        ntex::rt::spawn({
            let returned = returned.clone();
            let kept = kept.clone();
            async move {
                let io = io.boxed();
                let codec = connection_codec(limit);
                close(&io, &codec, (goodbye, wait), A_LONG_CLOSING_WAIT).await;
                returned.set(true);
                *kept.borrow_mut() = Some(io);
            }
        });
        runtime::settle().await;
        if let Before::OutputOneByteBelowTheWriteWatermark = before {
            reached("the transport pressing back on writes", || {
                server_half.is_wr_backpressure()
            })
            .await;
        }
        match event {
            Event::ATimeoutFlagged => server_half.notify_timeout(),
            Event::TheEndOfTheStream => drop(client.take()),
            Event::AReadError => watch.read_error(std::io::Error::other("the read fails")),
            event => watch.write(event.bytes(limit)),
        }
        let undiscarded = || watch.remote_buffer(|bytes| bytes.len()) + server_half.read_dst_size();
        if let Event::FramesWithoutReading = event {
            // The leaf observes `undiscarded`, so this wait ends at the
            // ceiling instead of failing the step.
            let _ = ntex::time::timeout(
                END_CEILING,
                poll_fn(|cx| {
                    if undiscarded() == 0 {
                        Poll::Ready(())
                    } else {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                }),
            )
            .await;
        } else {
            runtime::settle().await;
        }
        if let Next::AClose = next {
            watch.write(client::client_frame(0x88, &1000_u16.to_be_bytes()));
            runtime::settle().await;
        }
        Closed {
            returned: returned.get(),
            written: watch.read_any().to_vec(),
            closing: server_half.is_closed(),
            undiscarded: undiscarded(),
        }
    })
}

// The rows of `Goodbye::Silent` and of `Wait::Nothing` have no event that
// happens while `close` runs: in them `close` has returned before it, as
// their leaves `returns_at_once` show. The frames of the client have rows
// under `Wait::PeerClose` alone: under `Wait::PeerEnd` the connection
// reads the bytes of the client with `Drain`, which decodes no frame. A
// Close that fills the write buffer has a row only for a client that writes
// on: it changes nothing for a silent one, and the other events have their
// rows under `the_read_of_the_closing_wait_while_writes_are_pressed_back`.
lets_expect! {
    expect(a_close(before, limit, goodbye, wait, event, next)) as connection_close {
        let before = Before::Nothing;
        let limit = CLOSING_LIMIT;
        let event = Event::Nothing;
        let next = Next::Nothing;
        when saying_nothing {
            let goodbye = Goodbye::Silent;
            when waiting_for_nothing {
                let wait = Wait::Nothing;
                to returns_at_once { have(returned) be_true }
                to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                to leaves_the_transport_open { have(closing) be_false }
            }
            when waiting_for_the_close_of_the_client {
                let wait = Wait::PeerClose;
                to returns_at_once { have(returned) be_true }
                to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                to leaves_the_transport_open { have(closing) be_false }
            }
            when waiting_for_the_end_of_the_client {
                let wait = Wait::PeerEnd;
                to returns_at_once { have(returned) be_true }
                to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                to leaves_the_transport_open { have(closing) be_false }
            }
        }
        when sending_a_close {
            let goodbye = Goodbye::Close(None);
            when waiting_for_nothing {
                let wait = Wait::Nothing;
                to writes_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                to returns_at_once { have(returned) be_true }
                to closes_the_transport { have(closing) be_true }
                when with_a_code_and_a_description {
                    let goodbye = Goodbye::Close(Some(CloseReason {
                        code: CloseCode::Normal,
                        description: Some("bye".to_owned()),
                    }));
                    to writes_the_close_with_them {
                        have(written) equal(vec![0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e'])
                    }
                }
                when writing_the_transport_fails {
                    let event = Event::AWriteError;
                    to returns { have(returned) be_true }
                    to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    to closes_the_transport { have(closing) be_true }
                }
                when the_stream_of_the_client_ended_before_the_close {
                    let goodbye = Goodbye::Close(Some(CloseReason {
                        code: CloseCode::Normal,
                        description: Some("bye".to_owned()),
                    }));
                    let before = Before::TheEndOfTheStream;
                    to returns { have(returned) be_true }
                    to writes_the_close { have(written) equal(vec![0x88, 0x05, 0x03, 0xe8, b'b', b'y', b'e']) }
                }
                when the_transport_stopped_before_the_close {
                    let goodbye = Goodbye::Close(Some(CloseReason {
                        code: CloseCode::Normal,
                        description: Some("bye".to_owned()),
                    }));
                    when reading_the_transport_failed {
                        let before = Before::AReadError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                    when writing_the_transport_failed {
                        let before = Before::AWriteError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                }
            }
            when waiting_for_the_close_of_the_client {
                let wait = Wait::PeerClose;
                to writes_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                to waits_while_the_client_is_silent { have(returned) be_false }
                to keeps_the_transport_open { have(closing) be_false }
                when the_client_answers_with_a_close {
                    let event = Event::AClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to returns { have(returned) be_true }
                    to closes_the_transport { have(closing) be_true }
                }
                when the_client_sends_a_ping {
                    let event = Event::APing;
                    to waits { have(returned) be_false }
                    to does_not_answer_it { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_sends_a_pong {
                    let event = Event::APong;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_sends_a_text_frame {
                    let event = Event::AText;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_sends_a_binary_frame {
                    let event = Event::ABinary;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_sends_a_fragmented_text_message {
                    let event = Event::AFragmentedText;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_sends_a_fragmented_binary_message {
                    let event = Event::AFragmentedBinary;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_client_fails_a_check_that_the_wait_applies {
                    when with_a_text_frame_that_is_not_utf_8 {
                        let event = Event::ATextThatIsNotUtf8;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_binary_frame_over_a_limit_below_125_bytes {
                        let event = Event::ABinaryOverTheLimit;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_first_fragment_over_the_limit {
                        let event = Event::AFirstFragmentOverTheLimit;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_fragmented_message_over_the_limit {
                        let event = Event::AFragmentedMessageOverTheLimit;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_fragmented_message_over_a_limit_above_125_bytes {
                        let limit = A_LIMIT_ABOVE_125_BYTES;
                        let event = Event::AFragmentedMessageOverTheLimit;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_fragmented_text_message_that_is_not_utf_8 {
                        let event = Event::AFragmentedTextThatIsNotUtf8;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_complete_text_frame_inside_a_fragmented_message {
                        let event = Event::AFragmentThenACompleteText;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_binary_frame_longer_than_125_bytes_and_the_limit {
                        let event = Event::ABinaryLongerThan125Bytes;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_binary_frame_over_a_limit_above_125_bytes {
                        let limit = A_LIMIT_ABOVE_125_BYTES;
                        let event = Event::ABinaryOverTheLimit;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_first_fragment_inside_a_fragmented_message {
                        let event = Event::AFragmentThenAnotherFirstFragment;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_control_frame_longer_than_125_bytes {
                        let event = Event::APingLongerThan125Bytes;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                    when with_a_fragmented_control_frame {
                        let event = Event::AFragmentedPing;
                        to waits { have(returned) be_false }
                        when the_client_closes_next {
                            let next = Next::AClose;
                            to waits { have(returned) be_false }
                            to keeps_the_transport_open { have(closing) be_false }
                            to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                        }
                    }
                }
                when the_client_sends_an_invalid_frame_then_a_close {
                    let event = Event::AnInvalidFrameThenAClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when the_client_sends_a_close_whose_reason_is_not_utf_8_then_a_close {
                    let event = Event::ACloseWithAReasonThatIsNotUtf8ThenAClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when the_client_sends_a_lone_continuation_then_a_close {
                    let event = Event::ALoneContinuationThenAClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when a_timeout_is_flagged_on_the_transport {
                    let event = Event::ATimeoutFlagged;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                    when the_client_closes_next {
                        let next = Next::AClose;
                        to returns { have(returned) be_true }
                        to closes_the_transport { have(closing) be_true }
                        to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    }
                }
                when the_stream_of_the_client_ends {
                    let event = Event::TheEndOfTheStream;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to returns { have(returned) be_true }
                    to closes_the_transport { have(closing) be_true }
                }
                when reading_the_transport_fails {
                    let event = Event::AReadError;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to returns { have(returned) be_true }
                    to closes_the_transport { have(closing) be_true }
                }
                when writing_the_transport_fails {
                    let event = Event::AWriteError;
                    to returns { have(returned) be_true }
                    to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    to closes_the_transport { have(closing) be_true }
                }
                when the_stream_of_the_client_ended_before_the_close {
                    let before = Before::TheEndOfTheStream;
                    to returns { have(returned) be_true }
                    to writes_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                }
                when the_transport_stopped_before_the_close {
                    when reading_the_transport_failed {
                        let before = Before::AReadError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                    when writing_the_transport_failed {
                        let before = Before::AWriteError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                }
                when the_close_fills_the_write_buffer {
                    let before = Before::OutputOneByteBelowTheWriteWatermark;
                    when the_client_writes_on_without_reading {
                        let event = Event::FramesWithoutReading;
                        to discards_the_bytes_of_the_client { have(undiscarded) equal(0) }
                    }
                }
            }
            when waiting_for_the_end_of_the_client {
                let wait = Wait::PeerEnd;
                to writes_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                to waits_while_the_client_is_silent { have(returned) be_false }
                to keeps_the_transport_open { have(closing) be_false }
                when the_client_answers_with_a_close {
                    let event = Event::AClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when the_client_sends_a_ping {
                    let event = Event::APing;
                    to waits { have(returned) be_false }
                    to does_not_answer_it { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                }
                when the_client_sends_an_invalid_frame_then_a_close {
                    let event = Event::AnInvalidFrameThenAClose;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when a_timeout_is_flagged_on_the_transport {
                    let event = Event::ATimeoutFlagged;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to waits { have(returned) be_false }
                    to keeps_the_transport_open { have(closing) be_false }
                }
                when the_stream_of_the_client_ends {
                    let event = Event::TheEndOfTheStream;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to returns { have(returned) be_true }
                    to closes_the_transport { have(closing) be_true }
                }
                when reading_the_transport_fails {
                    let event = Event::AReadError;
                    to writes_nothing_after_the_close { have(written) equal(CLOSE_WITHOUT_A_CODE.to_vec()) }
                    to returns { have(returned) be_true }
                    to closes_the_transport { have(closing) be_true }
                }
                when writing_the_transport_fails {
                    let event = Event::AWriteError;
                    to returns { have(returned) be_true }
                    to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    to closes_the_transport { have(closing) be_true }
                }
                when the_stream_of_the_client_ended_before_the_close {
                    let goodbye = Goodbye::Close(Some(CloseReason {
                        code: CloseCode::Protocol,
                        description: Some("reserved frame bits without an extension".to_owned()),
                    }));
                    let before = Before::TheEndOfTheStream;
                    to returns { have(returned) be_true }
                    to writes_the_close {
                        have(written) equal(close_bytes(1002, "reserved frame bits without an extension"))
                    }
                }
                when the_transport_stopped_before_the_close {
                    let goodbye = Goodbye::Close(Some(CloseReason {
                        code: CloseCode::Protocol,
                        description: Some("reserved frame bits without an extension".to_owned()),
                    }));
                    when reading_the_transport_failed {
                        let before = Before::AReadError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                    when writing_the_transport_failed {
                        let before = Before::AWriteError;
                        to returns { have(returned) be_true }
                        to writes_nothing { have(written) equal(Vec::<u8>::new()) }
                    }
                }
                when the_close_fills_the_write_buffer {
                    let before = Before::OutputOneByteBelowTheWriteWatermark;
                    when the_client_writes_on_without_reading {
                        let event = Event::FramesWithoutReading;
                        to discards_the_bytes_of_the_client { have(undiscarded) equal(0) }
                    }
                }
            }
        }
    }
}

/// Over a [`pressing_flow`] with 1 as `ws_channel_buffer` whose client
/// does not read: gives the output [`over_the_write_watermark`], which the
/// transport cannot write; once the transport presses back on writes, has the client send a
/// message that carries 0 and waits until the server half took its bytes;
/// drops the output; lets the client read that message; and returns what
/// the input gives up to its end. The connection takes the frame of the
/// client in the pass in which it finds the output ended.
fn a_message_taken_as_the_output_ends() -> Vec<Seen> {
    runtime::run(|| async {
        let Flow {
            mut peer,
            io,
            mut input,
            mut output,
            ended: _ended,
            stop: _,
        } = pressing_flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(1));
        output
            .try_send(over_the_write_watermark())
            .expect("the output has room");
        reached("the transport pressing back on writes", || {
            io.is_wr_backpressure()
        })
        .await;
        peer.send(&message(0));
        reached("the server taking every byte of the client", || {
            peer.untaken() == 0
        })
        .await;
        drop(output);
        let _ = peer.frames(1).await;
        let mut delivered = Vec::new();
        while let Some(message) = runtime::within("the next item of the input", input.next()).await
        {
            delivered.push(seen(&message));
        }
        delivered
    })
}

lets_expect! {
    expect(a_message_taken_as_the_output_ends()) as a_message_taken_as_the_output_ends {
        to reaches_the_input { equal(vec![Seen::Message(0)]) }
    }
}

/// What the client sends while the transport presses back on writes, in
/// [`an_output_ended_while_writes_are_pressed_back`].
#[derive(Clone, Copy, Debug)]
enum Pressed {
    /// Nothing.
    Nothing,
    /// A message that carries 0.
    AMessage,
    /// A Close frame with code 1000.
    AClose,
    /// A binary frame with the RSV1 bit set, which the codec refuses.
    AFrameThatTheCodecRefuses,
    /// A binary frame of [`CLOSING_LIMIT`] + 1 bytes, which the codec
    /// refuses for its size.
    AMessageOverTheLimit,
}

impl Pressed {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::Nothing => Vec::new(),
            Self::AMessage => message(0),
            Self::AClose => client::client_frame(0x88, &1000_u16.to_be_bytes()),
            Self::AFrameThatTheCodecRefuses => client::client_frame(0xc2, b"x"),
            Self::AMessageOverTheLimit => {
                client::client_frame(FINAL_BINARY, &[0; CLOSING_LIMIT + 1])
            }
        }
    }
}

/// What the client does once the function dropped the output, in
/// [`an_output_ended_while_writes_are_pressed_back`].
#[derive(Clone, Copy, Debug)]
enum Released {
    /// It lets the transport write to it.
    TakesWrites,
    /// It drops its half, so the stream of the client ends.
    EndsItsStream,
    /// Nothing: the transport keeps pressing back on writes.
    TakesNoWrites,
}

/// What happens to the [`ScopeStop`] of the connection before the output
/// ends, in [`an_output_ended_while_writes_are_pressed_back`].
#[derive(Clone, Copy, Debug)]
enum Scope {
    /// Nothing.
    Runs,
    /// It is marked with [`Stopped::Panicked`].
    Stops,
    /// It is marked with [`Stopped::ScopeClosed`].
    Closes,
}

/// What [`pump`] returned in [`an_output_ended_while_writes_are_pressed_back`].
#[derive(Debug)]
struct Found {
    /// The end of the exchange, or `None` when [`pump`] had not returned
    /// once the runtime settled.
    end: Option<End>,
    /// Whether ntex had read the end of the stream of the client, as
    /// `IoRef::is_read_eof` tells, when [`pump`] returned; `false` when it had
    /// not returned.
    stopped: bool,
}

/// Runs [`pump`], in a task of its own, over the server half of a
/// [`transport`] and the channels of a connection with 1 as
/// `ws_channel_buffer` and [`CLOSING_LIMIT`] as `payload_limit`, whose
/// input nobody reads and whose server half has the configuration of
/// [`pressing`]. Gives the output [`over_the_write_watermark`], which the
/// transport cannot write; once the transport presses back on writes, has
/// the client send what `pressed` names and waits until the server half
/// took its bytes; marks the [`ScopeStop`] of the connection as `scope`
/// names; drops the output; lets the client do what
/// `released` names; and returns what [`pump`] returned once the runtime
/// settled. While the transport presses
/// back on writes, no pass reads a frame, so the output ended before the
/// first pass that reads the bytes of the client.
fn an_output_ended_while_writes_are_pressed_back(
    pressed: Pressed,
    scope: Scope,
    released: Released,
) -> Found {
    runtime::run(move || async move {
        let (client, io) = transport_with(pressing());
        let server_half = io.get_ref();
        let stop = ScopeStop::default();
        let (connection, (_input, mut output)) = Connection::new::<ServerFnError>(
            &LeptosServerFnConfig::new()
                .with_ws_channel_buffer(1)
                .with_payload_limit(CLOSING_LIMIT),
            None,
            stop.clone(),
        );
        let Connection {
            limit,
            input,
            output: from_output,
            ..
        } = connection;
        let found = Rc::new(RefCell::new(None));
        ntex::rt::spawn({
            let found = found.clone();
            let stop = stop.clone();
            async move {
                let codec = connection_codec(limit);
                let (end, _) = pump(&io, &codec, input, from_output, &stop).await;
                *found.borrow_mut() = Some((end, io.is_read_eof()));
            }
        });
        output
            .try_send(over_the_write_watermark())
            .expect("the output has room");
        reached("the transport pressing back on writes", || {
            server_half.is_wr_backpressure()
        })
        .await;
        client.write(pressed.bytes());
        reached("the server taking every byte of the client", || {
            client.remote_buffer(|bytes| bytes.len()) == 0
        })
        .await;
        match scope {
            Scope::Runs => {}
            Scope::Stops => stop.mark(Stopped::Panicked),
            Scope::Closes => stop.mark(Stopped::ScopeClosed),
        }
        drop(output);
        match released {
            Released::TakesWrites => client.remote_buffer_cap(1 << 20),
            Released::EndsItsStream => drop(client),
            Released::TakesNoWrites => {}
        }
        runtime::settle().await;
        let (end, stopped) = found.borrow_mut().take().unzip();
        Found {
            end,
            stopped: stopped.unwrap_or(false),
        }
    })
}

// The rows are what the client sent and did once the output ended before
// the first pass that reads its bytes, and with which cause, if any, the
// `ScopeStop` of the connection was marked before the output ended. Apart
// from them, `pump` returns only at a failed encoding of an output message,
// and it encodes binary messages, which `ws::Codec` of ntex 4.13 refuses
// only after a Close frame or inside a fragmented message that it encodes.
lets_expect! {
    expect(an_output_ended_while_writes_are_pressed_back(pressed, scope, released)) as the_end_of_an_exchange_whose_output_ended_while_writes_were_pressed_back {
        let scope = Scope::Runs;
        let released = Released::TakesWrites;
        when the_client_sent_nothing {
            let pressed = Pressed::Nothing;
            to ends_with_the_output { have(end) match_pattern!(Some(End::OutputFinished)) }
        }
        when the_client_sent_a_message {
            let pressed = Pressed::AMessage;
            to ends_with_the_output { have(end) match_pattern!(Some(End::OutputFinished)) }
        }
        when the_client_sent_a_close {
            let pressed = Pressed::AClose;
            to ends_with_the_close_of_the_client {
                have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
            }
        }
        when the_client_sent_a_frame_that_the_codec_refuses {
            let pressed = Pressed::AFrameThatTheCodecRefuses;
            to ends_with_the_refusal {
                have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
            }
        }
        when the_client_sent_a_message_over_the_limit {
            let pressed = Pressed::AMessageOverTheLimit;
            to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
        }
        when the_stream_of_the_client_ends {
            let released = Released::EndsItsStream;
            when the_client_sent_nothing {
                let pressed = Pressed::Nothing;
                to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                to finds_the_transport_stopped { have(stopped) be_true }
            }
            when the_client_sent_a_message {
                let pressed = Pressed::AMessage;
                to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                to finds_the_transport_stopped { have(stopped) be_true }
            }
            when the_client_sent_a_close {
                let pressed = Pressed::AClose;
                to ends_with_the_close_of_the_client {
                    have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
                }
                to finds_the_transport_stopped { have(stopped) be_true }
            }
            when the_client_sent_a_frame_that_the_codec_refuses {
                let pressed = Pressed::AFrameThatTheCodecRefuses;
                to ends_with_the_refusal {
                    have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
                }
                to finds_the_transport_stopped { have(stopped) be_true }
            }
            when the_client_sent_a_message_over_the_limit {
                let pressed = Pressed::AMessageOverTheLimit;
                to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
                to finds_the_transport_stopped { have(stopped) be_true }
            }
        }
        when the_client_takes_no_writes {
            let released = Released::TakesNoWrites;
            when the_client_sent_nothing {
                let pressed = Pressed::Nothing;
                to does_not_end { have(end) match_pattern!(None) }
            }
            when the_client_sent_a_message {
                let pressed = Pressed::AMessage;
                to does_not_end { have(end) match_pattern!(None) }
            }
            when the_client_sent_a_close {
                let pressed = Pressed::AClose;
                to does_not_end { have(end) match_pattern!(None) }
            }
            when the_client_sent_a_frame_that_the_codec_refuses {
                let pressed = Pressed::AFrameThatTheCodecRefuses;
                to does_not_end { have(end) match_pattern!(None) }
            }
            when the_client_sent_a_message_over_the_limit {
                let pressed = Pressed::AMessageOverTheLimit;
                to does_not_end { have(end) match_pattern!(None) }
            }
        }
        when the_scope_of_the_function_stopped_before_the_output_ended {
            let scope = Scope::Stops;
            when the_client_sent_nothing {
                let pressed = Pressed::Nothing;
                to ends_with_the_failure { have(end) match_pattern!(Some(End::Stopped(Stopped::Panicked))) }
            }
            when the_client_sent_a_message {
                let pressed = Pressed::AMessage;
                to ends_with_the_failure { have(end) match_pattern!(Some(End::Stopped(Stopped::Panicked))) }
            }
            when the_client_sent_a_close {
                let pressed = Pressed::AClose;
                to ends_with_the_close_of_the_client {
                    have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
                }
            }
            when the_client_sent_a_frame_that_the_codec_refuses {
                let pressed = Pressed::AFrameThatTheCodecRefuses;
                to ends_with_the_refusal {
                    have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
                }
            }
            when the_client_sent_a_message_over_the_limit {
                let pressed = Pressed::AMessageOverTheLimit;
                to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
            }
            when the_stream_of_the_client_ends {
                let released = Released::EndsItsStream;
                when the_client_sent_nothing {
                    let pressed = Pressed::Nothing;
                    to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_message {
                    let pressed = Pressed::AMessage;
                    to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_close {
                    let pressed = Pressed::AClose;
                    to ends_with_the_close_of_the_client {
                        have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
                    }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_frame_that_the_codec_refuses {
                    let pressed = Pressed::AFrameThatTheCodecRefuses;
                    to ends_with_the_refusal {
                        have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
                    }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_message_over_the_limit {
                    let pressed = Pressed::AMessageOverTheLimit;
                    to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
            }
            when the_client_takes_no_writes {
                let released = Released::TakesNoWrites;
                when the_client_sent_nothing {
                    let pressed = Pressed::Nothing;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_message {
                    let pressed = Pressed::AMessage;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_close {
                    let pressed = Pressed::AClose;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_frame_that_the_codec_refuses {
                    let pressed = Pressed::AFrameThatTheCodecRefuses;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_message_over_the_limit {
                    let pressed = Pressed::AMessageOverTheLimit;
                    to does_not_end { have(end) match_pattern!(None) }
                }
            }
        }
        when the_request_scope_of_the_function_closed_before_the_output_ended {
            let scope = Scope::Closes;
            when the_client_sent_nothing {
                let pressed = Pressed::Nothing;
                to ends_with_the_close_of_the_request_scope { have(end) match_pattern!(Some(End::Stopped(Stopped::ScopeClosed))) }
            }
            when the_client_sent_a_message {
                let pressed = Pressed::AMessage;
                to ends_with_the_close_of_the_request_scope { have(end) match_pattern!(Some(End::Stopped(Stopped::ScopeClosed))) }
            }
            when the_client_sent_a_close {
                let pressed = Pressed::AClose;
                to ends_with_the_close_of_the_client {
                    have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
                }
            }
            when the_client_sent_a_frame_that_the_codec_refuses {
                let pressed = Pressed::AFrameThatTheCodecRefuses;
                to ends_with_the_refusal {
                    have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
                }
            }
            when the_client_sent_a_message_over_the_limit {
                let pressed = Pressed::AMessageOverTheLimit;
                to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
            }
            when the_stream_of_the_client_ends {
                let released = Released::EndsItsStream;
                when the_client_sent_nothing {
                    let pressed = Pressed::Nothing;
                    to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_message {
                    let pressed = Pressed::AMessage;
                    to ends_without_a_close_frame { have(end) match_pattern!(Some(End::Gone)) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_close {
                    let pressed = Pressed::AClose;
                    to ends_with_the_close_of_the_client {
                        have(end) match_pattern!(Some(End::PeerClosed(Some(CloseReason { code: CloseCode::Normal, description: None }))))
                    }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_frame_that_the_codec_refuses {
                    let pressed = Pressed::AFrameThatTheCodecRefuses;
                    to ends_with_the_refusal {
                        have(end) match_pattern!(Some(End::Violation(ProtocolError::ReservedBits(_))))
                    }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
                when the_client_sent_a_message_over_the_limit {
                    let pressed = Pressed::AMessageOverTheLimit;
                    to ends_with_the_refusal { have(end) match_pattern!(Some(End::Violation(ProtocolError::Overflow))) }
                    to finds_the_transport_stopped { have(stopped) be_true }
                }
            }
            when the_client_takes_no_writes {
                let released = Released::TakesNoWrites;
                when the_client_sent_nothing {
                    let pressed = Pressed::Nothing;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_message {
                    let pressed = Pressed::AMessage;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_close {
                    let pressed = Pressed::AClose;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_frame_that_the_codec_refuses {
                    let pressed = Pressed::AFrameThatTheCodecRefuses;
                    to does_not_end { have(end) match_pattern!(None) }
                }
                when the_client_sent_a_message_over_the_limit {
                    let pressed = Pressed::AMessageOverTheLimit;
                    to does_not_end { have(end) match_pattern!(None) }
                }
            }
        }
    }
}

/// The message that a full input of [`handed_over`] holds.
const QUEUED: &[u8] = b"queued";

/// The message that the exchange holds in [`handed_over`].
const HELD: &[u8] = b"held";

/// The input of a function as an exchange leaves it.
#[derive(Clone, Copy, Debug)]
enum Left {
    /// With room for two messages.
    WithRoom,
    /// With room for one message.
    WithRoomForOne,
    /// Holding [`QUEUED`], with room for no other message.
    Full,
    /// Whose receiver the function dropped.
    WithoutItsReceiver,
    /// `None`: the exchange found its receiver dropped.
    Gone,
}

/// What the receiver of an input gave while [`hand_over`] ran.
#[derive(Debug, PartialEq, Eq)]
struct Received {
    /// Its messages.
    messages: Vec<Result<Bytes, Bytes>>,
    /// Whether it ended after them.
    ended: bool,
}

/// What a receiver gives that ended after `messages`.
fn ended_after(messages: Vec<Result<Bytes, Bytes>>) -> Option<Received> {
    Some(Received {
        messages,
        ended: true,
    })
}

/// The terminal error of a function in [`handed_over`]: the bytes of its
/// description.
fn the_description(description: String) -> Bytes {
    Bytes::from(description)
}

/// `end` as a value of its own.
fn owned(end: &End) -> End {
    match end {
        End::Gone => End::Gone,
        End::PeerClosed(reason) => End::PeerClosed(reason.clone()),
        End::Violation(error) => End::Violation(*error),
        End::OutputFinished => End::OutputFinished,
        End::Stopped(cause) => End::Stopped(*cause),
    }
}

/// Hands over to the input that `left` describes, after `end`, `held` as
/// the message that the exchange held, with [`CLOSING_LIMIT`],
/// [`the_description`] and [`A_LONG_CLOSING_WAIT`], while the function
/// reads the input until it ends; returns what the function read once both
/// ended, or `None` when the input has no receiver.
fn handed_over(end: &End, held: Option<&'static [u8]>, left: Left) -> Option<Received> {
    let end = owned(end);
    runtime::run(move || async move {
        let (mut sender, queue) = match left {
            Left::WithRoom => mpsc::channel(1),
            _ => mpsc::channel(0),
        };
        if let Left::Full = left {
            sender
                .try_send(Ok(Bytes::from_static(QUEUED)))
                .expect("the input has room for one message");
        }
        let (done_tx, done) = oneshot::channel();
        let input = Input {
            queue,
            done: Some(done_tx),
        };
        let input = match left {
            Left::WithoutItsReceiver | Left::Gone => {
                drop(input);
                None
            }
            _ => Some(input),
        };
        let sender = match left {
            Left::Gone => None,
            _ => Some(sender),
        };
        let (_output, output) = mpsc::channel(0);
        let remainder = Remainder {
            input: sender,
            held: held.map(Bytes::from_static),
            output,
        };
        let handing = hand_over(
            remainder,
            &end,
            CLOSING_LIMIT,
            the_description,
            done,
            A_LONG_CLOSING_WAIT,
        );
        let Some(mut input) = input else {
            runtime::within("the return of the hand-over", handing).await;
            return None;
        };
        let reading = async {
            let mut messages = Vec::new();
            while let Some(message) = input.next().await {
                messages.push(message);
            }
            messages
        };
        let ((), messages) = runtime::within(
            "the return of the hand-over and the end of the input",
            futures::future::join(handing, reading),
        )
        .await;
        ended_after(messages)
    })
}

// The variants of `End` are the rows: `End` has no other (see its
// definition in `websocket.rs`).
lets_expect! {
    expect(handed_over(&end, held, left)) as the_input_that_an_exchange_leaves {
        let held: Option<&'static [u8]> = None;
        let left = Left::WithRoom;
        when the_peer_is_gone {
            let end = End::Gone;
            to ends_without_a_message { equal(ended_after(vec![])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_without_a_message { equal(ended_after(vec![])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_and_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
        }
        when the_peer_closed {
            let end = End::PeerClosed(None);
            to ends_without_a_message { equal(ended_after(vec![])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_without_a_message { equal(ended_after(vec![])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_and_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
        }
        when the_output_finished {
            let end = End::OutputFinished;
            to ends_without_a_message { equal(ended_after(vec![])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_without_a_message { equal(ended_after(vec![])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_and_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
        }
        when the_output_ended_after_a_stop_of_the_scope_of_the_function {
            let end = End::Stopped(Stopped::Panicked);
            to ends_without_a_message { equal(ended_after(vec![])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_without_a_message { equal(ended_after(vec![])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_and_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
        }
        when the_output_ended_after_the_close_of_the_request_scope_of_the_function {
            let end = End::Stopped(Stopped::ScopeClosed);
            to ends_without_a_message { equal(ended_after(vec![])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_without_a_message { equal(ended_after(vec![])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(HELD))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_and_the_held_message { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
        }
        when the_task_refused_a_frame {
            let end = End::Violation(ProtocolError::InvalidCloseCode(1006));
            to ends_after_the_terminal_error { equal(ended_after(vec![Err(Bytes::from_static(b"invalid close code"))])) }
            when the_input_has_room_for_one_message {
                let left = Left::WithRoomForOne;
                to ends_after_the_terminal_error { equal(ended_after(vec![Err(Bytes::from_static(b"invalid close code"))])) }
            }
            when the_input_is_full {
                let left = Left::Full;
                to ends_after_what_it_held_and_the_terminal_error { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Err(Bytes::from_static(b"invalid close code"))])) }
            }
            when the_function_dropped_the_receiver {
                let left = Left::WithoutItsReceiver;
                to not_panic
            }
            when the_exchange_found_the_receiver_dropped {
                let left = Left::Gone;
                to not_panic
            }
            when a_message_is_held {
                let held = Some(HELD);
                to ends_after_the_held_message_and_the_terminal_error { equal(ended_after(vec![Ok(Bytes::from_static(HELD)), Err(Bytes::from_static(b"invalid close code"))])) }
                when the_input_has_room_for_one_message {
                    let left = Left::WithRoomForOne;
                    to ends_after_the_held_message_and_the_terminal_error { equal(ended_after(vec![Ok(Bytes::from_static(HELD)), Err(Bytes::from_static(b"invalid close code"))])) }
                }
                when the_input_is_full {
                    let left = Left::Full;
                    to ends_after_what_it_held_the_held_message_and_the_terminal_error { equal(ended_after(vec![Ok(Bytes::from_static(QUEUED)), Ok(Bytes::from_static(HELD)), Err(Bytes::from_static(b"invalid close code"))])) }
                }
                when the_function_dropped_the_receiver {
                    let left = Left::WithoutItsReceiver;
                    to not_panic
                }
                when the_exchange_found_the_receiver_dropped {
                    let left = Left::Gone;
                    to not_panic
                }
            }
            // The failure gives the terminal error its description, and the
            // input takes the error whatever the failure, so the failures
            // other than the default one are not crossed with the input and
            // the held message.
            when by_an_unknown_opcode {
                let end = End::Violation(ProtocolError::InvalidOpcode(3));
                to ends_after_the_terminal_error { equal(ended_after(vec![Err(Bytes::from_static(b"unknown frame opcode"))])) }
            }
            when by_invalid_text {
                let end = End::Violation(ProtocolError::InvalidUtf8);
                to ends_after_the_terminal_error { equal(ended_after(vec![Err(Bytes::from_static(b"text frame payload is not valid UTF-8"))])) }
            }
            when by_a_message_over_the_limit {
                let end = End::Violation(ProtocolError::Overflow);
                to ends_after_the_terminal_error { equal(ended_after(vec![Err(Bytes::from_static(b"message exceeds limit of 64 bytes"))])) }
            }
        }
    }
}

/// What a function does with its input while [`hand_over`] waits.
#[derive(Clone, Copy, Debug)]
enum Reader {
    /// Reads it to its end and keeps it.
    ReadsItToItsEnd,
    /// Drops it.
    DropsIt,
}

/// What a function does with its output while [`hand_over`] waits, before
/// it does what [`Reader`] names with its input.
#[derive(Clone, Copy, Debug)]
enum Writer {
    /// Keeps it open without giving it a message.
    KeepsItOpen,
    /// Gives it [`GIVEN`] messages, one at a time with the runtime settled
    /// after each.
    GivesItMessages,
    /// Ends it.
    EndsIt,
}

/// The number of messages of [`Writer::GivesItMessages`]: more than an
/// output with 0 as its buffer takes from its one sender.
const GIVEN: usize = 3;

/// A short wait of [`hand_over`].
const A_SHORT_WAIT: ntex::time::Millis = ntex::time::Millis(100);

/// How long [`waiting`] waits for the return of [`hand_over`] once the
/// function did what [`Reader`] names: far above [`A_SHORT_WAIT`] and far
/// below [`A_LONG_CLOSING_WAIT`].
const RETURN_CEILING: ntex::time::Millis = ntex::time::Millis(5_000);

/// When [`hand_over`] returned, as [`waiting`] saw it.
#[derive(Debug)]
struct Waited {
    /// Whether it had returned before the function did what [`Reader`]
    /// names, once the function did what [`Writer`] names with its output
    /// and the runtime settled.
    returned_before_the_reader: bool,
    /// Whether it returned within [`RETURN_CEILING`] after that.
    returned: bool,
    /// The number of messages that the output took from the function.
    taken: usize,
}

/// What the function holds of a [`hand_over`] that [`handing_over`]
/// spawned.
struct Handed {
    /// The input of the function.
    input: Input,
    /// The output of the function.
    output: mpsc::Sender<Bytes>,
    /// The receiver that hears once `hand_over` returned.
    returned: oneshot::Receiver<()>,
}

/// Spawns [`hand_over`] with `wait` on the current runtime after an
/// exchange that ended at the stop of the transport and left an empty input
/// with room for one message and no held message.
fn handing_over(wait: ntex::time::Millis) -> Handed {
    let (sender, queue) = mpsc::channel(0);
    let (done_tx, done) = oneshot::channel();
    let input = Input {
        queue,
        done: Some(done_tx),
    };
    let (output_tx, output) = mpsc::channel(0);
    let remainder = Remainder {
        input: Some(sender),
        held: None,
        output,
    };
    let (returned_tx, returned) = oneshot::channel();
    ntex::rt::spawn(async move {
        hand_over(
            remainder,
            &End::Gone,
            CLOSING_LIMIT,
            the_description,
            done,
            wait,
        )
        .await;
        let _ = returned_tx.send(());
    });
    Handed {
        input,
        output: output_tx,
        returned,
    }
}

/// Runs [`hand_over`] as [`handing_over`] does, with
/// [`A_LONG_CLOSING_WAIT`]; the function does what `writer` names with its
/// output and then what `reader` names with its input.
fn waiting(reader: Reader, writer: Writer) -> Waited {
    runtime::run(move || async move {
        let Handed {
            mut input,
            output: mut output_tx,
            returned: mut returned_rx,
        } = handing_over(A_LONG_CLOSING_WAIT);
        let mut taken = 0;
        match writer {
            Writer::KeepsItOpen => {}
            Writer::GivesItMessages => {
                for _ in 0..GIVEN {
                    if output_tx.try_send(Bytes::from_static(b"out")).is_ok() {
                        taken += 1;
                    }
                    runtime::settle().await;
                }
            }
            Writer::EndsIt => output_tx.close_channel(),
        }
        runtime::settle().await;
        let returned_before_the_reader = matches!(returned_rx.try_recv(), Ok(Some(())));
        match reader {
            Reader::ReadsItToItsEnd => {
                while runtime::within("the next item of the input", input.next())
                    .await
                    .is_some()
                {}
            }
            Reader::DropsIt => drop(input),
        }
        let returned = ntex::time::timeout(RETURN_CEILING, returned_rx)
            .await
            .is_ok_and(|returned| returned.is_ok());
        Waited {
            returned_before_the_reader,
            returned,
            taken,
        }
    })
}

lets_expect! {
    expect(waiting(reader, writer)) as the_wait_of_a_hand_over {
        let reader = Reader::ReadsItToItsEnd;
        let writer = Writer::KeepsItOpen;
        to does_not_return_before_the_function_is_done_with_its_input { have(returned_before_the_reader) be_false }
        to returns_once_the_function_read_its_input_to_its_end { have(returned) be_true }
        when the_function_gives_its_output_messages {
            let writer = Writer::GivesItMessages;
            to takes_and_drops_each_of_them { have(taken) equal(GIVEN) }
            to does_not_return_before_the_function_is_done_with_its_input { have(returned_before_the_reader) be_false }
            to returns_once_the_function_read_its_input_to_its_end { have(returned) be_true }
        }
        when the_function_ends_its_output {
            let writer = Writer::EndsIt;
            to does_not_return_before_the_function_is_done_with_its_input { have(returned_before_the_reader) be_false }
            to returns_once_the_function_read_its_input_to_its_end { have(returned) be_true }
        }
        when the_function_drops_its_input {
            let reader = Reader::DropsIt;
            to does_not_return_before_the_function_is_done_with_its_input { have(returned_before_the_reader) be_false }
            to returns_once_the_function_dropped_its_input { have(returned) be_true }
        }
    }
}

/// Whether the two runs of [`hand_over`] of [`two_waits`] had returned.
#[derive(Debug, PartialEq, Eq)]
struct Passed {
    /// Whether the run with [`A_SHORT_WAIT`] returned within
    /// [`RETURN_CEILING`].
    after_the_short_wait: bool,
    /// Whether the run with [`A_LONG_CLOSING_WAIT`] had returned by then.
    during_the_long_wait: bool,
}

/// Runs [`hand_over`] twice on one runtime as [`handing_over`] does, first
/// with [`A_LONG_CLOSING_WAIT`] and then with [`A_SHORT_WAIT`], while the
/// function keeps both inputs without reading them and both outputs open;
/// awaits the return of the second for at most [`RETURN_CEILING`] and then,
/// with no yield, looks whether the first had returned.
fn two_waits() -> Passed {
    runtime::run(|| async {
        let Handed {
            input: _long_input,
            output: _long_output,
            returned: mut long_returned,
        } = handing_over(A_LONG_CLOSING_WAIT);
        let Handed {
            input: _short_input,
            output: _short_output,
            returned: short_returned,
        } = handing_over(A_SHORT_WAIT);
        let after_the_short_wait = ntex::time::timeout(RETURN_CEILING, short_returned)
            .await
            .is_ok_and(|returned| returned.is_ok());
        let during_the_long_wait = matches!(long_returned.try_recv(), Ok(Some(())));
        Passed {
            after_the_short_wait,
            during_the_long_wait,
        }
    })
}

lets_expect! {
    expect(two_waits()) as the_wait_of_a_hand_over_whose_function_keeps_its_input_without_reading_it {
        to returns_once_its_wait_passed_and_not_while_it_lasts {
            equal(Passed { after_the_short_wait: true, during_the_long_wait: false })
        }
    }
}

/// Runs [`hand_over`] with [`A_SHORT_WAIT`] after an exchange that ended
/// at a refused frame and left a full input that holds [`QUEUED`] and
/// [`HELD`] as the held message, while the function keeps its input without
/// reading it; once `hand_over` returned, within [`RETURN_CEILING`], reads
/// the input until it ends and returns what it gave, or `None` when
/// `hand_over` did not return by then.
fn left_when_the_wait_passed() -> Option<Received> {
    runtime::run(|| async {
        let (mut sender, queue) = mpsc::channel(0);
        sender
            .try_send(Ok(Bytes::from_static(QUEUED)))
            .expect("the input has room for one message");
        let (done_tx, done) = oneshot::channel();
        let mut input = Input {
            queue,
            done: Some(done_tx),
        };
        let (_output, output) = mpsc::channel(0);
        let remainder = Remainder {
            input: Some(sender),
            held: Some(Bytes::from_static(HELD)),
            output,
        };
        let end = End::Violation(ProtocolError::InvalidCloseCode(1006));
        let handing = hand_over(
            remainder,
            &end,
            CLOSING_LIMIT,
            the_description,
            done,
            A_SHORT_WAIT,
        );
        ntex::time::timeout(RETURN_CEILING, handing).await.ok()?;
        let mut messages = Vec::new();
        while let Some(message) = runtime::within("the next item of the input", input.next()).await
        {
            messages.push(message);
        }
        ended_after(messages)
    })
}

lets_expect! {
    expect(left_when_the_wait_passed()) as the_input_when_the_wait_of_a_hand_over_passed {
        to ends_after_what_it_held_without_the_held_message_and_the_terminal_error {
            equal(ended_after(vec![Ok(Bytes::from_static(QUEUED))]))
        }
    }
}

/// What a client writes right behind the messages it sent.
#[derive(Clone, Copy, Debug)]
enum Control {
    /// A Ping frame with the payload `ping`.
    APing,
    /// A Close frame with code 1001 and the reason `bye`.
    AClose,
}

impl Control {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::APing => client::client_frame(0x89, b"ping"),
            Self::AClose => {
                client::client_frame(0x88, &[&1001_u16.to_be_bytes()[..], b"bye"].concat())
            }
        }
    }
}

/// The bytes of a Pong frame of a server with the payload `ping`.
const PONG: [u8; 6] = [0x8a, 0x04, b'p', b'i', b'n', b'g'];

/// The bytes of a Close frame of a server with code 1001 and the reason
/// `bye`.
const CLOSE: [u8; 7] = [0x88, 0x05, 0x03, 0xe9, b'b', b'y', b'e'];

/// How many messages a client sends before its control frame, over a
/// connection with `buffer` as `ws_channel_buffer`.
#[derive(Clone, Copy, Debug)]
enum Ahead {
    /// `buffer + 1`: as many as the input holds.
    AsManyAsTheInputHolds,
    /// `buffer + 2`.
    OneMore,
}

/// What the server wrote to a client that sent messages and then a control
/// frame to a connection whose input nobody read.
#[derive(Debug)]
struct Answer {
    /// The bytes that the server wrote once it had taken every byte of the
    /// client, while the input was not read.
    before_reading: Vec<u8>,
    /// The bytes that it wrote after that, once one message of the input
    /// was read.
    after_one_read: Vec<u8>,
}

/// Sends the messages that `ahead` names and then `control` over a
/// connection with `buffer` as `ws_channel_buffer`, and reads what the
/// server writes before and after one message of the input is read.
fn a_control_frame_behind(buffer: usize, ahead: Ahead, control: Control) -> Answer {
    runtime::run(move || async move {
        let mut flow = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        let messages = match ahead {
            Ahead::AsManyAsTheInputHolds => buffer + 1,
            Ahead::OneMore => buffer + 2,
        };
        for index in 0..messages {
            flow.peer.send(&message(index as u32));
        }
        flow.peer.send(&control.bytes());
        reached("the server taking every byte of the client", || {
            flow.peer.untaken() == 0
        })
        .await;
        let before_reading = flow.peer.written_while_settling().await;
        let _ = flow.input.queue.try_recv();
        let after_one_read = flow.peer.written_while_settling().await;
        Answer {
            before_reading,
            after_one_read,
        }
    })
}

lets_expect! {
    expect(a_control_frame_behind(buffer, ahead, control)) as control_frames_while_the_application_does_not_read {
        let buffer = 1;
        let ahead = Ahead::AsManyAsTheInputHolds;
        let control = Control::APing;
        to answers_with_a_pong_before_the_input_is_read { have(before_reading) equal(PONG.to_vec()) }
        when the_control_frame_is_a_close {
            let control = Control::AClose;
            to answers_with_a_close_before_the_input_is_read { have(before_reading) equal(CLOSE.to_vec()) }
        }
        when the_channel_buffer_is_zero {
            let buffer = 0;
            to answers_with_a_pong_before_the_input_is_read { have(before_reading) equal(PONG.to_vec()) }
            when the_control_frame_is_a_close {
                let control = Control::AClose;
                to answers_with_a_close_before_the_input_is_read { have(before_reading) equal(CLOSE.to_vec()) }
            }
        }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to answers_with_a_pong_before_the_input_is_read { have(before_reading) equal(PONG.to_vec()) }
            when the_control_frame_is_a_close {
                let control = Control::AClose;
                to answers_with_a_close_before_the_input_is_read { have(before_reading) equal(CLOSE.to_vec()) }
            }
        }
        when one_more_message_precedes_the_control_frame {
            let ahead = Ahead::OneMore;
            to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
            to answers_with_a_pong_once_one_message_is_read { have(after_one_read) equal(PONG.to_vec()) }
            when the_control_frame_is_a_close {
                let control = Control::AClose;
                to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
                to answers_with_a_close_once_one_message_is_read { have(after_one_read) equal(CLOSE.to_vec()) }
            }
            when the_channel_buffer_is_zero {
                let buffer = 0;
                to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
                to answers_with_a_pong_once_one_message_is_read { have(after_one_read) equal(PONG.to_vec()) }
                when the_control_frame_is_a_close {
                    let control = Control::AClose;
                    to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
                    to answers_with_a_close_once_one_message_is_read { have(after_one_read) equal(CLOSE.to_vec()) }
                }
            }
            when the_channel_buffer_is_eight {
                let buffer = 8;
                to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
                to answers_with_a_pong_once_one_message_is_read { have(after_one_read) equal(PONG.to_vec()) }
                when the_control_frame_is_a_close {
                    let control = Control::AClose;
                    to writes_nothing_before_the_input_is_read { have(before_reading) equal(Vec::<u8>::new()) }
                    to answers_with_a_close_once_one_message_is_read { have(after_one_read) equal(CLOSE.to_vec()) }
                }
            }
        }
    }
}

/// When the function of [`without_its_input`] drops its input.
#[derive(Clone, Copy, Debug)]
enum Dropped {
    /// Before the client writes anything.
    BeforeTheClientWrites,
    /// Once the client has written, while the input is full and the
    /// connection holds the next message and reads no frame.
    WhileTheConnectionHoldsAMessage,
}

/// What happens on a connection after the messages of its client.
#[derive(Clone, Copy, Debug)]
enum Afterwards {
    /// Nothing.
    Nothing,
    /// The client writes a Ping frame with the payload `ping`.
    APing,
    /// The client writes a Close frame with code 1001 and the reason `bye`.
    AClose,
    /// The client writes a binary frame of [`CLOSING_LIMIT`] + 1 bytes.
    AMessageOverTheLimit,
    /// The function gives its output the message [`OUTPUT`].
    AnOutputMessage,
}

impl Afterwards {
    /// The frame that the client writes, if any.
    fn frame(self) -> Option<Vec<u8>> {
        match self {
            Self::Nothing | Self::AnOutputMessage => None,
            Self::APing => Some(Control::APing.bytes()),
            Self::AClose => Some(Control::AClose.bytes()),
            Self::AMessageOverTheLimit => {
                Some(client::client_frame(FINAL_BINARY, &[0; CLOSING_LIMIT + 1]))
            }
        }
    }
}

/// The output message of [`Afterwards::AnOutputMessage`].
const OUTPUT: &[u8] = b"out";

/// The bytes of the binary frame of a server that carries [`OUTPUT`].
const OUTPUT_FRAME: [u8; 5] = [0x82, 0x03, b'o', b'u', b't'];

/// What became of the bytes of a client of a connection whose function
/// dropped its input.
#[derive(Debug)]
struct Abandoned {
    /// The number of bytes of the client that the transport or the read
    /// buffer of the server half still held once the runtime settled after
    /// the messages of the client.
    undecoded: usize,
    /// The bytes that the server wrote to the client after the input was
    /// dropped, before and after what `next` of [`without_its_input`]
    /// names.
    written: Vec<u8>,
    /// Whether the server half of the transport was closed at the end.
    closed: bool,
}

impl Abandoned {
    /// The code of the Close frame that [`Abandoned::written`] holds, if it
    /// holds exactly one whole final Close frame that carries a code.
    fn close_code(&self) -> Option<u16> {
        match client::frame(&self.written)? {
            (frame, length)
                if length == self.written.len()
                    && frame.fin
                    && frame.opcode == ws::OpCode::Close =>
            {
                match frame.payload[..] {
                    [high, low, ..] => Some(u16::from_be_bytes([high, low])),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Sends [`SENT`] messages over a connection with 1 as
/// `ws_channel_buffer` and [`CLOSING_LIMIT`] as `payload_limit`, whose
/// function drops its input when `dropped` says and keeps its output open;
/// once the runtime settles, what `next` names happens, and the server
/// writes while the runtime settles again.
fn without_its_input(dropped: Dropped, next: Afterwards) -> Abandoned {
    runtime::run(move || async move {
        let mut flow = flow(
            &LeptosServerFnConfig::new()
                .with_ws_channel_buffer(1)
                .with_payload_limit(CLOSING_LIMIT),
        );
        let write = |peer: &MemoryPeer| {
            for index in 0..SENT {
                peer.send(&message(index));
            }
        };
        match dropped {
            Dropped::BeforeTheClientWrites => {
                drop(flow.input);
                write(&flow.peer);
            }
            Dropped::WhileTheConnectionHoldsAMessage => {
                write(&flow.peer);
                reached("the server taking every byte of the client", || {
                    flow.peer.untaken() == 0
                })
                .await;
                let before = flow.peer.written_while_settling().await;
                assert!(
                    before.is_empty() && flow.io.read_dst_size() > 0,
                    "the connection stops reading while the input is full"
                );
                drop(flow.input);
            }
        }
        let mut written = flow.peer.written_while_settling().await;
        let undecoded = flow.peer.untaken() + flow.io.read_dst_size();
        if let Some(frame) = next.frame() {
            flow.peer.send(&frame);
        }
        if let Afterwards::AnOutputMessage = next {
            flow.output
                .try_send(Bytes::from_static(OUTPUT))
                .expect("the output has room for a message");
        }
        written.extend(flow.peer.written_while_settling().await);
        Abandoned {
            undecoded,
            written,
            closed: flow.io.is_closed(),
        }
    })
}

// For a client of a function that dropped its input, the connection
// discards its messages and goes on with the exchange.
//
// Not opened: the buffer of the input channel, which decides nothing once
// the receiver is dropped; the end of the stream of the client and the end
// of the output, which `input_before_the_transport_ends` and
// `connection_closing` hold.
lets_expect! {
    expect(without_its_input(dropped, next)) as a_connection_whose_function_dropped_its_input {
        let dropped = Dropped::BeforeTheClientWrites;
        let next = Afterwards::Nothing;
        to takes_every_message_of_the_client { have(undecoded) equal(0) }
        to writes_the_client_nothing { have(written) equal(Vec::<u8>::new()) }
        to keeps_the_transport_open { have(closed) be_false }
        when the_client_sends_a_ping_next {
            let next = Afterwards::APing;
            to answers_with_a_pong { have(written) equal(PONG.to_vec()) }
        }
        when the_client_sends_a_close_next {
            let next = Afterwards::AClose;
            to answers_with_a_close { have(written) equal(CLOSE.to_vec()) }
        }
        when the_client_sends_a_message_over_the_limit_next {
            let next = Afterwards::AMessageOverTheLimit;
            to closes_with_1009 { have(close_code()) equal(Some(1009)) }
        }
        when the_function_gives_its_output_a_message_next {
            let next = Afterwards::AnOutputMessage;
            to writes_the_client_that_message { have(written) equal(OUTPUT_FRAME.to_vec()) }
        }
        when the_function_drops_it_while_the_connection_holds_a_message {
            let dropped = Dropped::WhileTheConnectionHoldsAMessage;
            to takes_every_message_of_the_client { have(undecoded) equal(0) }
            to writes_the_client_nothing { have(written) equal(Vec::<u8>::new()) }
            to keeps_the_transport_open { have(closed) be_false }
            when the_client_sends_a_ping_next {
                let next = Afterwards::APing;
                to answers_with_a_pong { have(written) equal(PONG.to_vec()) }
            }
            when the_client_sends_a_close_next {
                let next = Afterwards::AClose;
                to answers_with_a_close { have(written) equal(CLOSE.to_vec()) }
            }
            when the_client_sends_a_message_over_the_limit_next {
                let next = Afterwards::AMessageOverTheLimit;
                to closes_with_1009 { have(close_code()) equal(Some(1009)) }
            }
            when the_function_gives_its_output_a_message_next {
                let next = Afterwards::AnOutputMessage;
                to writes_the_client_that_message { have(written) equal(OUTPUT_FRAME.to_vec()) }
            }
        }
    }
}

/// What a client of [`output_beside_a_frame_of_the_client`] observed.
#[derive(Debug)]
struct Beside {
    /// The bytes that the server wrote once the function gave its output
    /// [`OUTPUT`], before the client wrote the rest of its frame.
    written: Vec<u8>,
    /// What the input gave once the client wrote the rest of its frame and
    /// the runtime settled.
    delivered: Vec<Seen>,
}

/// Over a [`flow`], the client writes the first `written_first` bytes of
/// the frame [`message`] of 0 and the server half takes them; the function
/// then gives its output [`OUTPUT`], the server writes while the runtime
/// settles, and the client writes the rest of the frame.
fn output_beside_a_frame_of_the_client(written_first: usize) -> Beside {
    runtime::run(move || async move {
        let mut flow = flow(&LeptosServerFnConfig::new());
        let frame = message(0);
        let (first, rest) = frame.split_at(written_first);
        if !first.is_empty() {
            flow.peer.send(first);
            reached("the server taking the first bytes of the frame", || {
                flow.peer.untaken() == 0
            })
            .await;
            let before = flow.peer.written_while_settling().await;
            assert!(
                before.is_empty() && flow.io.read_dst_size() == first.len(),
                "the read buffer of the server half holds the first bytes of the frame"
            );
        }
        flow.output
            .try_send(Bytes::from_static(OUTPUT))
            .expect("the output has room for a message");
        let written = flow.peer.written_while_settling().await;
        flow.peer.send(rest);
        flow.peer.written_while_settling().await;
        let mut delivered = Vec::new();
        while let Ok(message) = flow.input.queue.try_recv() {
            delivered.push(seen(&message));
        }
        Beside { written, delivered }
    })
}

/// What clients of [`output_beside_a_frame_of_the_client`] observed for
/// each beginning of the frame [`message`] of 0, from its first byte to its
/// first nine, in that order.
#[derive(Debug)]
struct Beginnings {
    /// [`Beside::written`] for each beginning.
    written: Vec<Vec<u8>>,
    /// [`Beside::delivered`] for each beginning.
    delivered: Vec<Vec<Seen>>,
}

/// [`output_beside_a_frame_of_the_client`] for each beginning of the frame
/// [`message`] of 0, each over a [`flow`] of its own.
fn output_beside_every_beginning_of_a_frame_of_the_client() -> Beginnings {
    let length = message(0).len();
    assert_eq!(length, 10, "the frame of the client takes ten bytes");
    let (written, delivered) = (1..length)
        .map(output_beside_a_frame_of_the_client)
        .map(|beside| (beside.written, beside.delivered))
        .unzip();
    Beginnings { written, delivered }
}

// For a client that writes a frame in parts, the connection encodes the
// output of the function while the frame is unfinished.
//
// The step of writing reads no frame, so the kind of the unfinished frame,
// a message or a control frame, is not opened; a whole Ping during output
// is `input_during_continuous_output`. Every beginning of a frame of ten
// bytes is opened, from one byte to nine. A beginning of a frame longer
// than the read watermark is not opened: what a read does with it is
// `a_frame_arrives_across_the_read_watermark` of
// `the_read_of_the_closing_wait_while_writes_are_pressed_back`.
lets_expect! {
    expect(output_beside_a_frame_of_the_client(written_first)) as output_while_a_frame_of_the_client_is_unfinished {
        let written_first = 0;
        to writes_the_client_that_message { have(written) equal(OUTPUT_FRAME.to_vec()) }
        to gives_the_input_the_message_once_the_frame_is_whole { have(delivered) equal(vec![Seen::Message(0)]) }
        when the_read_buffer_holds_a_beginning_of_the_frame {
            expect(output_beside_every_beginning_of_a_frame_of_the_client()) as at_every_beginning_from_one_byte_to_nine {
                to writes_the_client_that_message { have(written) equal(vec![OUTPUT_FRAME.to_vec(); 9]) }
                to gives_the_input_the_message_once_the_frame_is_whole { have(delivered) equal(vec![vec![Seen::Message(0)]; 9]) }
            }
        }
    }
}

/// The number of messages that the server function of
/// [`a_frame_during_output`] produces; it keeps its output open after the
/// last of them.
const STREAMED: usize = 32;

/// The payload size of each output message of that function. A frame of
/// a server takes a header of four bytes before a payload of 126 to 65535
/// bytes and one of ten bytes before a longer payload; the server half of
/// that connection presses back on writes once it holds
/// [`WRITE_WATERMARK`] bytes.
#[derive(Clone, Copy, Debug)]
enum Streamed {
    /// 1024 bytes.
    OneKibibyte,
    /// A frame of one byte less than [`WRITE_WATERMARK`].
    OneByteBelowTheWriteWatermark,
    /// A frame of [`WRITE_WATERMARK`] bytes.
    AtTheWriteWatermark,
    /// 1048576 bytes.
    OneMebibyte,
}

impl Streamed {
    fn payload(self) -> usize {
        match self {
            Self::OneKibibyte => 1024,
            Self::OneByteBelowTheWriteWatermark => WRITE_WATERMARK - 5,
            Self::AtTheWriteWatermark => WRITE_WATERMARK - 4,
            Self::OneMebibyte => 1 << 20,
        }
    }

    /// The length of the frame of a server that carries a message.
    fn frame(self) -> usize {
        match self {
            Self::OneMebibyte => self.payload() + 10,
            _ => self.payload() + 4,
        }
    }
}

/// What a client writes while the server function streams its output.
#[derive(Clone, Copy, Debug)]
enum Incoming {
    /// A Ping frame with the payload `ping`.
    Ping,
    /// A Close frame with code 1001 and the reason `bye`.
    Close,
    /// A message that carries 0, then a Ping frame with the payload `ping`.
    MessageThenPing,
}

impl Incoming {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::Ping => Control::APing.bytes(),
            Self::Close => Control::AClose.bytes(),
            Self::MessageThenPing => [message(0), Control::APing.bytes()].concat(),
        }
    }
}

/// Spawns a server function that sends [`STREAMED`] messages of
/// `streamed` to `output` as fast as `output` takes them and keeps
/// `output` open after them.
fn stream_output(mut output: mpsc::Sender<Bytes>, streamed: Streamed) {
    ntex::rt::spawn(async move {
        for _ in 0..STREAMED {
            if futures::SinkExt::send(&mut output, Bytes::from(vec![0; streamed.payload()]))
                .await
                .is_err()
            {
                return;
            }
        }
        std::future::pending::<()>().await;
    });
}

/// What a client read from a connection that streamed output while the
/// frames of the client arrived.
#[derive(Debug)]
struct DuringOutput {
    /// The number of output messages that the client read before the
    /// answer and that the connection encoded after the frames of the
    /// client arrived; `None` when the client read fewer output messages
    /// than the write buffer held then.
    encoded_after_the_arrival: Option<usize>,
    /// The opcode of the first frame that the client read after them
    /// that is not a binary frame.
    answer: ws::OpCode,
    /// What the input gave once the client read the answer.
    delivered: Vec<Seen>,
}

/// Streams [`STREAMED`] messages of `streamed` from the server function
/// of a [`pressing_flow`] with `buffer` as `ws_channel_buffer` whose client
/// reads nothing until the transport presses back on writes. The client then
/// writes `incoming`; once the server half has taken those bytes from the
/// transport, the output messages that its write buffer holds are counted,
/// and the client reads frames up to the first that is not binary.
fn a_frame_during_output(buffer: usize, streamed: Streamed, incoming: Incoming) -> DuringOutput {
    runtime::run(move || async move {
        let Flow {
            mut peer,
            io,
            mut input,
            output,
            ..
        } = pressing_flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        stream_output(output, streamed);
        reached("the transport pressing back on writes", || {
            io.is_wr_backpressure()
        })
        .await;
        peer.send(&incoming.bytes());
        reached("the server taking the bytes of the client", || {
            peer.untaken() == 0
        })
        .await;
        runtime::settle().await;
        let written = io
            .with_write_src(|buffer| buffer.len())
            .expect("the transport is open")
            / streamed.frame();
        let mut binaries: usize = 0;
        let answer = loop {
            let frame = peer.frames(1).await.remove(0);
            if frame.opcode == ws::OpCode::Binary {
                binaries += 1;
            } else {
                break frame.opcode;
            }
        };
        let mut delivered = Vec::new();
        while let Ok(message) = input.queue.try_recv() {
            delivered.push(seen(&message));
        }
        DuringOutput {
            encoded_after_the_arrival: binaries.checked_sub(written),
            answer,
            delivered,
        }
    })
}

lets_expect! {
    expect(a_frame_during_output(buffer, streamed, incoming)) as input_during_continuous_output {
        let buffer = 1;
        let streamed = Streamed::OneKibibyte;
        let incoming = Incoming::Ping;
        to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
        to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
        when the_frame_is_a_close {
            let incoming = Incoming::Close;
            to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
        }
        when the_channel_buffer_is_zero {
            let buffer = 0;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            when the_frame_is_a_close {
                let incoming = Incoming::Close;
                to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
                to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            }
        }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            when the_frame_is_a_close {
                let incoming = Incoming::Close;
                to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
                to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            }
        }
        when a_message_precedes_the_ping {
            let incoming = Incoming::MessageThenPing;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to encodes_one_output_message_after_the_message { have(encoded_after_the_arrival) equal(Some(1)) }
            to gives_the_message_to_the_input { have(delivered) equal(vec![Seen::Message(0)]) }
        }
        when the_output_frames_are_one_byte_below_the_write_watermark {
            let streamed = Streamed::OneByteBelowTheWriteWatermark;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            when the_frame_is_a_close {
                let incoming = Incoming::Close;
                to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
                to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            }
            when a_message_precedes_the_ping {
                let incoming = Incoming::MessageThenPing;
                to encodes_one_output_message_after_the_message { have(encoded_after_the_arrival) equal(Some(1)) }
                to gives_the_message_to_the_input { have(delivered) equal(vec![Seen::Message(0)]) }
            }
        }
        when the_output_frames_are_at_the_write_watermark {
            let streamed = Streamed::AtTheWriteWatermark;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            when the_frame_is_a_close {
                let incoming = Incoming::Close;
                to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
                to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            }
            when a_message_precedes_the_ping {
                let incoming = Incoming::MessageThenPing;
                to encodes_one_output_message_after_the_message { have(encoded_after_the_arrival) equal(Some(1)) }
                to gives_the_message_to_the_input { have(delivered) equal(vec![Seen::Message(0)]) }
            }
        }
        when the_output_messages_are_one_mebibyte {
            let streamed = Streamed::OneMebibyte;
            to answers_with_a_pong { have(answer) equal(ws::OpCode::Pong) }
            to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            when the_frame_is_a_close {
                let incoming = Incoming::Close;
                to answers_with_a_close { have(answer) equal(ws::OpCode::Close) }
                to answers_before_it_encodes_more_output { have(encoded_after_the_arrival) equal(Some(0)) }
            }
            when a_message_precedes_the_ping {
                let incoming = Incoming::MessageThenPing;
                to encodes_one_output_message_after_the_message { have(encoded_after_the_arrival) equal(Some(1)) }
                to gives_the_message_to_the_input { have(delivered) equal(vec![Seen::Message(0)]) }
            }
        }
    }
}

/// Sends `buffer + 2` messages over a connection with `buffer` as
/// `ws_channel_buffer` whose input nobody reads and whose server half has
/// the configuration of [`pressing`], then gives its output
/// [`over_the_write_watermark`], which its client does not read, and returns the
/// number of messages that the input gives once the transport presses back
/// on writes: those it holds, and those it holds after them once the
/// runtime settled.
fn a_held_message_while_writes_are_pressed_back(buffer: usize) -> usize {
    runtime::run(move || async move {
        let mut flow = pressing_flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        for index in 0..buffer + 2 {
            flow.peer.send(&message(index as u32));
        }
        reached("the server taking every byte of the client", || {
            flow.peer.untaken() == 0
        })
        .await;
        runtime::settle().await;
        flow.output
            .try_send(over_the_write_watermark())
            .expect("the output has room");
        reached("the transport pressing back on writes", || {
            flow.io.is_wr_backpressure()
        })
        .await;
        let mut delivered = 0;
        while flow.input.queue.try_recv().is_ok() {
            delivered += 1;
        }
        runtime::settle().await;
        while flow.input.queue.try_recv().is_ok() {
            delivered += 1;
        }
        delivered
    })
}

lets_expect! {
    expect(a_held_message_while_writes_are_pressed_back(buffer)) as a_held_message_while_the_client_does_not_read {
        let buffer = 1;
        to reaches_the_input_with_the_messages_before_it { equal(buffer + 2) }
        when the_channel_buffer_is_zero {
            let buffer = 0;
            to reaches_the_input_with_the_messages_before_it { equal(buffer + 2) }
        }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to reaches_the_input_with_the_messages_before_it { equal(buffer + 2) }
        }
    }
}

/// The number of messages of [`a_flood_while_the_input_is_not_read`].
const FLOODED: usize = 64;

/// The length of the frame of a client that carries one of them: a header
/// of eight bytes and 1024 bytes of payload.
const FLOODED_FRAME: usize = 1032;

/// The read watermark of [`reading`].
const READ_WATERMARK: usize = 8 * 1024;

/// The configuration of a server half whose ntex IO reads no more from the
/// transport while its read buffer holds [`READ_WATERMARK`] bytes.
fn reading() -> ntex::SharedCfg {
    ntex::SharedCfg::new("reading-stand")
        .add(ntex::io::IoConfig::new().set_read_backpressure(READ_WATERMARK))
        .build()
}

/// What a connection whose server half has the configuration of
/// [`reading`] took from a client that sent more than its input could hold.
#[derive(Debug)]
struct Flood {
    /// The number of bytes that the read buffer of the server half held
    /// once the client had sent every message.
    read_buffer: usize,
    /// The number of bytes that the transport still held then.
    untaken: usize,
    /// Whether ntex IO had read the end of the stream of the client, as
    /// `IoRef::is_read_eof` tells, or had released the server half of the
    /// transport, as `IoRef::is_closed` tells, once the client half was
    /// dropped after that and the runtime settled.
    end_seen_before_reading: bool,
    /// Whether the sender of [`Flow::ended`] was dropped once the client
    /// half was dropped after that and the runtime settled.
    ended_before_reading: bool,
    /// Whether it was dropped once the input was read to its end after
    /// that.
    ended_after_reading: bool,
}

/// Sends [`FLOODED`] messages of 1024 bytes, each in a frame of
/// [`FLOODED_FRAME`] bytes, over a connection with 1 as `ws_channel_buffer`
/// whose input nobody reads and whose server half has the configuration of
/// [`reading`], one at a time with the runtime settled after each, then
/// drops the client half and reads the input to its end. ntex IO reads no
/// more from the transport once a read has filled the read buffer to
/// [`READ_WATERMARK`]; a read takes at most the one frame that the
/// transport holds then.
fn a_flood_while_the_input_is_not_read() -> Flood {
    runtime::run(|| async {
        let (client, server) = IoTest::create();
        let Flow {
            peer,
            io,
            mut input,
            output: _output,
            mut ended,
            stop: _,
        } = flow_over(
            client,
            server,
            &LeptosServerFnConfig::new().with_ws_channel_buffer(1),
            A_LONG_CLOSING_WAIT,
            reading(),
        );
        for _ in 0..FLOODED {
            peer.send(&client::client_frame(FINAL_BINARY, &[0; 1024]));
            runtime::settle().await;
        }
        let untaken = peer.untaken();
        let read_buffer = io.with_read_dst(|bytes| bytes.len());
        drop(peer);
        runtime::settle().await;
        let end_seen_before_reading = io.is_read_eof() || io.is_closed();
        let ended_before_reading = !matches!(ended.try_recv(), Ok(None));
        while runtime::within("the next item of the input", input.next())
            .await
            .is_some()
        {}
        let ended_after_reading = runtime::within("the end of the exchange", &mut ended)
            .await
            .is_err();
        Flood {
            read_buffer,
            untaken,
            end_seen_before_reading,
            ended_before_reading,
            ended_after_reading,
        }
    })
}

lets_expect! {
    expect(a_flood_while_the_input_is_not_read()) as a_flood_while_the_input_is_not_read {
        to reads_up_to_the_read_watermark_of_ntex_io { have(read_buffer) be_greater_or_equal_to(READ_WATERMARK) }
        to stops_reading_within_one_frame_past_that_watermark { have(read_buffer) be_less_than(READ_WATERMARK + FLOODED_FRAME) }
        to leaves_the_rest_in_the_transport { have(untaken) be_greater_than(0) }
        to does_not_see_the_end_of_the_stream_before_the_input_is_read {
            have(end_seen_before_reading) be_false,
            have(ended_before_reading) be_false
        }
        to ends_once_the_input_is_read_to_its_end { have(ended_after_reading) be_true }
    }
}

/// How long the scenarios below wait for one answer of a connection
/// before they return what came: below the step deadline of the stand.
const ANSWER_CEILING: ntex::time::Millis = ntex::time::Millis(5_000);

/// The number of messages of a burst in [`a_burst`]: three times the
/// passes of one poll of the task of a connection, so that even a burst of
/// the function, while the task reads no frame of the client, uses up a
/// poll that the task woke itself for.
const BURST: u32 = 3 * PASSES_PER_POLL as u32;

/// The side of a connection that gives a burst at once.
#[derive(Clone, Copy, Debug)]
enum Burst {
    /// The client, with the frames of the burst in one write.
    FromTheClient,
    /// The server function, with the messages of the burst in its output.
    FromTheFunction,
}

/// The index that `frame` carries when it is a final binary frame of four
/// bytes, and `u32::MAX` otherwise.
fn binary_index(frame: &client::Frame) -> u32 {
    match <[u8; 4]>::try_from(frame.payload.as_slice()) {
        Ok(index) if frame.fin && frame.opcode == ws::OpCode::Binary => u32::from_be_bytes(index),
        _ => u32::MAX,
    }
}

/// Gives [`BURST`] messages, each carrying its index, at once from the side
/// that `from` names over a [`flow`] with [`BURST`] as `ws_channel_buffer`,
/// before the task of the connection first runs, and returns the index
/// that each message the other side received carried, in order, waiting
/// for each at most [`ANSWER_CEILING`]; `u32::MAX` for anything else.
fn a_burst(from: Burst) -> Vec<u32> {
    runtime::run(move || async move {
        let Flow {
            mut peer,
            mut input,
            mut output,
            ended: _ended,
            ..
        } = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(BURST as usize));
        let mut received = Vec::new();
        match from {
            Burst::FromTheClient => {
                peer.send(&(0..BURST).flat_map(message).collect::<Vec<_>>());
                while received.len() < BURST as usize {
                    match ntex::time::timeout(ANSWER_CEILING, input.next()).await {
                        Ok(Some(delivered)) => received.push(index_of(&delivered)),
                        Ok(None) | Err(_) => break,
                    }
                }
            }
            Burst::FromTheFunction => {
                for index in 0..BURST {
                    output
                        .try_send(Bytes::copy_from_slice(&index.to_be_bytes()))
                        .expect("the output has room for the burst");
                }
                while received.len() < BURST as usize {
                    let Ok(frames) = ntex::time::timeout(ANSWER_CEILING, peer.frames(1)).await
                    else {
                        break;
                    };
                    received.extend(frames.iter().map(binary_index));
                }
            }
        }
        received
    })
}

// The connection delivers each message of a burst that its receiver has
// room for, in order, for the application that serves the function.
lets_expect! {
    expect(a_burst(from)) as a_burst_that_its_receiver_has_room_for {
        let from = Burst::FromTheClient;
        to gives_the_input_every_message_in_order { equal((0..BURST).collect::<Vec<_>>()) }
        when the_function_sends_it {
            let from = Burst::FromTheFunction;
            to writes_the_client_every_message_in_order { equal((0..BURST).collect::<Vec<_>>()) }
        }
    }
}

/// The number of Pings of [`a_client_that_pings_without_reading`].
const PINGED: u32 = 192;

/// The payload size of each of those Pings, the most that RFC 6455 allows
/// for a control frame.
const PING_PAYLOAD: usize = 125;

/// The length of the Pong of a server for one of them: two header bytes
/// and the payload.
const PONG_FRAME: usize = PING_PAYLOAD + 2;
const _: () = assert!(PINGED as usize * PONG_FRAME > 2 * WRITE_WATERMARK);

/// The payload of the Ping of `index`: the index in the first four bytes,
/// zeros after them.
fn ping_payload(index: u32) -> Vec<u8> {
    let mut bytes = vec![0; PING_PAYLOAD];
    bytes[..4].copy_from_slice(&index.to_be_bytes());
    bytes
}

/// What a connection did with the Pings of a client that read nothing,
/// and what the client read once it did.
#[derive(Debug)]
struct UnreadPings {
    /// The number of bytes in the write buffer of the server half once the
    /// transport pressed back on writes, or [`ANSWER_CEILING`] passed, and
    /// the runtime settled.
    encoded: usize,
    /// The number of bytes in that write buffer once the client took as
    /// many bytes as leave half of [`WRITE_WATERMARK`] in it, and the
    /// buffer held the watermark again, or [`ANSWER_CEILING`] passed, and
    /// the runtime settled.
    resumed: usize,
    /// The index of the Ping that each frame the client read answered, in
    /// order; `u32::MAX` for a frame that is not a final Pong with the
    /// payload of that Ping.
    answers: Vec<u32>,
}

/// Sends [`PINGED`] Pings of [`ping_payload`] in one write over a
/// [`pressing_flow`] whose client reads nothing until the transport presses
/// back on writes, then takes as many of the answers as leave half of
/// [`WRITE_WATERMARK`] in the write buffer, and then reads the answers,
/// waiting for each at most [`ANSWER_CEILING`].
fn a_client_that_pings_without_reading() -> UnreadPings {
    runtime::run(|| async {
        let (client, server) = IoTest::create();
        let watch = client.clone();
        let Flow {
            mut peer,
            io,
            input: _input,
            output: _output,
            ended: _ended,
            stop: _,
        } = flow_over(
            client,
            server,
            &LeptosServerFnConfig::new(),
            A_LONG_CLOSING_WAIT,
            pressing(),
        );
        peer.send(
            &(0..PINGED)
                .flat_map(|index| client::client_frame(0x89, &ping_payload(index)))
                .collect::<Vec<_>>(),
        );
        let _ = ntex::time::timeout(
            ANSWER_CEILING,
            reached("the transport pressing back on writes", || {
                io.is_wr_backpressure()
            }),
        )
        .await;
        runtime::settle().await;
        let encoded = io
            .with_write_src(|buffer| buffer.len())
            .expect("the transport is open");
        let allowance = encoded.saturating_sub(WRITE_WATERMARK / 2);
        watch.remote_buffer_cap(allowance);
        let _ = ntex::time::timeout(
            ANSWER_CEILING,
            reached("the write buffer holding the watermark again", || {
                watch.local_buffer(|bytes| bytes.len()) >= allowance
                    && io
                        .with_write_src(|buffer| buffer.len())
                        .is_ok_and(|length| length >= WRITE_WATERMARK)
            }),
        )
        .await;
        runtime::settle().await;
        let resumed = io
            .with_write_src(|buffer| buffer.len())
            .expect("the transport is open");
        let mut answers = Vec::new();
        while answers.len() < PINGED as usize {
            let Ok(frames) = ntex::time::timeout(ANSWER_CEILING, peer.frames(1)).await else {
                break;
            };
            answers.extend(frames.iter().map(|frame| {
                let index = frame.payload.get(..4).map_or(u32::MAX, |prefix| {
                    u32::from_be_bytes(prefix.try_into().expect("four bytes"))
                });
                let answered = frame.fin
                    && frame.opcode == ws::OpCode::Pong
                    && frame.payload == ping_payload(index);
                if answered { index } else { u32::MAX }
            }));
        }
        UnreadPings {
            encoded,
            resumed,
            answers,
        }
    })
}

// The connection holds back its answers to a client that does not read,
// for the application that serves the function: it answers each Ping
// while the transport takes writes, leaves the other Pings unread, answers
// again once the client took its answers down to half of the watermark,
// and answers the rest once the client reads.
lets_expect! {
    expect(a_client_that_pings_without_reading()) as a_client_that_pings_without_reading {
        to answers_until_the_transport_presses_back { have(encoded) be_greater_or_equal_to(WRITE_WATERMARK) }
        to holds_less_than_the_write_watermark_and_one_pong { have(encoded) be_less_or_equal_to(WRITE_WATERMARK - 1 + PONG_FRAME) }
        to answers_again_once_the_client_takes_its_answers_down_to_half_the_watermark { have(resumed) be_greater_or_equal_to(WRITE_WATERMARK) }
        to answers_every_ping_in_order_once_the_client_reads { have(answers) equal((0..PINGED).collect::<Vec<_>>()) }
    }
}
