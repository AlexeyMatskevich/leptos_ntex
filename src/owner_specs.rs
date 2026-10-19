//! A stream held in a life keeps the life, and the body of a life that stops
//! yields one error, and stopping a life wakes the tasks that wait on what it
//! holds, and what a life holds is destroyed in the scope of the life, and the
//! payload of a caught panic is destroyed under the Owner of the code that
//! drops it, where a panic of its destructor is reported and does not leave the
//! drop, and the shell that [`spawn`] makes for a task on the ntex runtime
//! destroys the task, when it is dropped before the task ends, in the place
//! that [`spawn`] was given for the task, as [`Life::here`] says.

use super::*;
use futures::{Stream, StreamExt};
use leptos::prelude::{on_cleanup, provide_context, use_context};
use lets_expect::lets_expect;
use ntex::http::body::ResponseBody;

#[derive(Clone, Copy)]
struct Marker(u8);

/// The context of the Owner that is current where the fixture runs.
#[derive(Clone, Copy)]
struct CallerMarker(u8);

fn caller_marker() -> Option<u8> {
    use_context::<CallerMarker>().map(|marker| marker.0)
}

/// When the last handle of the life, other than the one that the stream
/// holds, drops.
#[derive(Clone, Copy)]
enum LifeRelease {
    /// Before the first poll of the stream.
    BeforeTheFirstPoll,
    /// After the first poll and before the second.
    BetweenPolls,
}

/// How the stream ends.
#[derive(Clone, Copy)]
enum StreamEnd {
    /// The stream ends and is then dropped.
    Ends,
    /// The stream is dropped while it waits.
    DroppedWhileWaiting,
}

/// What a stream held in a life saw, and when the life ended.
#[derive(Debug, PartialEq)]
struct Holding {
    /// The marker of the life that each of two polls of the stream read.
    marker_in_polls: Vec<Option<u8>>,
    /// The marker of the caller that is readable after each of the two
    /// polls, and after the stream was dropped.
    caller_marker_after: Vec<Option<u8>>,
    /// The cleanup hooks that ran while the stream was held, in order.
    cleanups_while_held: Vec<&'static str>,
    /// The cleanup hooks that ran once the stream was gone, in order.
    cleanups_after: Vec<&'static str>,
}

/// A stream that records the marker it reads in each poll, waits in its
/// first poll and ends in its second when `ends`.
struct MarkerStream {
    polls: Rc<RefCell<Vec<Option<u8>>>>,
    ends: bool,
}

