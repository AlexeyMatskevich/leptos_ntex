//! What `RequestBody::reader` hands out, what `RequestBody::poll_unread`
//! and `RequestBody::poll_discard` read, by what `RequestBody::new` was
//! given, what the reader did before them, and what the payload yields once
//! they poll it, and what `RequestBody::while_unread` gives.
//!
//! Pruned: a payload of `Payload::H2`, whose `ntex::http::h2::Payload` a
//! specification cannot make: `Payload::create` of ntex 3.12.3 takes an
//! `ntex_h2::Capacity`, and `Capacity::new` of ntex-h2 3.13.0 is private.

use super::*;
use futures::channel::mpsc;
use lets_expect::*;
use ntex::web::test::TestRequest;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Wake,
};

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

/// A body that `given` and `head` make, with the sender of the pieces of
/// its [`Producer`], the bytes the producer yielded, whether it was dropped,
/// and the producer itself when the body does not hold it.
struct Made {
    body: RequestBody,
    sender: mpsc::UnboundedSender<Result<Bytes, PayloadError>>,
    yielded: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
    _kept: Option<Producer>,
}

/// The body that `given` and `head` make, with `idle` as its wait.
fn made(head: Head, given: Given, idle: Millis) -> Made {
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
    let (body, kept) = match given {
        Given::NoBody => (
            RequestBody::new(&req, Payload::None, LIMIT, idle),
            Some(producer),
        ),
        Given::Producer => (
            RequestBody::new(&req, Payload::Stream(Box::pin(producer)), LIMIT, idle),
            None,
        ),
    };
    Made {
        body,
        sender,
        yielded,
        dropped,
        _kept: kept,
    }
}

/// Has the reader of `made` do `before`, and returns the reader that it
/// holds through what follows, when it holds one.
async fn reader_does(made: &Made, before: ReaderBefore) -> Option<Payload> {
    match before {
        ReaderBefore::NotIssued => None,
        ReaderBefore::Held => Some(made.body.reader()),
        ReaderBefore::TookAndDropped(pieces) => {
            let mut reader = made.body.reader();
            for _ in 0..pieces {
                made.sender
                    .unbounded_send(piece())
                    .expect("the producer takes a piece");
                let _ = reader.recv().await;
            }
            None
        }
        ReaderBefore::TookTheEnd => {
            let mut reader = made.body.reader();
            made.sender
                .unbounded_send(piece())
                .expect("the producer takes a piece");
            made.sender.close_channel();
            while reader.recv().await.is_some() {}
            None
        }
    }
}

/// Has the producer of `made` yield `then`.
fn producer_yields(made: &Made, then: Then) {
    match then {
        Then::Ends(pieces) => {
            for _ in 0..pieces {
                let _ = made.sender.unbounded_send(piece());
            }
            made.sender.close_channel();
        }
        Then::Fails(pieces) => {
            for _ in 0..pieces {
                let _ = made.sender.unbounded_send(piece());
            }
            let _ = made
                .sender
                .unbounded_send(Err(PayloadError::Incomplete(None)));
        }
        Then::Stalls(pieces) => {
            for _ in 0..pieces {
                let _ = made.sender.unbounded_send(piece());
            }
        }
        Then::ComesWithinTheWait(pieces) => {
            let sender = made.sender.clone();
            ntex::rt::spawn(async move {
                for _ in 0..pieces {
                    ntex::time::sleep(GAP).await;
                    let _ = sender.unbounded_send(piece());
                }
                sender.close_channel();
            });
        }
    }
}

/// The state of `body` when it is of `Kind::Finite`; `None` for another
/// kind.
fn state_of(body: &RequestBody) -> Option<BodyState> {
    match &body.0 {
        Kind::Finite(finite) => Some(finite.state.get()),
        Kind::None | Kind::Passthrough(_) => None,
    }
}

/// A waker that counts its wakes and passes each on to `inner`.
struct Counting {
    inner: std::task::Waker,
    wakes: AtomicUsize,
}

impl Wake for Counting {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.wakes.fetch_add(1, Ordering::SeqCst);
        self.inner.wake_by_ref();
    }
}

/// [`RequestBody::poll_unread`] of `body` with a [`Counting`] waker around
/// that of `cx`, and whether that waker was woken during the poll.
fn counted_poll_unread(
    body: &RequestBody,
    cx: &mut Context<'_>,
) -> (Poll<Result<(), BodyFailed>>, bool) {
    let counting = Arc::new(Counting {
        inner: cx.waker().clone(),
        wakes: AtomicUsize::new(0),
    });
    let waker = std::task::Waker::from(Arc::clone(&counting));
    let polled = body.poll_unread(&mut Context::from_waker(&waker));
    (polled, counting.wakes.load(Ordering::SeqCst) > 0)
}

