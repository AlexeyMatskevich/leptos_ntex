//! What `RequestBody::reader` hands out and what
//! `RequestBody::poll_discard` reads, by what `RequestBody::new` was given,
//! what the reader did before the discard, and what the payload yields once
//! the discard polls it.
//!
//! Pruned: a payload of `Payload::H2`, whose `ntex::http::h2::Payload` a
//! specification cannot make: `Payload::create` of ntex 3.12.3 takes an
//! `ntex_h2::Capacity`, and `Capacity::new` of ntex-h2 3.13.0 is private.

use super::*;
use futures::channel::mpsc;
use lets_expect::*;
use ntex::web::test::TestRequest;

/// The payload limit of server functions of the bodies of this file.
const LIMIT: usize = 64;

/// The length of each piece that a [`Producer`] yields.
const PIECE: usize = 8;

/// The wait for the next piece of the bodies of this file, except for
/// [`Then::ComesWithinTheWait`].
const IDLE: Millis = Millis(100);

/// The wait for the next piece for [`Then::ComesWithinTheWait`], and the gap
/// between its pieces: four times as long, so the gaps stay within the wait
/// while the pieces come for longer than it.
const LONG_IDLE: Millis = Millis(400);
const GAP: Millis = Millis(100);

/// A payload whose pieces a channel hands to it, which counts the bytes it
/// yields and records its drop.
struct Producer {
    pieces: mpsc::UnboundedReceiver<Result<Bytes, PayloadError>>,
    yielded: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
}

impl Stream for Producer {
    type Item = Result<Bytes, PayloadError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = Pin::new(&mut self.pieces).poll_next(cx);
        if let Poll::Ready(Some(Ok(piece))) = &polled {
            self.yielded.set(self.yielded.get() + piece.len());
        }
        polled
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

/// The head of the request of a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Head {
    /// No `content-length` line and no upgrade flag.
    Plain,
    /// `content-length: 65`, more than [`LIMIT`].
    DeclaredBeyond,
    /// `connection: upgrade`, for which the test request of ntex sets the
    /// upgrade flag.
    UpgradeFlag,
}

/// What `RequestBody` is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Given {
    /// `RequestBody::new` with `Payload::None`.
    NoBody,
    /// `RequestBody::new` with a [`Producer`].
    Producer,
    /// `RequestBody::foreign`.
    Foreign,
}

/// What the reader did before the discard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderBefore {
    /// No reader was handed out.
    NotIssued,
    /// A reader was handed out and is held through the discard.
    Held,
    /// A reader took this many pieces and was dropped.
    TookAndDropped(usize),
    /// A reader took one piece and the end of the payload, and was dropped.
    TookTheEnd,
}

/// What the producer yields once the discard polls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// This many pieces, then its end.
    Ends(usize),
    /// This many pieces, then an error.
    Fails(usize),
    /// This many pieces, then nothing, while its channel stays open.
    Stalls(usize),
    /// This many pieces, the first [`GAP`] after the discard began and each
    /// other [`GAP`] after the one before it, under [`LONG_IDLE`], then its
    /// end.
    ComesWithinTheWait(usize),
}

/// What a discard did.
#[derive(Debug, PartialEq, Eq)]
struct Discarded {
    /// The state of a body of `Kind::Finite` once the discard was ready;
    /// `None` for another kind.
    state: Option<BodyState>,
    /// The bytes that the producer yielded to the discard.
    taken: usize,
    /// The producer was dropped once the discard was ready.
    dropped: bool,
}

/// A piece of [`PIECE`] bytes.
fn piece() -> Result<Bytes, PayloadError> {
    Ok(Bytes::from_static(&[b'a'; PIECE]))
}

