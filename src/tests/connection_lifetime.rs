// For the author of a WebSocket server function, the end of an upgraded
// connection lets the function finish with its input, then drops its output
// in the context of its request and cleans that context up once.

use super::*;
use futures::{
    Stream, StreamExt,
    channel::{mpsc, oneshot},
};
use leptos::{
    context::{provide_context, use_context},
    reactive::{
        owner::{Owner, StoredValue},
        traits::GetValue,
    },
};
use lets_expect::lets_expect;
use ntex::web::{App, test};
use server_fn::{ServerFn, error::ServerFnError};
use std::{
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

/// The step deadline of the run, and the longest that the stand waits for
/// an event whose absence it reports. It must be longer than the second
/// that the task of a connection waits for a function that keeps its input.
const STEP_MS: u32 = 10_000;

/// When the function is done with its input.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reader {
    /// It drops its input in its body.
    DroppedIt,
    /// Its output reads its input until the input ends.
    ReadsItToItsEnd,
    /// Its output holds its input and never reads it.
    KeepsItWithoutReadingIt,
}

/// Whether the output of the function ends by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Output {
    /// It stays open after its message on [`Hint::Give`].
    StaysOpen,
    /// It ends once the stand takes back its hints and the input that it
    /// reads, if any, ended.
    EndsWithItsSources,
}

/// What the stand asks of the output of the function.
enum Hint {
    /// To give a message.
    Give,
    /// To record that it took this hint, and to give nothing.
    Acknowledge,
}

/// How the exchange of the connection ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ending {
    /// The client sends a Close frame.
    Close,
    /// The client stops its transport.
    TransportStop,
    /// The client sends a frame with the RSV1 bit set, which the codec
    /// refuses.
    RefusedFrame,
    /// The output of the function ends; the client does nothing.
    OutputEnd,
}

/// What the function and the stand record, in order.
#[derive(Debug, PartialEq)]
enum Event {
    /// Its body ran.
    Started,
    /// Its output gave a message on [`Hint::Give`].
    Gave,
    /// Its output took [`Hint::Acknowledge`], which the stand sends once the
    /// client has the message on [`Hint::Give`], and gave nothing.
    Acknowledged,
    /// Its input gave an `Args` error.
    Refused,
    /// Its input ended.
    InputEnded,
    /// The stand began the ending of the exchange; the stand records it
    /// right before that step. What stands before it happened while the
    /// exchange was open.
    EndingBegan,
    /// Its output was dropped.
    Dropped,
    /// Its input gave this item, which no leaf expects.
    Other(String),
}

type Journal = Arc<Mutex<Vec<Event>>>;

#[derive(Clone)]
struct LifetimeFixture {
    reader: Reader,
    output: Output,
    journal: Journal,
    hints: Arc<Mutex<Option<mpsc::UnboundedReceiver<Hint>>>>,
    acknowledged: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    dropped: Arc<Mutex<Option<oneshot::Sender<bool>>>>,
}

struct DropProbe {
    journal: Journal,
    sender: Option<oneshot::Sender<bool>>,
    value: StoredValue<usize>,
}

impl Drop for DropProbe {
    fn drop(&mut self) {
        let readable = self.value.try_get_value() == Some(7);
        self.journal.lock().unwrap().push(Event::Dropped);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(readable);
        }
    }
}

type Items = Pin<Box<dyn Stream<Item = Result<String, ServerFnError>> + Send>>;

/// A stream that reads `input` to its end, records what it reads in
/// `journal` and gives nothing.
fn reading_to_its_end(input: Items, journal: Journal) -> Items {
    futures::stream::unfold(input, move |mut input| {
        let journal = journal.clone();
        async move {
            let event = match input.next().await {
                None => {
                    journal.lock().unwrap().push(Event::InputEnded);
                    return None;
                }
                Some(Err(ServerFnError::Args(_))) => Event::Refused,
                Some(item) => Event::Other(format!("{item:?}")),
            };
            journal.lock().unwrap().push(event);
            Some(((), input))
        }
    })
    .filter_map(|()| futures::future::ready(None))
    .boxed()
}

