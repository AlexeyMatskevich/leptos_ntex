//! What `RequestBody::reader` hands out, what `RequestBody::poll_unread`
//! and `RequestBody::poll_discard` read, by what `RequestBody::new` was
//! given, what the reader did before them, and what the payload yields once
//! they poll it, and what `RequestBody::while_unread` gives; and what each
//! poll and drop of a payload of the application that panics, [`Panics`],
//! gives at each [`Moment`] at which the body is read or dropped.
//!
//! Pruned: a payload of `Payload::H2`, whose `ntex::http::h2::Payload` a
//! specification cannot make: `Payload::create` of ntex 3.12.3 takes an
//! `ntex_h2::Capacity`, and `Capacity::new` of ntex-h2 3.13.0 is private.
//! Of the payloads that panic:
//! - When the last handle drops, for a declared length beyond the limit,
//!   and for the upgrade flag, no poll of the payload comes first (the drop
//!   of an `Unbound` in `src/owner.rs`, the check of `BodyState::Oversized`
//!   at the top of `Finite::poll_drain`, and the arms of `Kind::Passthrough`
//!   of `RequestBody::poll_unread` and `RequestBody::poll_discard`): of the
//!   panics, which differ by what a poll yields, `Panic::InItsDrop` stands
//!   for those whose destructor panics, and, for a declared length beyond
//!   the limit, `Panic::AtTheFirstPoll` for those that panic at a poll.
//! - The moments with a reader for the upgrade flag: the reader hands the
//!   payload out as it is (`RequestBody::reader`), and the body no longer
//!   holds it.
//! - A destructor that panics beyond the limit or after the wait, for the
//!   reader: the reader has no exit at the limit or after the wait (`Reader`
//!   in `src/entry/reply.rs`).
//! - The panics other than at the first poll at the end of a response over
//!   HTTP/2: what `Contained` does after a discard that failed depends on
//!   whether it holds the connection (`held` in `src/entry/reply.rs`), and
//!   the panics at the end of a response over HTTP/1.1 vary how the discard
//!   failed.

use super::*;
use crate::owner::Boundary;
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

/// What the reader of the body of a [`Producer`] of two pieces, then its
/// end or an error, does after a first poll of [`RequestBody::poll_unread`]
/// found the body held by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderAfter {
    /// It holds the body, whose producer yields its end.
    Holds,
    /// It takes one piece and is dropped; the producer yields its end.
    TakesAPieceAndIsDropped,
    /// It takes the pieces and the end.
    TakesTheEnd,
    /// It takes the pieces and the error.
    TakesTheError,
}

impl ReaderAfter {
    /// What the producer of the body yields.
    fn then(self) -> Then {
        match self {
            Self::Holds | Self::TakesAPieceAndIsDropped | Self::TakesTheEnd => Then::Ends(2),
            Self::TakesTheError => Then::Fails(2),
        }
    }
}