/// What a read by [`RequestBody::poll_unread`] did.
#[derive(Debug, PartialEq, Eq)]
struct Unread {
    /// What it was ready with; `None` when its first poll was pending.
    outcome: Option<Result<(), BodyFailed>>,
    /// The state of a body of `Kind::Finite` then; `None` for another kind.
    state: Option<BodyState>,
    /// The bytes that the producer yielded to the read.
    taken: usize,
    /// The producer was dropped then.
    dropped: bool,
    /// The poll that was ready woke the task that polled it during that
    /// poll.
    woke: bool,
}

/// What [`RequestBody::poll_unread`], polled until it is ready, did to the
/// body that `given` and `head` make, after the reader did `before`, while
/// the producer yields `then`; when the reader holds the body, what its
/// first poll did.
async fn unread_of(head: Head, given: Given, before: ReaderBefore, then: Then) -> Unread {
    let idle = match then {
        Then::ComesWithinTheWait(_) => LONG_IDLE,
        Then::Ends(_) | Then::Fails(_) | Then::Stalls(_) => IDLE,
    };
    let made = made(head, given, idle);
    let held = reader_does(&made, before).await;
    let before = made.yielded.get();
    producer_yields(&made, then);
    let mut woke = false;
    let outcome = if held.is_some() {
        match std::future::poll_fn(|cx| Poll::Ready(counted_poll_unread(&made.body, cx).0)).await {
            Poll::Ready(outcome) => Some(outcome),
            Poll::Pending => None,
        }
    } else {
        let outcome = std::future::poll_fn(|cx| {
            let (polled, woken) = counted_poll_unread(&made.body, cx);
            woke = woken;
            polled
        })
        .await;
        Some(outcome)
    };
    let unread = Unread {
        outcome,
        state: state_of(&made.body),
        taken: made.yielded.get() - before,
        dropped: made.dropped.get(),
        woke,
    };
    drop((held, made));
    unread
}

/// What the reader of the body of a [`Producer`] of two pieces and its end
/// does after a first poll of [`RequestBody::poll_unread`] found the body
/// held by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderAfter {
    /// It holds the body.
    Holds,
    /// It takes one piece and is dropped.
    TakesAPieceAndIsDropped,
    /// It takes the pieces and the end.
    TakesTheEnd,
}

/// Whether the waker of a first poll of [`RequestBody::poll_unread`] that
/// found the body of a [`Producer`] of two pieces and its end held by its
/// reader is woken once the reader did `after`, and what a later read by
/// `poll_unread`, polled until it is ready, then takes, with the state of
/// the body once it is ready.
async fn after_the_reader(after: ReaderAfter) -> (bool, usize, Option<BodyState>) {
    let made = made(Head::Plain, Given::Producer, IDLE);
    let mut reader = Some(made.body.reader());
    for _ in 0..2 {
        let _ = made.sender.unbounded_send(piece());
    }
    made.sender.close_channel();
    let first = Arc::new(Counting {
        inner: futures::task::noop_waker(),
        wakes: AtomicUsize::new(0),
    });
    let waker = std::task::Waker::from(Arc::clone(&first));
    assert!(
        made.body
            .poll_unread(&mut Context::from_waker(&waker))
            .is_pending(),
        "a body that its reader holds is left to it"
    );
    match after {
        ReaderAfter::Holds => {}
        ReaderAfter::TakesAPieceAndIsDropped => {
            let mut taken = reader.take().expect("the reader is held");
            let _ = taken.recv().await;
        }
        ReaderAfter::TakesTheEnd => {
            let mut taken = reader.take().expect("the reader is held");
            while taken.recv().await.is_some() {}
        }
    }
    let woken = first.wakes.load(Ordering::SeqCst) > 0;
    let before = made.yielded.get();
    if reader.is_none() {
        let _ = std::future::poll_fn(|cx| made.body.poll_unread(cx)).await;
    }
    let taken = made.yielded.get() - before;
    let state = state_of(&made.body);
    drop((reader, made));
    (woken, taken, state)
}

/// When the work of a handler is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Work {
    /// At its first poll, with `7`.
    Ready,
    /// Never.
    Waits,
}

/// What [`RequestBody::while_unread`] of the body of a [`Producer`] that
/// yields `then` gives for a work of `work`; `None` when it gives nothing
/// within the step deadline.
async fn while_unread_of(then: Then, work: Work) -> Option<Result<u8, BodyFailed>> {
    let made = made(Head::Plain, Given::Producer, IDLE);
    producer_yields(&made, then);
    let unread = made.body.while_unread(async move {
        match work {
            Work::Ready => 7,
            Work::Waits => std::future::pending().await,
        }
    });
    let deadline = Millis::from(crate::tests::step_deadline());
    let outcome = ntex::time::timeout(deadline, unread).await.ok();
    drop(made);
    outcome
}