impl Stream for MarkerStream {
    type Item = ();
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<()>> {
        let mut polls = self.polls.borrow_mut();
        polls.push(use_context::<Marker>().map(|marker| marker.0));
        if self.ends && polls.len() == 2 {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

fn holding(release: LifeRelease, end: StreamEnd) -> Holding {
    let caller = Owner::new_root(None);
    caller.with(|| provide_context(CallerMarker(7)));
    caller.set();
    let mut caller_marker_after = Vec::new();
    let cleanups = Arc::new(std::sync::Mutex::new(Vec::new()));
    let polls = Rc::new(RefCell::new(Vec::new()));
    let hook = |name: &'static str| {
        let cleanups = cleanups.clone();
        move || cleanups.lock().unwrap().push(name)
    };
    let life = Life::root(OnPanic::Contain, Tasks::Run, None);
    let life_hook = hook("life");
    life.enter(|| {
        provide_context(Marker(42));
        on_cleanup(life_hook);
    })
    .expect("the life runs");
    let mut stream = life.work_pinned(Box::pin(MarkerStream {
        polls: polls.clone(),
        ends: matches!(end, StreamEnd::Ends),
    }) as Pin<Box<dyn Stream<Item = ()>>>);
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let mut poll = || {
        let _ = Pin::new(&mut stream).poll_next(&mut cx);
        caller_marker_after.push(caller_marker());
    };
    match release {
        LifeRelease::BeforeTheFirstPoll => {
            drop(life);
            poll();
            poll();
        }
        LifeRelease::BetweenPolls => {
            poll();
            drop(life);
            poll();
        }
    }
    let cleanups_while_held = cleanups.lock().unwrap().clone();
    drop(stream);
    caller_marker_after.push(caller_marker());
    caller.unset();
    let marker_in_polls = polls.borrow().clone();
    let cleanups_after = cleanups.lock().unwrap().clone();
    Holding {
        marker_in_polls,
        caller_marker_after,
        cleanups_while_held,
        cleanups_after,
    }
}

/// When the life of a response body stops.
#[derive(Clone, Copy)]
enum Stop {
    /// It does not stop.
    Never,
    /// Application code of the life panicked after the body was attached
    /// and before it was polled.
    BeforeTheFirstPoll,
    /// The body panicked in its second poll.
    InTheSecondPoll,
}

/// What a poll of a body yielded.
#[derive(Debug, PartialEq)]
enum Polled {
    Chunk,
    Error,
    End,
}

/// Three polls of the body of a response attached to a life that contains
/// its panics, whose body yields two chunks.
fn polls_of_a_body(stop: Stop) -> Vec<Polled> {
    use ntex::http::body::MessageBody as _;
    let life = Life::root(OnPanic::Contain, Tasks::Run, None);
    let application = Life(life.0.clone());
    let chunks = futures::stream::iter(1..=2).map(move |chunk| {
        if chunk == 2 && matches!(stop, Stop::InTheSecondPoll) {
            std::panic::resume_unwind(Box::new("the body fails"));
        }
        Ok::<_, std::io::Error>(Bytes::from_static(b"chunk"))
    });
    let mut response = life
        .attach(HttpResponse::Ok().streaming(chunks))
        .expect("the life runs");
    if let Stop::BeforeTheFirstPoll = stop {
        let _ = application.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
    }
    drop(application);
    let mut body = response.take_body();
    let mut cx = Context::from_waker(std::task::Waker::noop());
    (0..3)
        .map(|_| match body.poll_next_chunk(&mut cx) {
            Poll::Ready(Some(Ok(_))) => Polled::Chunk,
            Poll::Ready(Some(Err(_))) => Polled::Error,
            Poll::Ready(None) => Polled::End,
            Poll::Pending => unreachable!("the chunks of the fixture are ready"),
        })
        .collect()
}

/// What happens to the life of a body before and while [`Life::attach`]
/// asks the body for its size.
#[derive(Clone, Copy)]
enum Sizing {
    /// The body answers.
    Answers,
    /// The body panics.
    Panics,
    /// Application code of the life panicked before the body was attached.
    StoppedBefore,
}

/// A body without chunks that reports a size of four bytes, counts the calls of
/// its `size`, and panics in them when `panics`.
struct Counted {
    calls: Rc<std::cell::Cell<usize>>,
    panics: bool,
}

impl MessageBody for Counted {
    fn size(&self) -> BodySize {
        self.calls.set(self.calls.get() + 1);
        if self.panics {
            std::panic::resume_unwind(Box::new("the size fails"));
        }
        BodySize::Sized(4)
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        Poll::Ready(None)
    }
}

/// The sizes that the body of the response that [`Life::attach`] made for
/// a [`Counted`] body reports when it is asked three times, the calls of
/// `size` of the [`Counted`] body, and whether the life was stopped
/// afterwards.
fn sizes_of_an_attached_body(sizing: Sizing) -> (Result<Vec<BodySize>, Stopped>, usize, bool) {
    use ntex::http::body::MessageBody as _;
    let life = Life::root(OnPanic::Contain, Tasks::Run, None);
    let observer = Life(life.0.clone());
    if let Sizing::StoppedBefore = sizing {
        let _ = life.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
    }
    let calls = Rc::new(std::cell::Cell::new(0));
    let attached = life.attach(HttpResponse::Ok().body(Body::from_message(Counted {
        calls: calls.clone(),
        panics: matches!(sizing, Sizing::Panics),
    })));
    let sizes = attached.map(|mut response| {
        let body = response.take_body();
        (0..3).map(|_| body.size()).collect()
    });
    (sizes, calls.get(), observer.0.stopped.get().is_some())
}

/// What a life holds, which a task polls.
#[derive(Clone, Copy)]
enum Held {
    Future,
    Stream,
    Body,
}

/// Counts the wakes of a task.
struct Wakes(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The wakes of the task that polled a value of `held` that waits, when
/// `polled`, after a panic of a task stops the life that holds it, and
/// whether the next poll of the value returns the cause.
fn woken_by_a_stop(held: Held, polled: bool) -> (usize, bool) {
    let life = Life::root(OnPanic::Contain, Tasks::Run, None);
    let wakes = Arc::new(Wakes(std::sync::atomic::AtomicUsize::new(0)));
    let waker = std::task::Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let mut future = life.work(std::future::pending::<()>());
    let mut stream = life.work_pinned(Box::pin(futures::stream::pending::<()>()));
    let mut body = life.in_life(
        Box::pin(ResponseBody::Body(Body::from_message(Waiting))),
        None,
        None,
    );
    let mut poll = |cx: &mut Context<'_>| match held {
        Held::Future => Pin::new(&mut future).poll(cx).map(|polled| polled.is_err()),
        Held::Stream => Pin::new(&mut stream)
            .poll_next(cx)
            .map(|item| matches!(item, Some(Err(_)))),
        Held::Body => body
            .poll_chunk(cx)
            .map(|chunk| matches!(chunk, Some(Err(_)))),
    };
    if polled {
        assert!(
            poll(&mut cx).is_pending(),
            "the value waits until the life stops"
        );
    }
    life.0.stop(
        Boundary::Task,
        Caught::new(Box::new("a task of the life fails")),
    );
    let woken = wakes.0.load(std::sync::atomic::Ordering::SeqCst);
    let stopped = matches!(poll(&mut cx), Poll::Ready(true));
    (woken, stopped)
}

/// How the value that a life holds comes to be destroyed.
#[derive(Clone, Copy)]
enum Destroyed {
    /// It is dropped while it waits.
    WhileItWaits,
    /// It panics in its poll, in a life that contains its panics.
    ByThePanicOfItsPoll,
    /// A task of the life panicked before the value was polled.
    ByAStopBeforeItsPoll,
}

/// A future, a stream and a body that waits in each poll, or panics in it
/// when `panics`, and records the marker that it reads when it is dropped.
struct Recorder {
    seen: Rc<RefCell<Vec<Option<u8>>>>,
    panics: bool,
}

impl Recorder {
    fn wait<T>(&self) -> Poll<T> {
        if self.panics {
            std::panic::resume_unwind(Box::new("the value fails"));
        }
        Poll::Pending
    }
}

impl Future for Recorder {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        self.wait()
    }
}

impl Stream for Recorder {
    type Item = ();
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<()>> {
        self.wait()
    }
}

impl MessageBody for Recorder {
    fn size(&self) -> BodySize {
        BodySize::Stream
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        self.wait()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.seen
            .borrow_mut()
            .push(use_context::<Marker>().map(|marker| marker.0));
    }
}

/// The markers that a value of `held`, in a life that provides
/// `Marker(42)` and contains its panics, read when it was destroyed as
/// `destroyed` says: it is polled once, and then dropped.
fn markers_when_destroyed(held: Held, destroyed: Destroyed) -> Vec<Option<u8>> {
    let life = Life::root(OnPanic::Contain, Tasks::Run, None);
    life.enter(|| provide_context(Marker(42)))
        .expect("the life runs");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let recorder = Recorder {
        seen: seen.clone(),
        panics: matches!(destroyed, Destroyed::ByThePanicOfItsPoll),
    };
    if let Destroyed::ByAStopBeforeItsPoll = destroyed {
        life.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the life fails")),
        );
    }
    let mut cx = Context::from_waker(std::task::Waker::noop());
    match held {
        Held::Future => {
            let mut future = life.work(recorder);
            let _ = Pin::new(&mut future).poll(&mut cx);
        }
        Held::Stream => {
            let mut stream =
                life.work_pinned(Box::pin(recorder) as Pin<Box<dyn Stream<Item = ()>>>);
            let _ = Pin::new(&mut stream).poll_next(&mut cx);
        }
        Held::Body => {
            let mut body = life.in_life(
                Box::pin(ResponseBody::Body(Body::from_message(recorder))),
                None,
                None,
            );
            let _ = body.poll_chunk(&mut cx);
        }
    }
    seen.take()
}

