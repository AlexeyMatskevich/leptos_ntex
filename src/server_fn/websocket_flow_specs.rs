//! Messages through a connection that [`serve`] drives, with the stand
//! in the places of the client and of the server function.

use super::*;
use crate::tests::support::{runtime, wire::MemoryPeer, ws as client};
use futures::StreamExt;
use lets_expect::*;
use ntex::io::{Io, testing::IoTest};
use server_fn::error::ServerFnError;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Waker},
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
        to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
        to holds_at_most_32768_encoded_bytes { have(encoded) be_less_or_equal_to(32768) }
        to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
        to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        when the_channel_buffer_is_eight {
            let buffer = 8;
            to stops_the_producer_within_the_buffer_and_two_messages { have(sent) be_less_or_equal_to(buffer + 2) }
            to holds_at_most_32768_encoded_bytes { have(encoded) be_less_or_equal_to(32768) }
            to delivers_every_message_in_order_once_it_reads { have(received) equal((0..PRODUCED).collect::<Vec<_>>()) }
            to delivers_every_message_intact_once_it_reads { have(intact) be_true }
        }
    }
}