/// Whether the waker of a first poll of [`RequestBody::poll_unread`] that
/// found the body of a [`Producer`] of two pieces, then what
/// [`ReaderAfter::then`] gives, held by its reader is woken once the reader
/// did `after`, and what a later read by `poll_unread`, polled until it is
/// ready, then takes, with the state of the body once it is ready.
async fn after_the_reader(after: ReaderAfter) -> (bool, usize, Option<BodyState>) {
    let made = made(Head::Plain, Given::Producer, IDLE);
    let mut reader = Some(made.body.reader());
    producer_yields(&made, after.then());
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
        ReaderAfter::TakesTheEnd | ReaderAfter::TakesTheError => {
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
    made.body
        .discard()
        .await
        .expect("a producer that does not panic is discarded");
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
/// makes for a request with a [`Producer`], to an application that
/// registered an [`UnreadBodyIdle`] of `idle` when there is one.
fn wait_of_route(idle: Option<Millis>) -> Option<Millis> {
    let mut request = TestRequest::default();
    if let Some(idle) = idle {
        request = request.app_value(UnreadBodyIdle(idle));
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

/// The text of the panics of a [`Panics`] payload.
const PANIC: &str = "the payload of the request panicked";

/// Where a [`Panics`] payload panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panic {
    /// At its first poll.
    AtTheFirstPoll,
    /// At its second poll, after it yielded a piece at its first.
    AfterAPiece,
    /// In its destructor, after it yielded a piece and its end.
    InItsDrop,
    /// In its destructor, after it yielded an error.
    InItsDropAfterAnError,
    /// In its destructor, after it yielded more than [`LIMIT`] bytes: it
    /// yields a piece at each poll.
    InItsDropBeyondTheLimit,
    /// In its destructor, after it yielded a piece and then stayed pending
    /// for the wait for the next piece.
    InItsDropAfterTheWait,
}

impl Panic {
    /// Whether its destructor panics.
    fn in_its_drop(self) -> bool {
        match self {
            Self::AtTheFirstPoll | Self::AfterAPiece => false,
            Self::InItsDrop
            | Self::InItsDropAfterAnError
            | Self::InItsDropBeyondTheLimit
            | Self::InItsDropAfterTheWait => true,
        }
    }
}

/// Panics with the text [`PANIC`], through `std::panic::resume_unwind`,
/// which runs no panic hook, so the panic prints nothing.
fn panics() -> ! {
    std::panic::resume_unwind(Box::new(PANIC))
}

/// A payload of the application, such as a `Payload::Stream` that a
/// middleware puts in place of the body of a request, that panics where its
/// [`Panic`] says, with the text [`PANIC`].
struct Panics {
    panic: Panic,
    polls: usize,
}

impl Stream for Panics {
    type Item = Result<Bytes, PayloadError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.polls += 1;
        match (self.panic, self.polls) {
            (Panic::AtTheFirstPoll, _) | (Panic::AfterAPiece, 2..) => panics(),
            (Panic::AfterAPiece | Panic::InItsDrop | Panic::InItsDropAfterTheWait, 1)
            | (Panic::InItsDropBeyondTheLimit, _) => Poll::Ready(Some(piece())),
            (Panic::InItsDrop, _) => Poll::Ready(None),
            (Panic::InItsDropAfterAnError, _) => {
                Poll::Ready(Some(Err(PayloadError::Incomplete(None))))
            }
            (Panic::InItsDropAfterTheWait, _) => Poll::Pending,
            (Panic::AfterAPiece, 0) => unreachable!("the count of polls starts at one"),
        }
    }
}

impl Drop for Panics {
    fn drop(&mut self) {
        if self.panic.in_its_drop() && !std::thread::panicking() {
            panics();
        }
    }
}

/// Where the body of a [`Panics`] payload is polled or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moment {
    /// [`RequestBody::poll_unread`], polled until it is ready, with no
    /// reader handed out: the read of the body while the handler works.
    WhileTheHandlerWorks,
    /// [`RequestBody::poll_unread`], polled until it is ready, after a
    /// reader was handed out and dropped before it took anything.
    WhileTheHandlerWorksAfterTheReaderLetGo,
    /// [`RequestBody::discard`] with no reader handed out: the read of the
    /// body once the handler answered, before the head of the response goes
    /// to ntex.
    OnceTheHandlerAnswered,
    /// [`RequestBody::discard`] after a reader was handed out and dropped
    /// before it took anything.
    OnceTheHandlerAnsweredAfterTheReaderLetGo,
    /// The body of a response that [`contain`] hands out at [`Exit::Reply`]
    /// over a connection of HTTP/1.1, polled to its end, after a reader was
    /// handed out and dropped before it took anything: the read of the body
    /// at the end of the response.
    AtTheEndOfTheResponse,
    /// [`Moment::AtTheEndOfTheResponse`] over a connection of HTTP/2, which
    /// [`contain`] does not hold.
    AtTheEndOfAResponseOverHttp2,
    /// [`Moment::AtTheEndOfTheResponse`] with no reader handed out.
    AtTheEndOfAResponseThatHandedOutNoReader,
    /// [`Moment::AtTheEndOfTheResponse`] for a request of HEAD, whose body
    /// [`contain`] never polls, with no reader handed out.
    AtTheEndOfAResponseToHead,
    /// The reader of [`RequestBody::reader`], polled until it ends.
    InTheReader,
    /// The last handle of the body, dropped with no read.
    WhenItsLastHandleDrops,
}

/// What the call of a [`Moment`] gave when no panic left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gave {
    /// Nothing: the moment drops the body or ends the reader.
    Nothing,
    /// Ready, with nothing left to read.
    Ready,
    /// The failure of an error of the body.
    Failed,
    /// The stop of a panic of the payload.
    Panicked,
    /// The body of the response ended: with an error when `failed`, and
    /// with the connection terminated when `terminated`.
    Ended { failed: bool, terminated: bool },
}