/// What [`RequestBody::discard`] did to the body that `given` and `head`
/// make, after the reader did `before`, while the producer yields `then`.
async fn discard_of(head: Head, given: Given, before: ReaderBefore, then: Then) -> Discarded {
    let mut request = TestRequest::default();
    match head {
        Head::Plain => {}
        Head::DeclaredBeyond => request = request.header(header::CONTENT_LENGTH, "65"),
        Head::UpgradeFlag => request = request.header(header::CONNECTION, "upgrade"),
    }
    let req = request.to_http_request();
    let (sender, pieces) = mpsc::unbounded();
    let yielded = Rc::new(Cell::new(0));
    let dropped = Rc::new(Cell::new(false));
    let producer = Producer {
        pieces,
        yielded: yielded.clone(),
        dropped: dropped.clone(),
    };
    let idle = match then {
        Then::ComesWithinTheWait(_) => LONG_IDLE,
        Then::Ends(_) | Then::Fails(_) | Then::Stalls(_) => IDLE,
    };
    let mut kept = None;
    let body = match given {
        Given::NoBody => {
            kept = Some(producer);
            RequestBody::new(&req, Payload::None, LIMIT, idle)
        }
        Given::Producer => RequestBody::new(&req, Payload::Stream(Box::pin(producer)), LIMIT, idle),
        Given::Foreign => {
            kept = Some(producer);
            RequestBody::foreign()
        }
    };
    let mut held = None;
    match before {
        ReaderBefore::NotIssued => {}
        ReaderBefore::Held => held = Some(body.reader()),
        ReaderBefore::TookAndDropped(pieces) => {
            let mut reader = body.reader();
            for _ in 0..pieces {
                sender
                    .unbounded_send(piece())
                    .expect("the producer takes a piece");
                let _ = reader.recv().await;
            }
        }
        ReaderBefore::TookTheEnd => {
            let mut reader = body.reader();
            sender
                .unbounded_send(piece())
                .expect("the producer takes a piece");
            sender.close_channel();
            while reader.recv().await.is_some() {}
        }
    }
    let before = yielded.get();
    match then {
        Then::Ends(pieces) => {
            for _ in 0..pieces {
                let _ = sender.unbounded_send(piece());
            }
            sender.close_channel();
        }
        Then::Fails(pieces) => {
            for _ in 0..pieces {
                let _ = sender.unbounded_send(piece());
            }
            let _ = sender.unbounded_send(Err(PayloadError::Incomplete(None)));
        }
        Then::Stalls(pieces) => {
            for _ in 0..pieces {
                let _ = sender.unbounded_send(piece());
            }
        }
        Then::ComesWithinTheWait(pieces) => {
            let sender = sender.clone();
            ntex::rt::spawn(async move {
                for _ in 0..pieces {
                    ntex::time::sleep(GAP).await;
                    let _ = sender.unbounded_send(piece());
                }
                sender.close_channel();
            });
        }
    }
    body.discard().await;
    let state = match &body.0 {
        Kind::Finite(finite) => Some(finite.state.get()),
        Kind::None | Kind::Foreign | Kind::Passthrough(_) => None,
    };
    let discarded = Discarded {
        state,
        taken: yielded.get() - before,
        dropped: dropped.get(),
    };
    drop((held, kept, sender));
    discarded
}

/// The bytes that the first reader of the body that `head` makes with a
/// [`Producer`] of two pieces and its end takes, and those that a second
/// reader, handed out while the first is held and read first, takes.
async fn readers_of(head: Head) -> (usize, usize) {
    let mut request = TestRequest::default();
    match head {
        Head::Plain => {}
        Head::DeclaredBeyond => request = request.header(header::CONTENT_LENGTH, "65"),
        Head::UpgradeFlag => request = request.header(header::CONNECTION, "upgrade"),
    }
    let req = request.to_http_request();
    let (sender, pieces) = mpsc::unbounded();
    let producer = Producer {
        pieces,
        yielded: Rc::new(Cell::new(0)),
        dropped: Rc::new(Cell::new(false)),
    };
    let body = RequestBody::new(&req, Payload::Stream(Box::pin(producer)), LIMIT, IDLE);
    for _ in 0..2 {
        let _ = sender.unbounded_send(piece());
    }
    sender.close_channel();
    let mut readers = [body.reader(), body.reader()];
    let mut taken = [0; 2];
    for at in [1, 0] {
        while let Some(Ok(piece)) = readers[at].recv().await {
            taken[at] += piece.len();
        }
    }
    (taken[0], taken[1])
}

/// The wait for the next piece of the body that [`RequestBody::of_route`]
/// makes for a request with a [`Producer`], to an application whose state
/// holds an [`UnreadBodyIdle`] of `idle` when there is one.
fn wait_of_route(idle: Option<Millis>) -> Option<Millis> {
    let mut request = TestRequest::default();
    if let Some(idle) = idle {
        request = request.state(UnreadBodyIdle(idle));
    }
    let req = request.to_http_request();
    let (_sender, pieces) = mpsc::unbounded();
    let producer = Producer {
        pieces,
        yielded: Rc::new(Cell::new(0)),
        dropped: Rc::new(Cell::new(false)),
    };
    match RequestBody::of_route(&req, Payload::Stream(Box::pin(producer))).0 {
        Kind::Finite(finite) => Some(finite.idle),
        Kind::None | Kind::Foreign | Kind::Passthrough(_) => None,
    }
}