#[leptos::server(
    name = PendingConnection,
    prefix = "/connection-lifetime",
    endpoint = "pending",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn pending_connection(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    let fixture = use_context::<LifetimeFixture>().expect("test fixture provided");
    let journal = fixture.journal.clone();
    let probe = DropProbe {
        journal: journal.clone(),
        sender: fixture.dropped.lock().unwrap().take(),
        value: StoredValue::new(7),
    };
    let input: Items = input.into();
    let (read, kept): (Items, Option<Items>) = match fixture.reader {
        Reader::DroppedIt => {
            drop(input);
            (futures::stream::empty().boxed(), None)
        }
        Reader::ReadsItToItsEnd => (reading_to_its_end(input, journal.clone()), None),
        Reader::KeepsItWithoutReadingIt => (futures::stream::empty().boxed(), Some(input)),
    };
    let hints = fixture
        .hints
        .lock()
        .unwrap()
        .take()
        .expect("one connection");
    let mut acknowledged = fixture.acknowledged.lock().unwrap().take();
    let gave_journal = journal.clone();
    let gave = hints.filter_map(move |hint| {
        let item = match hint {
            Hint::Give => {
                gave_journal.lock().unwrap().push(Event::Gave);
                Some(Ok("given".to_owned()))
            }
            Hint::Acknowledge => {
                gave_journal.lock().unwrap().push(Event::Acknowledged);
                if let Some(sender) = acknowledged.take() {
                    let _ = sender.send(());
                }
                None
            }
        };
        futures::future::ready(item)
    });
    let gave: Items = match fixture.output {
        Output::StaysOpen => gave.chain(futures::stream::pending()).boxed(),
        Output::EndsWithItsSources => gave.boxed(),
    };
    journal.lock().unwrap().push(Event::Started);
    Ok(futures::stream::once(async { Ok("ready".to_owned()) })
        .chain(futures::stream::select(gave, read))
        .map(move |item| {
            let _ = (&probe, &kept);
            item
        })
        .into())
}

#[derive(Debug, PartialEq)]
struct LifetimeObservation {
    /// What the function and the stand recorded once the stand stopped
    /// waiting.
    journal: Vec<Event>,
    /// Whether the output was dropped, within the step deadline, while the
    /// context of its request was readable.
    resource_dropped_with_context: bool,
    /// How many times that context was cleaned up by its first cleanup or,
    /// without one, by the step deadline.
    cleanups: usize,
}

/// `event`, or `None` when it does not come within [`STEP_MS`].
async fn awaited<T>(event: impl Future<Output = T>) -> Option<T> {
    ntex::time::timeout(ntex::time::Millis(STEP_MS), event)
        .await
        .ok()
}