/// What a moment did with the body of a [`Panics`] payload.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    /// A panic left the call of the moment.
    left: bool,
    /// What that call gave, when no panic left it.
    gave: Gave,
    /// The state of a body of `Kind::Finite` after the call; before it for
    /// [`Moment::WhenItsLastHandleDrops`]; `None` for another kind.
    state: Option<BodyState>,
    /// The boundaries at which the adapter reported a panic with the text
    /// [`PANIC`] on the thread of the moment.
    reports: Vec<crate::owner::Boundary>,
}

/// What [`RequestBody::poll_unread`] was ready with, as a [`Gave`].
fn gave_by_the_read(ready: Result<(), BodyFailed>) -> Gave {
    match ready {
        Ok(()) => Gave::Ready,
        Err(BodyFailed::Errored) => Gave::Failed,
        Err(BodyFailed::Panicked) => Gave::Panicked,
    }
}

/// What [`RequestBody::discard`] returned, as a [`Gave`].
fn gave_by_the_discard(returned: Result<(), Stopped>) -> Gave {
    match returned {
        Ok(()) => Gave::Ready,
        Err(Stopped::Panicked) => Gave::Panicked,
        Err(Stopped::ScopeClosed) => {
            panic!("the specification expects RequestBody::discard to stop by a panic only")
        }
    }
}

/// Polls `poll` until it is ready, catching a panic of each poll: `None`
/// when a panic left a poll.
async fn caught_until_ready<T>(mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>) -> Option<T> {
    std::future::poll_fn(|cx| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| poll(cx))) {
            Ok(Poll::Ready(ready)) => Poll::Ready(Some(ready)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(None),
        }
    })
    .await
}

/// What `moment` did with the body that `head` makes with a [`Panics`]
/// payload that panics where `panic` says.
async fn panicking(head: Head, moment: Moment, panic: Panic) -> Seen {
    let mut request = TestRequest::default();
    match head {
        Head::Plain => {}
        Head::DeclaredBeyond => request = request.header(header::CONTENT_LENGTH, "65"),
        Head::UpgradeFlag => request = request.header(header::CONNECTION, "upgrade"),
    }
    let req = request.to_http_request();
    let payload = Payload::Stream(Box::pin(Panics { panic, polls: 0 }));
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        RequestBody::new(&req, payload, LIMIT, IDLE)
    }));
    let seen = |left, gave, state| Seen {
        left,
        gave,
        state,
        reports: crate::owner::journal::reports_on(std::thread::current().id(), PANIC),
    };
    let Ok(body) = made else {
        return seen(true, Gave::Nothing, None);
    };
    let let_go = |body: &RequestBody| drop(body.reader());
    let gave = match moment {
        Moment::WhileTheHandlerWorks | Moment::WhileTheHandlerWorksAfterTheReaderLetGo => {
            if moment == Moment::WhileTheHandlerWorksAfterTheReaderLetGo {
                let_go(&body);
            }
            caught_until_ready(|cx| body.poll_unread(cx))
                .await
                .map(gave_by_the_read)
        }
        Moment::OnceTheHandlerAnswered | Moment::OnceTheHandlerAnsweredAfterTheReaderLetGo => {
            if moment == Moment::OnceTheHandlerAnsweredAfterTheReaderLetGo {
                let_go(&body);
            }
            let mut discard = std::pin::pin!(body.discard());
            caught_until_ready(|cx| discard.as_mut().poll(cx))
                .await
                .map(gave_by_the_discard)
        }
        Moment::AtTheEndOfTheResponse
        | Moment::AtTheEndOfAResponseOverHttp2
        | Moment::AtTheEndOfAResponseThatHandedOutNoReader
        | Moment::AtTheEndOfAResponseToHead => {
            if let Moment::AtTheEndOfTheResponse | Moment::AtTheEndOfAResponseOverHttp2 = moment {
                let_go(&body);
            }
            let (_peer, transport) = ntex::io::testing::IoTest::create();
            let io = ntex::io::Io::new(transport, ntex::SharedCfg::default());
            let version = match moment {
                Moment::AtTheEndOfAResponseOverHttp2 => Version::HTTP_2,
                _ => Version::HTTP_11,
            };
            let mut response = contain(
                version,
                Some(io.get_ref().clone()),
                HttpResponse::Ok().body("the page"),
                Exit::Reply {
                    head_only: moment == Moment::AtTheEndOfAResponseToHead,
                    request: body.clone(),
                },
                PROBE_PERIOD,
            );
            let mut out = response.take_body();
            let mut failed = false;
            caught_until_ready(|cx| {
                loop {
                    match out.poll_next_chunk(cx) {
                        Poll::Ready(Some(Ok(_))) => {}
                        Poll::Ready(Some(Err(_))) => {
                            failed = true;
                            return Poll::Ready(());
                        }
                        Poll::Ready(None) => return Poll::Ready(()),
                        Poll::Pending => return Poll::Pending,
                    }
                }
            })
            .await
            .map(|()| Gave::Ended {
                failed,
                terminated: !io.is_active(),
            })
        }
        Moment::InTheReader => {
            let mut reader = body.reader();
            caught_until_ready(|cx| {
                loop {
                    match reader.poll_recv(cx) {
                        Poll::Ready(Some(_)) => {}
                        Poll::Ready(None) => return Poll::Ready(()),
                        Poll::Pending => return Poll::Pending,
                    }
                }
            })
            .await
            .map(|()| Gave::Nothing)
        }
        Moment::WhenItsLastHandleDrops => {
            let state = state_of(&body);
            let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(body)));
            return seen(dropped.is_err(), Gave::Nothing, state);
        }
    };
    let state = state_of(&body);
    match gave {
        Some(gave) => seen(false, gave, state),
        None => seen(true, Gave::Nothing, state),
    }
}