lets_expect! {
    expect(wait_of_route(idle)) as the_wait_of_a_route_for_the_next_piece_of_a_body {
        let idle = None;

        to is_five_seconds { equal(Some(Millis(5_000))) }
        when the_state_of_the_application_holds_a_wait {
            let idle = Some(Millis(100));
            to is_that_wait { equal(Some(Millis(100))) }
        }
    }
    expect(crate::tests::run_ntex(discard_of(head, given, before, then))) as the_discard_of_a_request_body {
        let head = Head::Plain;
        let given = Given::Producer;
        let before = ReaderBefore::NotIssued;
        let then = Then::Ends(2);

        to reads_it_to_its_end_and_drops_it {
            equal(Discarded { state: Some(BodyState::Ended), taken: 16, dropped: true })
        }
        when it_yields_an_error {
            let then = Then::Fails(1);
            to stops_at_the_error_and_drops_it {
                equal(Discarded { state: Some(BodyState::Ended), taken: 8, dropped: true })
            }
        }
        when its_pieces_exceed_the_limit {
            let then = Then::Ends(10);
            to stops_at_the_piece_past_the_limit_and_drops_it {
                equal(Discarded { state: Some(BodyState::Exhausted), taken: 72, dropped: true })
            }
        }
        when it_stays_pending_for_the_wait {
            let then = Then::Stalls(1);
            to stops_at_the_end_of_the_wait_and_drops_it {
                equal(Discarded { state: Some(BodyState::Exhausted), taken: 8, dropped: true })
            }
        }
        when its_pieces_come_within_the_wait_of_each_other_for_longer_than_it {
            let then = Then::ComesWithinTheWait(5);
            to reads_it_to_its_end_and_drops_it {
                equal(Discarded { state: Some(BodyState::Ended), taken: 40, dropped: true })
            }
        }
        when a_reader_took_a_part_and_was_dropped {
            let before = ReaderBefore::TookAndDropped(2);
            to reads_the_rest_to_its_end_and_drops_it {
                equal(Discarded { state: Some(BodyState::Ended), taken: 16, dropped: true })
            }
            when the_rest_exceeds_the_limit_only_with_that_part {
                let before = ReaderBefore::TookAndDropped(6);
                let then = Then::Ends(3);
                to stops_at_the_piece_past_the_limit_and_drops_it {
                    equal(Discarded { state: Some(BodyState::Exhausted), taken: 24, dropped: true })
                }
            }
            when that_part_exceeds_the_limit {
                let before = ReaderBefore::TookAndDropped(9);
                let then = Then::Ends(1);
                to drops_it_without_reading_it {
                    equal(Discarded { state: Some(BodyState::Exhausted), taken: 0, dropped: true })
                }
            }
        }
        when a_reader_holds_it {
            let before = ReaderBefore::Held;
            to leaves_it_to_the_reader {
                equal(Discarded { state: Some(BodyState::Reading), taken: 0, dropped: false })
            }
        }
        when a_reader_took_its_end {
            let before = ReaderBefore::TookTheEnd;
            let then = Then::Ends(0);
            to has_nothing_to_read {
                equal(Discarded { state: Some(BodyState::Ended), taken: 0, dropped: true })
            }
        }
        when its_declared_length_exceeds_the_limit {
            let head = Head::DeclaredBeyond;
            to drops_it_without_reading_it {
                equal(Discarded { state: Some(BodyState::Exhausted), taken: 0, dropped: true })
            }
        }
        when the_head_has_the_upgrade_flag {
            let head = Head::UpgradeFlag;
            to drops_it_without_reading_it {
                equal(Discarded { state: None, taken: 0, dropped: true })
            }
            when a_reader_holds_it {
                let before = ReaderBefore::Held;
                to leaves_it_to_the_reader {
                    equal(Discarded { state: None, taken: 0, dropped: false })
                }
            }
        }
        when the_request_has_no_body {
            let given = Given::NoBody;
            to has_nothing_to_read {
                equal(Discarded { state: None, taken: 0, dropped: false })
            }
        }
        when it_is_not_held_by_the_adapter {
            let given = Given::Foreign;
            to has_nothing_to_read {
                equal(Discarded { state: None, taken: 0, dropped: false })
            }
        }
    }
    expect(crate::tests::run_ntex(readers_of(head))) as the_readers_of_a_request_body {
        let head = Head::Plain;

        to are_the_first_that_takes_it_and_none_other { equal((16, 0)) }
        when the_head_has_the_upgrade_flag {
            let head = Head::UpgradeFlag;
            to are_the_first_that_takes_it_as_it_is_and_none_other { equal((16, 0)) }
        }
        when its_declared_length_exceeds_the_limit {
            let head = Head::DeclaredBeyond;
            to take_nothing { equal((0, 0)) }
        }
    }
}