/// How the destructor of [`Destructing`] ends.
#[derive(Clone, Copy)]
enum Ending {
    /// It returns.
    Returns,
    /// It panics with its text.
    PanicsWithItsText,
    /// It panics with a [`Destructing`] whose destructor panics with its
    /// text.
    PanicsWithAPayloadThatPanics,
}

/// The payload of a panic whose destructor records the marker of the caller
/// that it reads and then ends as `ending` says.
struct Destructing {
    seen: Arc<std::sync::Mutex<Vec<Option<u8>>>>,
    ending: Ending,
    text: &'static str,
}

impl Drop for Destructing {
    fn drop(&mut self) {
        self.seen.lock().unwrap().push(caller_marker());
        match self.ending {
            Ending::Returns => {}
            Ending::PanicsWithItsText => std::panic::resume_unwind(Box::new(self.text)),
            Ending::PanicsWithAPayloadThatPanics => {
                std::panic::resume_unwind(Box::new(Destructing {
                    seen: self.seen.clone(),
                    ending: Ending::PanicsWithItsText,
                    text: self.text,
                }))
            }
        }
    }
}

/// What dropping the payload of a caught panic did.
#[derive(Debug, PartialEq)]
struct Dropped {
    /// The marker of the caller that each destructor read, in order.
    markers: Vec<Option<u8>>,
    /// The drop unwound.
    unwound: bool,
    /// The boundaries of the reports of the panics with the text.
    reports: Vec<Boundary>,
}