/// Whether the waker of a poll of [`RequestBody::poll_unread`] that found
/// the body of a [`Panics`] payload that panics where `panic` says held by
/// its reader is woken once the reader, polled until it ends or a panic
/// leaves its poll, met that panic.
async fn the_read_after_a_reader_whose_payload_panics(panic: Panic) -> bool {
    let req = TestRequest::default().to_http_request();
    let payload = Payload::Stream(Box::pin(Panics { panic, polls: 0 }));
    let body = RequestBody::new(&req, payload, LIMIT, IDLE);
    let mut reader = body.reader();
    let waiting = Arc::new(Counting {
        inner: futures::task::noop_waker(),
        wakes: AtomicUsize::new(0),
    });
    let waker = std::task::Waker::from(Arc::clone(&waiting));
    assert!(
        body.poll_unread(&mut Context::from_waker(&waker))
            .is_pending(),
        "a body that its reader holds is left to it"
    );
    let _ = caught_until_ready(|cx| {
        loop {
            match reader.poll_recv(cx) {
                Poll::Ready(Some(_)) => {}
                Poll::Ready(None) => return Poll::Ready(()),
                Poll::Pending => return Poll::Pending,
            }
        }
    })
    .await;
    waiting.wakes.load(Ordering::SeqCst) > 0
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
    expect(crate::tests::support::runtime::run(move || discard_of(head, given, before, then))) as the_discard_of_a_request_body {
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
    expect(crate::tests::support::runtime::run(move || unread_of(head, given, before, then))) as the_read_of_a_request_body_while_its_handler_works {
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
                equal(Unread { outcome: Some(Err(BodyFailed::Errored)), state: Some(BodyState::Ended), taken: 8, dropped: true, woke: true })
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
    expect(crate::tests::support::runtime::run(move || after_the_reader(after))) as the_wait_of_the_read_for_the_reader_of_a_request_body {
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
        when the_reader_takes_an_error {
            let after = ReaderAfter::TakesTheError;
            to ends_with_nothing_left_to_read { equal((true, 0, Some(BodyState::Ended))) }
        }
    }
    expect(crate::tests::support::runtime::run(move || while_unread_of(then, work))) as the_work_of_a_handler_while_its_request_body_is_read {
        let then = Then::Ends(2);
        let work = Work::Ready;

        to gives_the_output_of_the_work { equal(Some(Ok(7))) }
        when the_body_yields_an_error {
            let then = Then::Fails(1);
            to gives_the_output_of_the_work_that_is_ready { equal(Some(Ok(7))) }
            when the_work_waits {
                let work = Work::Waits;
                to gives_the_failure { equal(Some(Err(BodyFailed::Errored))) }
            }
        }
    }
    expect(crate::tests::support::runtime::run(move || readers_of(head))) as the_readers_of_a_request_body {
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

lets_expect! {
    expect(crate::tests::support::runtime::run(move || panicking(head, moment, panic))) as a_request_body_whose_payload_panics {
        let head = Head::Plain;
        let moment = Moment::WhileTheHandlerWorks;
        let panic = Panic::AtTheFirstPoll;

        to stops_the_read_and_reports_the_panic {
            equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
        }
        when it_panics_after_a_piece {
            let panic = Panic::AfterAPiece;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
        }
        when it_panics_in_its_drop_at_its_end {
            let panic = Panic::InItsDrop;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
            }
        }
        when it_panics_in_its_drop_after_an_error {
            let panic = Panic::InItsDropAfterAnError;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
            }
        }
        when it_panics_in_its_drop_beyond_the_limit {
            let panic = Panic::InItsDropBeyondTheLimit;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
        }
        when it_panics_in_its_drop_after_the_wait {
            let panic = Panic::InItsDropAfterTheWait;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
        }
        when the_reader_let_go_of_it {
            let moment = Moment::WhileTheHandlerWorksAfterTheReaderLetGo;
            to stops_the_read_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
            when it_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_at_its_end {
                let panic = Panic::InItsDrop;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_an_error {
                let panic = Panic::InItsDropAfterAnError;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_beyond_the_limit {
                let panic = Panic::InItsDropBeyondTheLimit;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_the_wait {
                let panic = Panic::InItsDropAfterTheWait;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
        }
        when the_handler_answered {
            let moment = Moment::OnceTheHandlerAnswered;
            to stops_the_discard_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
            when it_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_at_its_end {
                let panic = Panic::InItsDrop;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_an_error {
                let panic = Panic::InItsDropAfterAnError;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_beyond_the_limit {
                let panic = Panic::InItsDropBeyondTheLimit;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_the_wait {
                let panic = Panic::InItsDropAfterTheWait;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when the_reader_let_go_of_it {
                let moment = Moment::OnceTheHandlerAnsweredAfterTheReaderLetGo;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
                when it_panics_after_a_piece {
                    let panic = Panic::AfterAPiece;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_at_its_end {
                    let panic = Panic::InItsDrop;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_after_an_error {
                    let panic = Panic::InItsDropAfterAnError;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_beyond_the_limit {
                    let panic = Panic::InItsDropBeyondTheLimit;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_after_the_wait {
                    let panic = Panic::InItsDropAfterTheWait;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
            }
        }
        when the_response_ends {
            let moment = Moment::AtTheEndOfTheResponse;
            to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
            }
            when it_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_at_its_end {
                let panic = Panic::InItsDrop;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_an_error {
                let panic = Panic::InItsDropAfterAnError;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_beyond_the_limit {
                let panic = Panic::InItsDropBeyondTheLimit;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when it_panics_in_its_drop_after_the_wait {
                let panic = Panic::InItsDropAfterTheWait;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when the_response_is_over_http_2 {
                let moment = Moment::AtTheEndOfAResponseOverHttp2;
                to ends_the_response_with_an_error_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: false }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
            }
            when the_response_is_to_head {
                let moment = Moment::AtTheEndOfAResponseToHead;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
                when it_panics_after_a_piece {
                    let panic = Panic::AfterAPiece;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_at_its_end {
                    let panic = Panic::InItsDrop;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_after_an_error {
                    let panic = Panic::InItsDropAfterAnError;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Ended), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_beyond_the_limit {
                    let panic = Panic::InItsDropBeyondTheLimit;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
                when it_panics_in_its_drop_after_the_wait {
                    let panic = Panic::InItsDropAfterTheWait;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
            }
        }
        when the_reader_reads_it {
            let moment = Moment::InTheReader;
            to leaves_the_panic_to_the_caller_of_the_reader {
                equal(Seen { left: true, gave: Gave::Nothing, state: Some(BodyState::Exhausted), reports: vec![] })
            }
            when it_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to leaves_the_panic_to_the_caller_of_the_reader {
                    equal(Seen { left: true, gave: Gave::Nothing, state: Some(BodyState::Exhausted), reports: vec![] })
                }
            }
            when it_panics_in_its_drop_at_its_end {
                let panic = Panic::InItsDrop;
                to leaves_the_panic_to_the_caller_of_the_reader {
                    equal(Seen { left: true, gave: Gave::Nothing, state: Some(BodyState::Ended), reports: vec![] })
                }
            }
            when it_panics_in_its_drop_after_an_error {
                let panic = Panic::InItsDropAfterAnError;
                to leaves_the_panic_to_the_caller_of_the_reader {
                    equal(Seen { left: true, gave: Gave::Nothing, state: Some(BodyState::Ended), reports: vec![] })
                }
            }
        }
        when its_last_handle_drops_unread {
            let moment = Moment::WhenItsLastHandleDrops;
            let panic = Panic::InItsDrop;
            to reports_the_panic_of_its_drop_as_a_destructor {
                equal(Seen { left: false, gave: Gave::Nothing, state: Some(BodyState::Unissued), reports: vec![Boundary::Destructor] })
            }
        }
        when its_declared_length_exceeds_the_limit {
            let head = Head::DeclaredBeyond;
            to ends_the_read_without_a_poll {
                equal(Seen { left: false, gave: Gave::Ready, state: Some(BodyState::Exhausted), reports: vec![] })
            }
            when it_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to stops_the_read_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                }
                when the_reader_let_go_of_it {
                    let moment = Moment::WhileTheHandlerWorksAfterTheReaderLetGo;
                    to stops_the_read_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                }
                when the_handler_answered {
                    let moment = Moment::OnceTheHandlerAnswered;
                    to stops_the_discard_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                    when the_reader_let_go_of_it {
                        let moment = Moment::OnceTheHandlerAnsweredAfterTheReaderLetGo;
                        to stops_the_discard_and_reports_the_panic {
                            equal(Seen { left: false, gave: Gave::Panicked, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                        }
                    }
                }
                when the_response_ends {
                    let moment = Moment::AtTheEndOfTheResponse;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                    }
                    when the_response_is_over_http_2 {
                        let moment = Moment::AtTheEndOfAResponseOverHttp2;
                        to ends_the_response_with_an_error_and_reports_the_panic {
                            equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: false }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                        }
                    }
                    when the_response_is_to_head {
                        let moment = Moment::AtTheEndOfAResponseToHead;
                        to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                            equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: Some(BodyState::Exhausted), reports: vec![Boundary::Handler] })
                        }
                    }
                }
                when the_reader_reads_it {
                    let moment = Moment::InTheReader;
                    to has_nothing_to_read_and_keeps_the_payload {
                        equal(Seen { left: false, gave: Gave::Nothing, state: Some(BodyState::Oversized), reports: vec![] })
                    }
                }
                when its_last_handle_drops_unread {
                    let moment = Moment::WhenItsLastHandleDrops;
                    to reports_the_panic_of_its_drop_as_a_destructor {
                        equal(Seen { left: false, gave: Gave::Nothing, state: Some(BodyState::Oversized), reports: vec![Boundary::Destructor] })
                    }
                }
            }
        }
        when the_head_has_the_upgrade_flag {
            let head = Head::UpgradeFlag;
            let panic = Panic::InItsDrop;
            to leaves_it_as_it_is {
                equal(Seen { left: false, gave: Gave::Ready, state: None, reports: vec![] })
            }
            when the_handler_answered {
                let moment = Moment::OnceTheHandlerAnswered;
                to stops_the_discard_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Panicked, state: None, reports: vec![Boundary::Handler] })
                }
            }
            when the_response_ends_with_no_reader_handed_out {
                let moment = Moment::AtTheEndOfAResponseThatHandedOutNoReader;
                to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                    equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: None, reports: vec![Boundary::Handler] })
                }
                when the_response_is_to_head {
                    let moment = Moment::AtTheEndOfAResponseToHead;
                    to ends_the_response_with_an_error_terminates_the_connection_and_reports_the_panic {
                        equal(Seen { left: false, gave: Gave::Ended { failed: true, terminated: true }, state: None, reports: vec![Boundary::Handler] })
                    }
                }
            }
            when its_last_handle_drops_unread {
                let moment = Moment::WhenItsLastHandleDrops;
                to reports_the_panic_of_its_drop_as_a_destructor {
                    equal(Seen { left: false, gave: Gave::Nothing, state: None, reports: vec![Boundary::Destructor] })
                }
            }
        }
    }
    expect(crate::tests::support::runtime::run(move || the_read_after_a_reader_whose_payload_panics(panic))) as the_read_that_waits_for_a_reader_whose_payload_panics {
        let panic = Panic::AtTheFirstPoll;

        to is_woken { be_true }
        when it_panics_after_a_piece {
            let panic = Panic::AfterAPiece;
            to is_woken { be_true }
        }
        when it_panics_in_its_drop_at_its_end {
            let panic = Panic::InItsDrop;
            to is_woken { be_true }
        }
        when it_panics_in_its_drop_after_an_error {
            let panic = Panic::InItsDropAfterAnError;
            to is_woken { be_true }
        }
    }
}