async fn lifetime(reader: Reader, output: Output, ending: Ending) -> LifetimeObservation {
    if ending == Ending::OutputEnd {
        assert_eq!(
            (reader, output),
            (Reader::DroppedIt, Output::EndsWithItsSources),
            "only an output that ends by itself, with no input to read, ends the exchange"
        );
    }
    crate::register_explicit::<PendingConnection>();
    let (hint_tx, hint_rx) = mpsc::unbounded();
    let (acknowledged_tx, acknowledged_rx) = oneshot::channel();
    let (dropped_tx, dropped_rx) = oneshot::channel();
    let journal = Journal::default();
    let fixture = LifetimeFixture {
        reader,
        output,
        journal: journal.clone(),
        hints: Arc::new(Mutex::new(Some(hint_rx))),
        acknowledged: Arc::new(Mutex::new(Some(acknowledged_tx))),
        dropped: Arc::new(Mutex::new(Some(dropped_tx))),
    };
    let cleanups = Arc::new(AtomicUsize::new(0));
    let retained = Arc::new(Mutex::new(None));
    let app_cleanups = cleanups.clone();
    let app_retained = retained.clone();
    let (cleanup_tx, cleanup_rx) = oneshot::channel();
    let cleanup_tx = Arc::new(Mutex::new(Some(cleanup_tx)));
    let server = test::server(move |_: &()| {
        let fixture = fixture.clone();
        let cleanups = app_cleanups.clone();
        let retained = app_retained.clone();
        let cleanup_tx = cleanup_tx.clone();
        async move {
            App::new().route(
                "/connection-lifetime/{tail}*",
                crate::handle_server_fns_with_context(move || {
                    provide_context(fixture.clone());
                    *retained.lock().unwrap() = Owner::current();
                    let cleanups = cleanups.clone();
                    let cleanup_tx = cleanup_tx.clone();
                    leptos::prelude::on_cleanup(move || {
                        cleanups.fetch_add(1, Ordering::SeqCst);
                        if let Some(sender) = cleanup_tx.lock().unwrap().take() {
                            let _ = sender.send(());
                        }
                    });
                }),
            )
        }
    });
    let connection = server.ws_at(PendingConnection::PATH).await.unwrap();
    let (io, codec, _) = connection.into_inner();
    let ready = support::runtime::within("the first message of the function", io.recv(&codec))
        .await
        .expect("a decodable frame");
    assert!(
        matches!(ready, Some(ntex::ws::Frame::Binary(_))),
        "the first message of the function: {ready:?}"
    );
    // The hint goes after the first message, so an output that gives the
    // second one is alive after the task of the connection began its
    // exchange; one that does not, has no `Gave` in the journal.
    let given = match hint_tx.unbounded_send(Hint::Give) {
        Ok(()) => awaited(io.recv(&codec)).await,
        Err(_) => None,
    };
    let gave = given.is_some();
    if let Some(given) = given {
        let given = given.expect("a decodable frame");
        assert!(
            matches!(given, Some(ntex::ws::Frame::Binary(_))),
            "the message on the hint: {given:?}"
        );
    }
    // The output is polled on this hint after the client got its last
    // message, and gives no frame for it. `EndingBegan` before `Dropped` in
    // the journal says that the output was not dropped before the stand
    // began the ending below.
    let open = gave
        && hint_tx.unbounded_send(Hint::Acknowledge).is_ok()
        && awaited(acknowledged_rx)
            .await
            .and_then(Result::ok)
            .is_some();
    if open {
        journal.lock().unwrap().push(Event::EndingBegan);
        // An output that ends with its sources has only its input left.
        drop(hint_tx);
        match ending {
            Ending::Close => {
                io.encode(ntex::ws::Message::Close(None), &codec).unwrap();
                io.flush(true).await.unwrap();
            }
            Ending::TransportStop => io.terminate(),
            Ending::RefusedFrame => {
                io.encode_slice(&support::ws::client_frame(0xc2, b"x"))
                    .unwrap();
                io.flush(true).await.unwrap();
            }
            Ending::OutputEnd => {}
        }
    } else {
        // Without the acknowledgment the leaf fails by its journal; the
        // stand only lets the function end.
        drop(hint_tx);
        io.terminate();
    }
    // Both are acknowledgments, not inference from elapsed time.
    let (dropped, _) = futures::future::join(awaited(dropped_rx), awaited(cleanup_rx)).await;
    let resource_dropped_with_context = dropped.and_then(Result::ok) == Some(true);
    let cleanups = cleanups.load(Ordering::SeqCst);
    let journal = std::mem::take(&mut *journal.lock().unwrap());
    drop((retained, io));
    LifetimeObservation {
        journal,
        resource_dropped_with_context,
        cleanups,
    }
}