/// The payload of a panic of application code with a destructor that ends as
/// `ending` says with `text`, caught by [`run_app`] and then dropped under an
/// Owner that provides `CallerMarker(7)`. The payload of a panic that leaves
/// that drop is forgotten.
fn a_dropped_payload(ending: Ending, text: &'static str) -> Dropped {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let payload = Destructing {
        seen: seen.clone(),
        ending,
        text,
    };
    let Err(caught) = run_app(Scope::None, move || -> () {
        std::panic::resume_unwind(Box::new(payload))
    }) else {
        unreachable!("the work panics")
    };
    let owner = Owner::new();
    owner.with(|| provide_context(CallerMarker(7)));
    let unwound = owner
        .with(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(caught))))
        .map_err(std::mem::forget)
        .is_err();
    Dropped {
        markers: seen.lock().unwrap().clone(),
        unwound,
        reports: journal::reports_of(text),
    }
}

/// Sends on its channel when it is dropped.
struct Signal(std::sync::mpsc::Sender<()>);

impl Drop for Signal {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

thread_local! {
    static ENDED: std::cell::RefCell<Option<Signal>> = const { std::cell::RefCell::new(None) };
    static HELD: std::cell::RefCell<Option<Caught>> = const { std::cell::RefCell::new(None) };
}

/// The variable under which the leaf of
/// [`a_payload_dropped_after_the_owner_of_its_thread`] runs the thread in a
/// child process of its own: a thread whose destruction does not end goes on
/// panicking there, and its reports do not reach the output of the leaf.
const TEARDOWN_ENV: &str = "LEPTOS_NTEX_CAUGHT_TEARDOWN";

/// Whether the payload of a caught panic that a thread-local value holds is
/// destroyed, and whether its thread then ends, when the thread-local values
/// of its thread are destroyed in the reverse order of their first use: the
/// Owner of the thread first, the payload after it. The thread runs in a
/// child process, which writes the answer on a line of its standard output
/// and exits after the step deadline at the latest.
fn a_payload_dropped_after_the_owner_of_its_thread() -> (bool, bool) {
    use std::io::BufRead as _;
    if std::env::var_os(TEARDOWN_ENV).is_some() {
        let (destroyed, destroyed_rx) = std::sync::mpsc::channel();
        let (ended, ended_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            ENDED.with(|slot| *slot.borrow_mut() = Some(Signal(ended)));
            HELD.with(|_| ());
            let _ = Owner::current();
            let Err(caught) = run_app(Scope::None, move || -> () {
                std::panic::resume_unwind(Box::new(Signal(destroyed)))
            }) else {
                unreachable!("the work panics")
            };
            HELD.with(|slot| *slot.borrow_mut() = Some(caught));
        });
        let deadline = crate::tests::step_deadline();
        let answer = (
            destroyed_rx.recv_timeout(deadline).is_ok(),
            ended_rx.recv_timeout(deadline).is_ok(),
        );
        println!("TEARDOWN {} {}", answer.0, answer.1);
        std::process::exit(0);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg(std::thread::current().name().unwrap())
        .args(["--exact", "--nocapture"])
        .env(TEARDOWN_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .unwrap();
    output
        .stdout
        .lines()
        .map_while(Result::ok)
        .find_map(|line| {
            let answer = line.strip_prefix("TEARDOWN ")?.split_once(' ')?;
            Some((answer.0 == "true", answer.1 == "true"))
        })
        .unwrap_or((false, false))
}

/// A body that waits for ever.
struct Waiting;

impl MessageBody for Waiting {
    fn size(&self) -> BodySize {
        BodySize::Stream
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        Poll::Pending
    }
}

/// The place that [`spawn`] is given for a task that it puts on the ntex
/// runtime.
#[derive(Clone, Copy)]
enum PlaceOfTheTask {
    /// A branch of a life.
    ABranch,
    /// No place.
    None,
}

/// Where [`Life::here`] says that code runs.
#[derive(Debug, PartialEq)]
enum Here {
    /// The life whose branches the fixture made.
    TheTrunk,
    /// The branch that is the place of the task.
    TheBranchOfTheTask,
    /// The branch whose call of [`Life::enter`] drops the task.
    TheBranchThatDropsTheTask,
    /// Another place, or none.
    Elsewhere,
}

/// A future that waits for ever and, when it is dropped, records where
/// [`Life::here`] says that it is, under `owner`, the root Owner of the trunk.
struct PlaceOfItsDrop {
    owner: Owner,
    lives: [std::rc::Weak<LifeInner>; 3],
    seen: Rc<std::cell::Cell<Option<Here>>>,
}

impl Future for PlaceOfItsDrop {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        Poll::Pending
    }
}

impl Drop for PlaceOfItsDrop {
    fn drop(&mut self) {
        let here = self.owner.with(Life::here);
        let [trunk, task, dropper] = &self.lives;
        self.seen.set(Some(match here {
            Some(place) if place.inner.ptr_eq(trunk) => Here::TheTrunk,
            Some(place) if place.inner.ptr_eq(task) => Here::TheBranchOfTheTask,
            Some(place) if place.inner.ptr_eq(dropper) => Here::TheBranchThatDropsTheTask,
            _ => Here::Elsewhere,
        }));
    }
}

/// Where the destructor of a task runs when the shell that [`spawn`] makes
/// for it on the ntex runtime, with `place`, is dropped before the task ends,
/// as the runtime drops it: the shell is built here and dropped inside a call
/// of [`Life::enter`] of another branch of the same trunk.
fn place_of_a_dropped_task(place: PlaceOfTheTask) -> Option<Here> {
    let trunk = Life::root(OnPanic::Contain, Tasks::Run, None);
    let branch_of_the_task = trunk.branch();
    let branch_that_drops = trunk.branch();
    let seen = Rc::new(std::cell::Cell::new(None));
    let task = PlaceOfItsDrop {
        owner: trunk.owner().clone(),
        lives: [&trunk, &branch_of_the_task, &branch_that_drops].map(|life| Rc::downgrade(&life.0)),
        seen: seen.clone(),
    };
    let shell = TaskShell {
        task: Unowned::new(Bare::Ownerless, Box::pin(task)),
        place: match place {
            PlaceOfTheTask::ABranch => Some(branch_of_the_task.place()),
            PlaceOfTheTask::None => None,
        },
    };
    branch_that_drops
        .enter(|| drop(shell))
        .expect("the branch runs");
    seen.take()
}

lets_expect! {
    expect(woken_by_a_stop(held, polled)) as a_value_that_a_life_holds {
        let held = Held::Future;
        let polled = true;
        to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, true)) }
        when it_is_a_stream {
            let held = Held::Stream;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, true)) }
        }
        when it_is_a_body {
            let held = Held::Body;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, true)) }
        }
        when it_was_not_polled_before_the_stop {
            let polled = false;
            to wakes_no_task_and_returns_the_cause { equal((0, true)) }
        }
    }

    expect(markers_when_destroyed(held, destroyed)) as the_value_of_a_life {
        let held = Held::Future;
        let destroyed = Destroyed::WhileItWaits;
        to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        when it_panics_in_its_poll {
            let destroyed = Destroyed::ByThePanicOfItsPoll;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        }
        when a_task_stopped_the_life_before_its_poll {
            let destroyed = Destroyed::ByAStopBeforeItsPoll;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        }
        when it_is_a_stream {
            let held = Held::Stream;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            when it_panics_in_its_poll {
                let destroyed = Destroyed::ByThePanicOfItsPoll;
                to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            }
            when a_task_stopped_the_life_before_its_poll {
                let destroyed = Destroyed::ByAStopBeforeItsPoll;
                to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            }
        }
        when it_is_a_body {
            let held = Held::Body;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            when it_panics_in_its_poll {
                let destroyed = Destroyed::ByThePanicOfItsPoll;
                to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            }
            when a_task_stopped_the_life_before_its_poll {
                let destroyed = Destroyed::ByAStopBeforeItsPoll;
                to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            }
        }
    }

    expect(a_dropped_payload(ending, text)) as the_payload_of_a_caught_panic_as_it_is_dropped {
        let ending = Ending::Returns;
        let text = "the destructor of a payload returns";
        to is_destroyed_under_the_owner_of_the_caller {
            equal(Dropped { markers: vec![Some(7)], unwound: false, reports: vec![] })
        }
        when its_destructor_panics {
            let ending = Ending::PanicsWithItsText;
            let text = "the destructor of a payload fails";
            to reports_that_panic_at_the_destructor_boundary_and_returns {
                equal(Dropped { markers: vec![Some(7)], unwound: false, reports: vec![Boundary::Destructor] })
            }
        }
        when its_destructor_panics_with_a_payload_whose_destructor_panics {
            let ending = Ending::PanicsWithAPayloadThatPanics;
            let text = "the destructor of the payload of a destructor fails";
            to destroys_both_payloads_under_the_owner_of_the_caller_and_returns {
                equal(Dropped { markers: vec![Some(7), Some(7)], unwound: false, reports: vec![Boundary::Destructor] })
            }
        }
    }

    expect(a_payload_dropped_after_the_owner_of_its_thread()) as the_payload_of_a_caught_panic_as_its_thread_ends {
        to is_destroyed_and_lets_the_thread_end { equal((true, true)) }
    }

    expect(sizes_of_an_attached_body(sizing)) as the_size_of_the_body_of_a_life {
        let sizing = Sizing::Answers;
        to is_asked_once_and_then_reported_from_memory { equal((Ok(vec![BodySize::Sized(4); 3]), 1, false)) }
        when the_body_panics_while_it_is_asked {
            let sizing = Sizing::Panics;
            to stops_the_life_and_is_its_cause { equal((Err(Stopped::Panicked), 1, true)) }
        }
        when its_life_stopped_before_the_body_was_attached {
            let sizing = Sizing::StoppedBefore;
            to is_not_asked_and_is_the_cause_of_the_stop { equal((Err(Stopped::Panicked), 0, true)) }
        }
    }

    expect(polls_of_a_body(stop)) as the_body_of_a_life {
        let stop = Stop::Never;
        to yields_its_chunks_and_ends { equal(vec![Polled::Chunk, Polled::Chunk, Polled::End]) }
        when its_life_stopped_before_the_first_poll {
            let stop = Stop::BeforeTheFirstPoll;
            to yields_one_error_and_ends { equal(vec![Polled::Error, Polled::End, Polled::End]) }
        }
        when it_panics_in_its_second_poll {
            let stop = Stop::InTheSecondPoll;
            to yields_one_error_after_its_first_chunk_and_ends { equal(vec![Polled::Chunk, Polled::Error, Polled::End]) }
        }
    }

    expect(holding(release, end)) as a_stream_held_in_a_life {
        let release = LifeRelease::BeforeTheFirstPoll;
        let end = StreamEnd::Ends;
        let kept_until_the_stream_is_gone = Holding {
            marker_in_polls: vec![Some(42), Some(42)],
            caller_marker_after: vec![Some(7), Some(7), Some(7)],
            cleanups_while_held: vec![],
            cleanups_after: vec!["life"],
        };

        to reads_the_life_restores_the_caller_and_ends_the_life_after_the_stream {
            equal(kept_until_the_stream_is_gone)
        }
        when the_stream_is_dropped_while_it_waits {
            let end = StreamEnd::DroppedWhileWaiting;
            to reads_the_life_restores_the_caller_and_ends_the_life_after_the_stream {
                equal(kept_until_the_stream_is_gone)
            }
        }
        when the_other_handle_of_the_life_drops_between_polls {
            let release = LifeRelease::BetweenPolls;
            to reads_the_life_restores_the_caller_and_ends_the_life_after_the_stream {
                equal(kept_until_the_stream_is_gone)
            }
            when the_stream_is_dropped_while_it_waits {
                let end = StreamEnd::DroppedWhileWaiting;
                to reads_the_life_restores_the_caller_and_ends_the_life_after_the_stream {
                    equal(kept_until_the_stream_is_gone)
                }
            }
        }
    }

    expect(place_of_a_dropped_task(place)) as the_destruction_of_a_task_on_the_runtime {
        let place = PlaceOfTheTask::ABranch;
        to runs_in_the_place_of_the_task { equal(Some(Here::TheBranchOfTheTask)) }
        when the_task_has_no_place {
            let place = PlaceOfTheTask::None;
            to runs_in_the_life_of_the_current_owner { equal(Some(Here::TheTrunk)) }
        }
    }
}