/// What [`RequestBody::discard`] did to the body that `given` and `head`
/// make, after the reader did `before`, while the producer yields `then`.
async fn discard_of(head: Head, given: Given, before: ReaderBefore, then: Then) -> Discarded {
    let idle = match then {
        Then::ComesWithinTheWait(_) => LONG_IDLE,
        Then::Ends(_) | Then::Fails(_) | Then::Stalls(_) => IDLE,
    };
    let made = made(head, given, idle);
    let held = reader_does(&made, before).await;
    let before = made.yielded.get();
    producer_yields(&made, then);
    made.body.discard().await;
    let discarded = Discarded {
        state: state_of(&made.body),
        taken: made.yielded.get() - before,
        dropped: made.dropped.get(),
    };
    drop((held, made));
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
        Kind::None | Kind::Passthrough(_) => None,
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
    }
    expect(crate::tests::run_ntex(unread_of(head, given, before, then))) as the_read_of_a_request_body_while_its_handler_works {
        let head = Head::Plain;
        let given = Given::Producer;
        let before = ReaderBefore::NotIssued;
        let then = Then::Ends(2);

        to reads_it_to_its_end_drops_it_and_wakes_its_task {
            equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Ended), taken: 16, dropped: true, woke: true })
        }
        when it_yields_an_error {
            let then = Then::Fails(1);
            to stops_at_the_error_drops_it_and_gives_the_failure {
                equal(Unread { outcome: Some(Err(BodyFailed)), state: Some(BodyState::Ended), taken: 8, dropped: true, woke: true })
            }
        }
        when its_pieces_exceed_the_limit {
            let then = Then::Ends(10);
            to stops_at_the_piece_past_the_limit_drops_it_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Exhausted), taken: 72, dropped: true, woke: true })
            }
        }
        when it_stays_pending_for_the_wait {
            let then = Then::Stalls(1);
            to stops_at_the_end_of_the_wait_drops_it_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Exhausted), taken: 8, dropped: true, woke: true })
            }
        }
        when a_reader_took_a_part_and_was_dropped {
            let before = ReaderBefore::TookAndDropped(2);
            to reads_the_rest_to_its_end_drops_it_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Ended), taken: 16, dropped: true, woke: true })
            }
        }
        when a_reader_holds_it {
            let before = ReaderBefore::Held;
            to leaves_it_to_the_reader_and_waits {
                equal(Unread { outcome: None, state: Some(BodyState::Reading), taken: 0, dropped: false, woke: false })
            }
        }
        when a_reader_took_its_end {
            let before = ReaderBefore::TookTheEnd;
            let then = Then::Ends(0);
            to has_nothing_to_read_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Ended), taken: 0, dropped: true, woke: true })
            }
        }
        when its_declared_length_exceeds_the_limit {
            let head = Head::DeclaredBeyond;
            to has_nothing_to_read_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: Some(BodyState::Exhausted), taken: 0, dropped: true, woke: true })
            }
        }
        when the_head_has_the_upgrade_flag {
            let head = Head::UpgradeFlag;
            to leaves_it_as_it_is_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: None, taken: 0, dropped: false, woke: true })
            }
        }
        when the_request_has_no_body {
            let given = Given::NoBody;
            to has_nothing_to_read_and_wakes_its_task {
                equal(Unread { outcome: Some(Ok(())), state: None, taken: 0, dropped: false, woke: true })
            }
        }
    }
    expect(crate::tests::run_ntex(after_the_reader(after))) as the_wait_of_the_read_for_the_reader_of_a_request_body {
        let after = ReaderAfter::Holds;

        to goes_on_while_the_reader_holds_it { equal((false, 0, Some(BodyState::Reading))) }
        when the_reader_is_dropped_before_the_end {
            let after = ReaderAfter::TakesAPieceAndIsDropped;
            to ends_and_the_read_takes_the_rest { equal((true, 8, Some(BodyState::Ended))) }
        }
        when the_reader_takes_the_end {
            let after = ReaderAfter::TakesTheEnd;
            to ends_with_nothing_left_to_read { equal((true, 0, Some(BodyState::Ended))) }
        }
    }
    expect(crate::tests::run_ntex(while_unread_of(then, work))) as the_work_of_a_handler_while_its_request_body_is_read {
        let then = Then::Ends(2);
        let work = Work::Ready;

        to gives_the_output_of_the_work { equal(Some(Ok(7))) }
        when the_body_yields_an_error {
            let then = Then::Fails(1);
            to gives_the_output_of_the_work_that_is_ready { equal(Some(Ok(7))) }
            when the_work_waits {
                let work = Work::Waits;
                to gives_the_failure { equal(Some(Err(BodyFailed))) }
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