lets_expect! {
    expect(support::runtime::run_with_deadline_ms(u64::from(STEP_MS), move || lifetime(reader, output, ending))) as connection_lifetime {
        let reader = Reader::DroppedIt;
        let output = Output::StaysOpen;
        let ending = Ending::Close;
        // An exchange that ends at a failure of the function or at the close of
        // its request scope is not opened here. What the task and the client see
        // of those ends is held by `the_end_of_an_exchange` in
        // src/server_fn/websocket_flow_specs.rs and by
        // `the_close_of_a_connection_at_the_end_of_its_output` in
        // src/tests/websocket.rs.
        to drops_pending_output_before_cleaning_its_context {
            equal(LifetimeObservation {
                journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                resource_dropped_with_context: true,
                cleanups: 1,
            })
        }
        when the_transport_disconnects {
            let ending = Ending::TransportStop;
            to drops_pending_output_before_cleaning_its_context {
                equal(LifetimeObservation {
                    journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                    resource_dropped_with_context: true,
                    cleanups: 1,
                })
            }
        }
        when the_client_breaks_the_protocol {
            let ending = Ending::RefusedFrame;
            to drops_pending_output_before_cleaning_its_context {
                equal(LifetimeObservation {
                    journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                    resource_dropped_with_context: true,
                    cleanups: 1,
                })
            }
        }
        // How the function is done with its input is not opened here: an
        // input that its output holds goes with that output.
        when the_function_ends_its_output {
            let output = Output::EndsWithItsSources;
            let ending = Ending::OutputEnd;
            to drops_the_output_in_its_context_and_cleans_the_context_once {
                equal(LifetimeObservation {
                    journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                    resource_dropped_with_context: true,
                    cleanups: 1,
                })
            }
        }
        // An output that ends by itself here is `its_output_ends_with_its_input`.
        // A function that drops its input after the end of the exchange, before
        // reading it to its end, is not opened here: `the_function_drops_its_input`
        // of `the_wait_of_a_hand_over` in src/server_fn/websocket_flow_specs.rs
        // holds it.
        when the_function_reads_its_input_to_its_end {
            let reader = Reader::ReadsItToItsEnd;
            to ends_the_input_before_dropping_the_output_in_its_context {
                equal(LifetimeObservation {
                    journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::InputEnded, Event::Dropped],
                    resource_dropped_with_context: true,
                    cleanups: 1,
                })
            }
            when its_output_ends_with_its_input {
                let output = Output::EndsWithItsSources;
                to ends_the_input_before_dropping_the_output_in_its_context {
                    equal(LifetimeObservation {
                        journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::InputEnded, Event::Dropped],
                        resource_dropped_with_context: true,
                        cleanups: 1,
                    })
                }
            }
            when the_transport_disconnects {
                let ending = Ending::TransportStop;
                to ends_the_input_before_dropping_the_output_in_its_context {
                    equal(LifetimeObservation {
                        journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::InputEnded, Event::Dropped],
                        resource_dropped_with_context: true,
                        cleanups: 1,
                    })
                }
                when its_output_ends_with_its_input {
                    let output = Output::EndsWithItsSources;
                    to ends_the_input_before_dropping_the_output_in_its_context {
                        equal(LifetimeObservation {
                            journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::InputEnded, Event::Dropped],
                            resource_dropped_with_context: true,
                            cleanups: 1,
                        })
                    }
                }
            }
            when the_client_breaks_the_protocol {
                let ending = Ending::RefusedFrame;
                to ends_the_input_before_dropping_the_output_in_its_context {
                    equal(LifetimeObservation {
                        journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Refused, Event::InputEnded, Event::Dropped],
                        resource_dropped_with_context: true,
                        cleanups: 1,
                    })
                }
                when its_output_ends_with_its_input {
                    let output = Output::EndsWithItsSources;
                    to ends_the_input_before_dropping_the_output_in_its_context {
                        equal(LifetimeObservation {
                            journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Refused, Event::InputEnded, Event::Dropped],
                            resource_dropped_with_context: true,
                            cleanups: 1,
                        })
                    }
                }
            }
        }
        // Whether its output ends with its input is not opened here: the
        // input is never read, and an output that ends by itself is
        // `the_function_ends_its_output`.
        when the_function_keeps_its_input_without_reading_it {
            let reader = Reader::KeepsItWithoutReadingIt;
            to drops_the_output_in_its_context_without_the_end_of_the_input {
                equal(LifetimeObservation {
                    journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                    resource_dropped_with_context: true,
                    cleanups: 1,
                })
            }
            when the_transport_disconnects {
                let ending = Ending::TransportStop;
                to drops_the_output_in_its_context_without_the_end_of_the_input {
                    equal(LifetimeObservation {
                        journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                        resource_dropped_with_context: true,
                        cleanups: 1,
                    })
                }
            }
            when the_client_breaks_the_protocol {
                let ending = Ending::RefusedFrame;
                to drops_the_output_in_its_context_without_the_end_of_the_input {
                    equal(LifetimeObservation {
                        journal: vec![Event::Started, Event::Gave, Event::Acknowledged, Event::EndingBegan, Event::Dropped],
                        resource_dropped_with_context: true,
                        cleanups: 1,
                    })
                }
            }
        }
    }
}
