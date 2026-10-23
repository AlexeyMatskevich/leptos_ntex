//! Messages through a connection over the transport of
//! `ntex::io::testing`: the task that [`serve`] spawns, the exchange
//! that [`pump`] runs, and the reads of [`poll_frame`], with the stand in
//! the places of the client and of the server function.

use super::*;
use crate::tests::support::{runtime, wire::MemoryPeer, ws as client};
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
    input: mpsc::Receiver<Result<Bytes, Bytes>>,
    /// The output of the server function.
    output: mpsc::Sender<Bytes>,
    /// The receiver of the `cancel` of the connection: [`serve`] drops
    /// that sender when the pump of the connection returns, or with the
    /// task of the connection.
    ended: oneshot::Receiver<()>,
}

/// The connection that `config` describes for a function whose error
/// type is `ServerFnError`, with its task spawned by [`serve`] on the
/// current runtime.
fn flow(config: &LeptosServerFnConfig) -> Flow {
    let (client, server) = IoTest::create();
    let io = Io::new(server, ntex::SharedCfg::default());
    let server_half = io.get_ref();
    let (cancel, ended) = oneshot::channel();
    let (connection, (input, output)) = Connection::new::<ServerFnError>(config, Some(cancel));
    serve(io.boxed(), connection);
    Flow {
        peer: MemoryPeer::over(client),
        io: server_half,
        input,
        output,
        ended,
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
/// [`a_paused_consumer`].
const SENT: u32 = 32;

/// The first byte of a final binary frame.
const FINAL_BINARY: u8 = 0x82;

/// What the input of a connection did with the messages of a client
/// while the server function did not read them and after it did.
#[derive(Debug)]
struct PausedConsumer {
    /// The number of messages that the input held once it held one and
    /// `runtime::settle` returned.
    held: usize,
    /// The index that each message of the input carried, in the order
    /// of the input; `u32::MAX` for an error or a message of another
    /// length.
    delivered: Vec<u32>,
    /// Whether the sender of [`Flow::ended`] was dropped after the server
    /// half of the transport was terminated.
    ended: bool,
}

/// Sends [`SENT`] messages, each carrying its index, over a connection
/// with `buffer` as `ws_channel_buffer`, counts the messages that the
/// input holds, reads them all, and then terminates the server half of
/// the transport.
fn a_paused_consumer(buffer: usize) -> PausedConsumer {
    runtime::run(move || async move {
        let mut flow = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
        for index in 0..SENT {
            flow.peer
                .send(&client::client_frame(FINAL_BINARY, &index.to_be_bytes()));
        }
        reached("a message in the input", || flow.input.size_hint().0 > 0).await;
        runtime::settle().await;
        let mut delivered = Vec::new();
        while let Ok(message) = flow.input.try_recv() {
            delivered.push(index_of(&message));
        }
        let held = delivered.len();
        while delivered.len() < SENT as usize {
            let message = runtime::within("the next message of the input", flow.input.next())
                .await
                .expect("the input stays open while the transport does");
            delivered.push(index_of(&message));
        }
        flow.io.terminate();
        let ended = runtime::within("the return of the pump", &mut flow.ended)
            .await
            .is_err();
        PausedConsumer {
            held,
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
    expect(a_paused_consumer(buffer)) as a_paused_consumer {
        let buffer = 1;
        to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
        to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
        to ends_when_the_transport_is_terminated { have(ended) be_true }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to holds_the_buffer_and_one_reservation { have(held) equal(buffer + 1) }
            to delivers_every_message_in_order_once_it_reads { have(delivered) equal((0..SENT).collect::<Vec<_>>()) }
            to ends_when_the_transport_is_terminated { have(ended) be_true }
        }
    }
}

/// The number of messages that the producer of
/// [`a_peer_that_stops_reading`] sends.
const PRODUCED: u32 = 64;

/// The size of each message of that producer.
const MESSAGE_SIZE: usize = 16 * 1024;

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
/// over a connection with `buffer` as `ws_channel_buffer`, whose client
/// reads nothing until the transport presses back on writes while the
/// producer is stopped, and then reads them all.
fn a_peer_that_stops_reading(buffer: usize) -> StoppedPeer {
    runtime::run(move || async move {
        let Flow {
            mut peer,
            io,
            input: _input,
            mut output,
            ended: _ended,
        } = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(buffer));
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
            .with_write_buf(|buffer| buffer.len())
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

lets_expect! {
    expect(a_peer_that_stops_reading(buffer)) as a_peer_that_stops_reading {
        let buffer = 1;
        to takes_the_buffer_and_one_reservation_before_the_producer_stops { have(sent) be_greater_or_equal_to(buffer + 1) }
        to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
        to holds_at_most_32768_encoded_bytes { have(encoded) be_less_or_equal_to(32768) }
        to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
        to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to takes_the_buffer_and_one_reservation_before_the_producer_stops { have(sent) be_greater_or_equal_to(buffer + 1) }
            to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
            to holds_at_most_32768_encoded_bytes { have(encoded) be_less_or_equal_to(32768) }
            to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
            to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        }
    }
}

/// What the input of a connection gave the server function, as a stand
/// reads it.
#[derive(Debug, PartialEq, Eq)]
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
}

impl Sent {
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
            Self::FiveMessages => (0..5).map(message).collect(),
        };
        frames.concat()
    }
}

/// When the server function reads its input.
#[derive(Clone, Copy, Debug)]
enum Application {
    /// Once the client has written, until the input ends.
    Reading,
    /// Once the exchange has ended.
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
    /// Whether the sender of [`Flow::ended`] was dropped.
    ended: bool,
}

/// Writes the bytes of `sent` on the client half of the transport of a
/// connection with 1 as `ws_channel_buffer` and then drops that half,
/// with no yield in between, so that the server half reads the end of
/// the stream after those bytes. The input is read as `application`
/// tells.
fn before_the_end(sent: Sent, application: Application) -> Delivery {
    runtime::run(move || async move {
        let Flow {
            peer,
            mut input,
            mut ended,
            ..
        } = flow(&LeptosServerFnConfig::new().with_ws_channel_buffer(1));
        if let Application::Dropped = application {
            drop(input);
            peer.send(&sent.bytes());
            drop(peer);
            let ended = runtime::within("the end of the exchange", &mut ended)
                .await
                .is_err();
            return Delivery {
                delivered: Vec::new(),
                ended,
            };
        }
        peer.send(&sent.bytes());
        drop(peer);
        let mut finished = false;
        if let Application::ReadingAfterTheEnd = application {
            finished = runtime::within("the end of the exchange", &mut ended)
                .await
                .is_err();
        }
        let mut delivered = Vec::new();
        while let Some(message) = runtime::within("the next item of the input", input.next()).await
        {
            delivered.push(seen(&message));
        }
        if let Application::Reading = application {
            finished = runtime::within("the end of the exchange", &mut ended)
                .await
                .is_err();
        }
        Delivery {
            delivered,
            ended: finished,
        }
    })
}

lets_expect! {
    expect(before_the_end(sent, application)) as input_before_the_transport_ends {
        let sent = Sent::OneMessage;
        let application = Application::Reading;
        to delivers_the_message { have(delivered) equal(vec![Seen::Message(0)]) }
        to ends_the_exchange { have(ended) be_true }
        when two_messages_and_a_close_precede_the_end {
            let sent = Sent::TwoMessagesAndAClose;
            to delivers_both_messages { have(delivered) equal(vec![Seen::Message(0), Seen::Message(1)]) }
            to ends_the_exchange { have(ended) be_true }
        }
        when a_frame_is_invalid_after_a_valid_message {
            let sent = Sent::AMessageAndAnInvalidFrame;
            to delivers_the_message_then_the_error { have(delivered) equal(vec![Seen::Message(0), Seen::Error]) }
            to ends_the_exchange { have(ended) be_true }
        }
        when the_application_reads_only_after_the_transport_ended {
            let sent = Sent::FiveMessages;
            let application = Application::ReadingAfterTheEnd;
            to delivers_what_the_queue_held { have(delivered) equal(vec![Seen::Message(0), Seen::Message(1)]) }
            to ends_the_exchange { have(ended) be_true }
        }
        when the_application_dropped_its_input {
            let application = Application::Dropped;
            to ends_the_exchange { have(ended) be_true }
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
    let (client, server) = IoTest::create();
    client.remote_buffer_cap(0);
    (client, Io::new(server, ntex::SharedCfg::default()).boxed())
}

/// The codec of a connection with the default configuration.
fn codec() -> CheckedCodec {
    CheckedCodec::new(LeptosServerFnConfig::new().payload_limit)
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
}

/// What [`poll_frame`] returns on the server half of a [`transport`]
/// after `before`: for [`BeforeTheRead::Nothing`], at one call with a
/// waker that wakes no task; otherwise, at the first call that is ready,
/// awaited as a named step.
fn first_read(before: BeforeTheRead) -> Polled {
    runtime::run(move || async move {
        let (client, io) = transport();
        let codec = codec();
        let _client = match before {
            BeforeTheRead::Nothing => {
                return polled(poll_frame(
                    &io,
                    &codec,
                    &mut Context::from_waker(Waker::noop()),
                ));
            }
            BeforeTheRead::AMessage => {
                client.write(message(0));
                Some(client)
            }
            BeforeTheRead::AnInvalidFrame => {
                client.write(client::client_frame(0xc2, b"x"));
                Some(client)
            }
            BeforeTheRead::TheEndOfTheStream => {
                drop(client);
                None
            }
            BeforeTheRead::ATimeoutFlagged => {
                io.notify_timeout();
                Some(client)
            }
        };
        runtime::within(
            "a ready read",
            poll_fn(|cx| poll_frame(&io, &codec, cx).map(|recv| polled(Poll::Ready(recv)))),
        )
        .await
    })
}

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

/// What two reads returned after a timeout was flagged and its timer
/// stopped.
#[derive(Debug)]
struct TimeoutReads {
    first: Polled,
    second: Polled,
}

/// Starts a timer of one second on the server half of a [`transport`],
/// flags a timeout on it with `IoRef::notify_timeout`, stops the timer
/// with `IoRef::stop_timer`, and calls [`poll_frame`] twice with a waker
/// that wakes no task.
fn reads_after_a_stopped_timer() -> TimeoutReads {
    runtime::run(|| async {
        let (_client, io) = transport();
        let codec = codec();
        io.start_timer(ntex::time::Seconds(1));
        io.notify_timeout();
        io.stop_timer();
        let read = || {
            polled(poll_frame(
                &io,
                &codec,
                &mut Context::from_waker(Waker::noop()),
            ))
        };
        let first = read();
        let second = read();
        TimeoutReads { first, second }
    })
}

lets_expect! {
    expect(reads_after_a_stopped_timer()) as a_timeout_flagged_before_its_timer_stopped {
        to outlives_the_timer { have(first) equal(Polled::Again) }
        to is_cleared_by_the_read_that_reports_it { have(second) equal(Polled::Pending) }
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

/// Fills the write buffer of the server half of a [`transport`] with
/// 65536 bytes, calls `poll_flush` with a waker that wakes no task, calls
/// [`poll_frame`] once with a [`NotedWake`], then lets the client take up
/// to 1 MiB and reads the 65536 bytes.
fn a_read_while_writes_are_pressed_back() -> PressedBack {
    runtime::run(|| async {
        const WRITTEN: usize = 64 * 1024;
        let (client, io) = transport();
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
}

/// The [`End`] that [`pump`] returns, awaited as a named step, over the
/// server half of a [`transport`] and the channels of a connection with 1
/// as `ws_channel_buffer` whose input nobody reads, once the client or
/// the function did as `departure` tells.
fn the_end_of_an_exchange(departure: Departure) -> End {
    runtime::run(move || async move {
        let (client, io) = transport();
        let (connection, (_input, output)) = Connection::new::<ServerFnError>(
            &LeptosServerFnConfig::new().with_ws_channel_buffer(1),
            None,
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
        }
        let Connection {
            limit,
            input,
            output: from_output,
            terminal_error,
            ..
        } = connection;
        runtime::within(
            "the end of the exchange",
            pump(&io, limit, terminal_error, input, from_output),
        )
        .await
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
                match_pattern!(End::Violation(FrameError::Protocol("reserved frame bits without an extension")))
            }
        }
        when the_output_of_the_function_ends {
            let departure = Departure::TheOutputEnds;
            to ends_with_the_output { match_pattern!(End::OutputFinished) }
        }
    }
}
