//! A stream held in a life keeps the life, and the body of a life that stops
//! yields one error, and stopping a life wakes the tasks that wait on what it
//! holds, and what a life holds is destroyed in the scope of the life until
//! the life ends, and the payload of a caught panic is destroyed under the Owner of the code that
//! drops it, where a panic of its destructor is reported and does not leave the
//! drop, and the shell that [`spawn`] makes for a task on the ntex runtime
//! destroys the task, when it is dropped before the task ends, in the place
//! that [`spawn`] was given for the task, as [`Life::here`] says; and the
//! close of the request scope of a life ends it as [`end_lives`] says; and a
//! batch of destructor steps runs each step and lets out at most one panic,
//! as [`finish_all`] says.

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
    let life = Life::root(Tasks::Run, None, None);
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

/// When the life of a response body stops or ends.
#[derive(Clone, Copy)]
enum Stop {
    /// It does not stop.
    Never,
    /// Application code of the life panicked after the body was attached
    /// and before it was polled.
    BeforeTheFirstPoll,
    /// The body panicked in its second poll.
    InTheSecondPoll,
    /// The request scope of the life closed after the body was attached
    /// and before it was polled.
    ByTheCloseOfItsScopeBeforeTheFirstPoll,
    /// The request scope of the life closed after the first chunk of the
    /// body.
    ByTheCloseOfItsScopeAfterTheFirstChunk,
    /// The body is attached to a branch, and the request scope of the trunk
    /// of that branch closed after the body was attached and before it was
    /// polled.
    ByTheCloseOfTheScopeOfItsTrunkBeforeTheFirstPoll,
}

/// What a poll of a body yielded.
#[derive(Debug, PartialEq)]
enum Polled {
    Chunk,
    Error,
    End,
}

/// Three polls of the body of a response attached to a life of a request
/// scope, or to a branch of it, as `stop` says, whose body yields two
/// chunks.
fn polls_of_a_body(stop: Stop) -> Vec<Polled> {
    use ntex::http::body::MessageBody as _;
    let scope = crate::RequestScope::new();
    let life = Life::root(Tasks::Run, None, Some(scope.lives()));
    let application = Life(life.0.clone());
    let chunks = futures::stream::iter(1..=2).map(move |chunk| {
        if chunk == 2 && matches!(stop, Stop::InTheSecondPoll) {
            std::panic::resume_unwind(Box::new("the body fails"));
        }
        Ok::<_, std::io::Error>(Bytes::from_static(b"chunk"))
    });
    let attached = match stop {
        Stop::ByTheCloseOfTheScopeOfItsTrunkBeforeTheFirstPoll => life.branch(),
        _ => life,
    };
    let mut response = attached
        .attach(HttpResponse::Ok().streaming(chunks))
        .expect("the life runs");
    let mut scope = Some(scope);
    match stop {
        Stop::BeforeTheFirstPoll => {
            let _ =
                application.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
        }
        Stop::ByTheCloseOfItsScopeBeforeTheFirstPoll
        | Stop::ByTheCloseOfTheScopeOfItsTrunkBeforeTheFirstPoll => drop(scope.take()),
        Stop::Never | Stop::InTheSecondPoll | Stop::ByTheCloseOfItsScopeAfterTheFirstChunk => {}
    }
    drop(application);
    let mut body = response.take_body();
    let mut cx = Context::from_waker(std::task::Waker::noop());
    (0..3)
        .map(|poll| {
            if poll == 1 && matches!(stop, Stop::ByTheCloseOfItsScopeAfterTheFirstChunk) {
                drop(scope.take());
            }
            match body.poll_next_chunk(&mut cx) {
                Poll::Ready(Some(Ok(_))) => Polled::Chunk,
                Poll::Ready(Some(Err(_))) => Polled::Error,
                Poll::Ready(None) => Polled::End,
                Poll::Pending => unreachable!("the chunks of the fixture are ready"),
            }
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
    /// The request scope of the life closed before the body was attached.
    ScopeClosedBefore,
    /// The life is a branch, and the request scope of its trunk closed
    /// before the body was attached.
    ScopeOfTheTrunkClosedBefore,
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
/// `size` of the [`Counted`] body, and whether the life that `attach` was
/// given, a life of a request scope or a branch of it as `sizing` says, was
/// stopped afterwards.
fn sizes_of_an_attached_body(sizing: Sizing) -> (Result<Vec<BodySize>, Stopped>, usize, bool) {
    use ntex::http::body::MessageBody as _;
    let scope = crate::RequestScope::new();
    let trunk = Life::root(Tasks::Run, None, Some(scope.lives()));
    let life = match sizing {
        Sizing::ScopeOfTheTrunkClosedBefore => trunk.branch(),
        _ => Life(trunk.0.clone()),
    };
    let observer = Life(life.0.clone());
    match sizing {
        Sizing::StoppedBefore => {
            let _ = life.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
        }
        Sizing::ScopeClosedBefore | Sizing::ScopeOfTheTrunkClosedBefore => drop(scope),
        Sizing::Answers | Sizing::Panics => {}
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
    /// A future of [`Life::work`].
    Future,
    /// A stream of [`Life::work_pinned`].
    Stream,
    /// A body, held as [`Life::attach`] holds it.
    Body,
    /// A future of [`Life::hold`], under an Owner nested in the root Owner of
    /// the life.
    Hold,
}

/// Counts the wakes of a task.
struct Wakes(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// What stops a life, and which life holds the value.
#[derive(Clone, Copy)]
enum StoppedBy {
    /// A panic of a task of the life that holds the value.
    APanicOfATask,
    /// The close of the request scope of the life that holds the value.
    TheCloseOfItsScope,
    /// The close of the request scope of the trunk of the branch that holds
    /// the value.
    TheCloseOfTheScopeOfItsTrunk,
    /// A panic of a task of the trunk of the branch that holds the value.
    APanicOfATaskOfItsTrunk,
}

/// What happened to the trunk of the life that holds a value before that
/// value is stopped or destroyed; [`woken_by_a_stop`] and
/// [`markers_of_a_value`] say when.
#[derive(Clone, Copy)]
enum TrunkBefore {
    /// Nothing: it runs.
    Runs,
    /// A panic of a task of the trunk stopped it.
    StoppedByAPanic,
}

/// The wakes of the task that polled a value of `held` that waits, when
/// `polled`, after `stop` stops the life that holds it, or ends the trunk of
/// that life, and the cause that the next poll of the value returns. When
/// `before` stops the trunk first, it does so after the first poll of the
/// value when the value is polled, the value is then polled again, and the
/// wakes are counted from then on.
fn woken_by_a_stop(
    held: Held,
    polled: bool,
    stop: StoppedBy,
    before: TrunkBefore,
) -> (usize, Option<Stopped>) {
    let scope = crate::RequestScope::new();
    let trunk = Life::root(Tasks::Run, None, Some(scope.lives()));
    let life = match stop {
        StoppedBy::TheCloseOfTheScopeOfItsTrunk | StoppedBy::APanicOfATaskOfItsTrunk => {
            trunk.branch()
        }
        StoppedBy::APanicOfATask | StoppedBy::TheCloseOfItsScope => Life(trunk.0.clone()),
    };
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
    let mut held_future = life.hold(std::future::pending::<()>());
    let mut poll = |cx: &mut Context<'_>| match held {
        Held::Future => Pin::new(&mut future).poll(cx).map(|polled| polled.err()),
        Held::Hold => Pin::new(&mut held_future)
            .poll(cx)
            .map(|polled| polled.err()),
        Held::Stream => Pin::new(&mut stream).poll_next(cx).map(|item| match item {
            Some(Err(cause)) => Some(cause),
            _ => None,
        }),
        Held::Body => body.poll_chunk(cx).map(|chunk| match chunk {
            Some(Err(cause)) => cause.downcast_ref::<Stopped>().copied(),
            _ => None,
        }),
    };
    if polled {
        assert!(
            poll(&mut cx).is_pending(),
            "the value waits until the life stops"
        );
    }
    if let TrunkBefore::StoppedByAPanic = before {
        trunk.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the trunk fails")),
        );
        if polled {
            assert!(
                poll(&mut cx).is_pending(),
                "a branch runs on after a panic of its trunk"
            );
        }
        wakes.0.store(0, std::sync::atomic::Ordering::SeqCst);
    }
    match stop {
        StoppedBy::APanicOfATask => life.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the life fails")),
        ),
        StoppedBy::APanicOfATaskOfItsTrunk => trunk.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the trunk fails")),
        ),
        StoppedBy::TheCloseOfItsScope | StoppedBy::TheCloseOfTheScopeOfItsTrunk => drop(scope),
    }
    let woken = wakes.0.load(std::sync::atomic::Ordering::SeqCst);
    let cause = match poll(&mut cx) {
        Poll::Ready(cause) => cause,
        Poll::Pending => None,
    };
    (woken, cause)
}

/// The life in which work is entered after the request scope of a life
/// closed.
#[derive(Clone, Copy)]
enum Entered {
    /// The life.
    TheLife,
    /// A branch of the life.
    ABranch,
}

/// What [`Life::enter`] of `entered` returns after the request scope of the
/// life closed, and whether it ran its work.
fn entered_after_the_scope_closed(entered: Entered) -> (Result<(), Stopped>, bool) {
    let scope = crate::RequestScope::new();
    let life = Life::root(Tasks::Run, None, Some(scope.lives()));
    let branch = life.branch();
    drop(scope);
    let mut ran = false;
    let result = match entered {
        Entered::TheLife => life.enter(|| ran = true),
        Entered::ABranch => branch.enter(|| ran = true),
    };
    (result, ran)
}

/// How the value that a life holds comes to be destroyed.
#[derive(Clone, Copy)]
enum Destroyed {
    /// It is dropped while it waits.
    WhileItWaits,
    /// It panics in its poll, in a life.
    ByThePanicOfItsPoll,
    /// A task of the life panicked before the value was polled.
    ByAStopBeforeItsPoll,
    /// The request scope of the life closed before the value was polled.
    ByTheCloseOfItsScopeBeforeItsPoll,
    /// The request scope of the life closed after the value was polled, and
    /// the value is dropped while it waits.
    WhileItWaitsAfterItsScopeClosed,
}

/// A future, a stream and a body that records the marker that it reads in
/// each poll in `polled`, and then waits in that poll, or panics in it when
/// `panics`, and records the marker that it reads when it is dropped in
/// `seen`.
struct Recorder {
    seen: Rc<RefCell<Vec<Option<u8>>>>,
    polled: Rc<RefCell<Vec<Option<u8>>>>,
    panics: bool,
}

impl Recorder {
    fn wait<T>(&self) -> Poll<T> {
        self.polled
            .borrow_mut()
            .push(use_context::<Marker>().map(|marker| marker.0));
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

/// The life that holds the value of [`markers_when_destroyed`].
#[derive(Clone, Copy)]
enum HeldIn {
    /// The life whose request scope closes.
    TheLife,
    /// A branch of that life.
    ABranch,
}

/// The markers that a value of `held`, in a life whose root Owner provides
/// `Marker(42)` or in a branch of it, as `held_in` says, read when it was
/// destroyed as `destroyed` says, after `before` happened to the trunk of
/// that branch, or to the life itself: it is polled once, and then dropped.
/// A value of [`Held::Hold`] is held under an Owner nested in that root
/// Owner, which provides `Marker(43)`: the root Owner is gone once the life
/// ended, and a marker of the root Owner alone would not tell the nested
/// Owner from no Owner then.
///
/// When the life holds the value, a stop of its trunk before the poll is a
/// stop of the life before the poll, [`Destroyed::ByAStopBeforeItsPoll`],
/// so the table takes [`TrunkBefore::StoppedByAPanic`] for the life only
/// with [`Destroyed::ByTheCloseOfItsScopeBeforeItsPoll`].
fn markers_when_destroyed(
    held: Held,
    destroyed: Destroyed,
    held_in: HeldIn,
    before: TrunkBefore,
) -> Vec<Option<u8>> {
    markers_of_a_value(held, destroyed, held_in, before).1
}

/// The markers that the value of [`markers_when_destroyed`] read in its
/// poll, when the request scope of its life stays open, nothing stops the
/// life that holds it, and `before` happened to the trunk of a branch that
/// holds it.
fn markers_when_polled(held: Held, held_in: HeldIn, before: TrunkBefore) -> Vec<Option<u8>> {
    markers_of_a_value(held, Destroyed::WhileItWaits, held_in, before).0
}

/// The markers that the value of [`markers_when_destroyed`] read in its
/// polls, and those that it read when it was destroyed. `before` happens
/// before `destroyed` does anything and before the first poll of the value.
fn markers_of_a_value(
    held: Held,
    destroyed: Destroyed,
    held_in: HeldIn,
    before: TrunkBefore,
) -> (Vec<Option<u8>>, Vec<Option<u8>>) {
    let scope = crate::RequestScope::new();
    let trunk = Life::root(Tasks::Run, None, Some(scope.lives()));
    let nested = trunk
        .enter(|| {
            provide_context(Marker(42));
            let nested = Owner::new();
            nested.with(|| provide_context(Marker(43)));
            nested
        })
        .expect("the life runs");
    let life = match held_in {
        HeldIn::TheLife => Life(trunk.0.clone()),
        HeldIn::ABranch => trunk.branch(),
    };
    let seen = Rc::new(RefCell::new(Vec::new()));
    let polled = Rc::new(RefCell::new(Vec::new()));
    let recorder = Recorder {
        seen: seen.clone(),
        polled: polled.clone(),
        panics: matches!(destroyed, Destroyed::ByThePanicOfItsPoll),
    };
    let mut scope = Some(scope);
    if let TrunkBefore::StoppedByAPanic = before {
        trunk.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the trunk fails")),
        );
    }
    match destroyed {
        Destroyed::ByAStopBeforeItsPoll => life.0.stop(
            Boundary::Task,
            Caught::new(Box::new("a task of the life fails")),
        ),
        Destroyed::ByTheCloseOfItsScopeBeforeItsPoll => drop(scope.take()),
        Destroyed::WhileItWaits
        | Destroyed::ByThePanicOfItsPoll
        | Destroyed::WhileItWaitsAfterItsScopeClosed => {}
    }
    let mut close_after_the_poll = || {
        if let Destroyed::WhileItWaitsAfterItsScopeClosed = destroyed {
            drop(scope.take());
        }
    };
    let mut cx = Context::from_waker(std::task::Waker::noop());
    match held {
        Held::Future => {
            let mut future = life.work(recorder);
            let _ = Pin::new(&mut future).poll(&mut cx);
            close_after_the_poll();
        }
        Held::Stream => {
            let mut stream =
                life.work_pinned(Box::pin(recorder) as Pin<Box<dyn Stream<Item = ()>>>);
            let _ = Pin::new(&mut stream).poll_next(&mut cx);
            close_after_the_poll();
        }
        Held::Body => {
            let mut body = life.in_life(
                Box::pin(ResponseBody::Body(Body::from_message(recorder))),
                None,
                None,
            );
            let _ = body.poll_chunk(&mut cx);
            close_after_the_poll();
        }
        Held::Hold => {
            let mut future = nested.with(|| life.hold(recorder));
            let _ = Pin::new(&mut future).poll(&mut cx);
            close_after_the_poll();
        }
    }
    (polled.take(), seen.take())
}

/// What happened to a life before [`end_lives`] is called for its request
/// scope.
#[derive(Clone, Copy)]
enum LifeBefore {
    /// Nothing: it runs.
    Runs,
    /// A panic in application code of the life stopped it.
    StoppedByAPanic,
}

/// How many times the `on_cleanup` hook of a life of a request scope ran
/// when [`end_lives`] was called for that scope with `teardown`, after the
/// life went as `before` says, and how many times in all once the last
/// handle of the life, which the caller holds, was dropped after that call.
fn cleanups_of_a_life(teardown: Teardown, before: LifeBefore) -> (usize, usize) {
    let scope = crate::RequestScope::new();
    let life = Life::root(Tasks::Run, None, Some(scope.lives()));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook = runs.clone();
    life.enter(move || {
        on_cleanup(move || {
            hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    })
    .expect("the life runs");
    if let LifeBefore::StoppedByAPanic = before {
        let _ = life.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
    }
    end_lives(scope.lives(), teardown);
    let at_the_call = runs.load(std::sync::atomic::Ordering::SeqCst);
    drop(life);
    let after_the_drop = runs.load(std::sync::atomic::Ordering::SeqCst);
    drop(scope);
    (at_the_call, after_the_drop)
}

/// Who gave the root Owner of a life the shared context that holds its
/// deferred work.
#[derive(Clone, Copy)]
enum SharedBy {
    /// `Life::rendering`, whose render creates its root Owner with a shared
    /// context.
    Render,
    /// `Life::root`, given a shared context.
    Root,
    /// The parent of the Owner that `Life::over` is given: that Owner
    /// inherits the shared context of its parent.
    ParentOfItsOwner,
}

/// How a life ends.
#[derive(Clone, Copy)]
enum EndedBy {
    /// Its last handle drops while its request scope is open.
    ItsLastHandle,
    /// Its request scope closes with [`Teardown::Destroy`] while a handle of
    /// it is held.
    TheCloseOfItsScope,
    /// Its request scope closes with [`Teardown::Forget`], and then its last
    /// handle drops.
    TheCloseOfItsScopeThatForgets,
}

/// The marker and the number of `on_cleanup` hooks of the root Owner that
/// had run, as the destructor of deferred work saw them; `None` when it did
/// not run.
type InDestructor = Option<(Option<u8>, usize)>;

/// What became of the deferred work of a life by the end of the life.
#[derive(Debug, PartialEq)]
struct DeferredAtTheEnd {
    /// What the destructor of the work saw.
    in_destructor: InDestructor,
    /// How many `on_cleanup` hooks of the root Owner ran.
    hooks: usize,
    /// The shared context still held the work.
    left: bool,
}

/// A value of deferred work that records what [`DeferredAtTheEnd`] says
/// when it is dropped.
struct DeferredProbe {
    seen: Arc<std::sync::Mutex<InDestructor>>,
    hooks: Arc<std::sync::atomic::AtomicUsize>,
}

impl Drop for DeferredProbe {
    fn drop(&mut self) {
        *self.seen.lock().unwrap() = Some((
            use_context::<Marker>().map(|marker| marker.0),
            self.hooks.load(std::sync::atomic::Ordering::SeqCst),
        ));
    }
}

/// The stream of a render that never comes.
fn never_rendered(
    _: (),
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(std::future::pending())
}

/// A life in `scope` with its shared context from `shared_by`, whose root
/// Owner ran `registers`, with that shared context and, for
/// [`SharedBy::ParentOfItsOwner`], the parent of its Owner. The render of
/// [`SharedBy::Render`] runs `registers` in its first poll and is dropped
/// after it.
fn a_life_that_registered(
    shared_by: SharedBy,
    scope: Option<ScopeOfLives>,
    registers: impl FnOnce() + Send + 'static,
) -> (Life, Arc<dyn SharedContext + Send + Sync>, Option<Owner>) {
    match shared_by {
        SharedBy::Render => {
            let (life, render, shared) =
                Life::rendering(|| (), registers, never_rendered, false, scope);
            let mut render = life.work(render);
            let mut cx = Context::from_waker(std::task::Waker::noop());
            assert!(
                Pin::new(&mut render).poll(&mut cx).is_pending(),
                "the render waits"
            );
            drop(render);
            (life, shared, None)
        }
        SharedBy::Root => {
            let life = Life::root(Tasks::Run, Some(Shared::new()), scope);
            life.enter(registers).expect("the life runs");
            let shared = life
                .enter(Owner::current_shared_context)
                .expect("the life runs")
                .expect("the root Owner has a shared context");
            (life, shared, None)
        }
        SharedBy::ParentOfItsOwner => {
            let shared: Arc<dyn SharedContext + Send + Sync> =
                Arc::new(hydration_context::SsrSharedContext::new());
            let owner = Owner::new_root(Some(shared.clone()));
            let life = Life::over(owner.with(Owner::new), scope);
            life.enter(registers).expect("the life runs");
            (life, shared, Some(owner))
        }
    }
}

/// What became of the deferred work that the root Owner of a life, with its
/// shared context from `shared_by`, registered with a [`DeferredProbe`],
/// before its first poll, beside `Marker(42)` and one `on_cleanup` hook,
/// once the life ended as `ended_by` says.
fn deferred_work_at_the_end(shared_by: SharedBy, ended_by: EndedBy) -> DeferredAtTheEnd {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let scope = crate::RequestScope::new();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let hooks = Arc::new(AtomicUsize::new(0));
    let registers = {
        let probe = DeferredProbe {
            seen: seen.clone(),
            hooks: hooks.clone(),
        };
        move || {
            provide_context(Marker(42));
            let hook = probe.hooks.clone();
            on_cleanup(move || {
                hook.fetch_add(1, SeqCst);
            });
            Owner::current_shared_context()
                .expect("the root Owner has a shared context")
                .defer_stream(Box::pin(async move {
                    let _probe = probe;
                    std::future::pending::<()>().await;
                }));
        }
    };
    let _restore = RestoreOwner::capture();
    let (life, shared, parent) = a_life_that_registered(shared_by, Some(scope.lives()), registers);
    let held = match ended_by {
        EndedBy::ItsLastHandle => {
            drop(life);
            None
        }
        EndedBy::TheCloseOfItsScope => {
            end_lives(scope.lives(), Teardown::Destroy);
            Some(life)
        }
        EndedBy::TheCloseOfItsScopeThatForgets => {
            end_lives(scope.lives(), Teardown::Forget);
            drop(life);
            None
        }
    };
    let in_destructor = *seen.lock().unwrap();
    let ended = DeferredAtTheEnd {
        in_destructor,
        hooks: hooks.load(SeqCst),
        left: shared.await_deferred().is_some(),
    };
    drop(held);
    drop(scope);
    if let Some(parent) = parent {
        parent.unset_with_forced_cleanup();
    }
    ended
}

/// How the destructor of a unit of deferred work ends.
#[derive(Clone, Copy)]
enum Ends {
    /// It returns.
    Returns,
    /// It panics with the [`failure`] of its unit.
    Panics,
    /// It panics with a [`Registers`], which is not text, whose destructor
    /// registers a unit, named by the upper case of the name of its unit,
    /// whose destructor returns.
    PanicsWithAPayloadThatRegisters,
}

/// The payload of a panic whose destructor registers its unit.
struct Registers(Option<UnitProbe>);

impl Drop for Registers {
    fn drop(&mut self) {
        if let Some(unit) = self.0.take() {
            unit.defer();
        }
    }
}

/// What the `on_cleanup` hook of the root Owner does after it counts its
/// run.
#[derive(Clone, Copy)]
enum CleanupHook {
    /// Nothing.
    RegistersNothing,
    /// It registers the unit `h`, whose destructor ends as this says.
    RegistersAUnit(Ends),
}

/// Where the units of deferred work are when they are destroyed.
#[derive(Clone, Copy)]
enum Kept {
    /// In the shared context: the end of the life destroys them.
    InTheSharedContext,
    /// In the batch that work of the life took from the shared context and
    /// awaits: dropping that work destroys them.
    InABatchThatWorkOfTheLifeAwaits,
}

/// How the value whose drop destroys the units, the life or the work that
/// awaits them, is dropped.
#[derive(Clone, Copy)]
enum DropOf {
    Plainly,
    /// While a panic of the caller unwinds.
    WhileAPanicUnwinds,
}

/// Drops `value` as `dropped` says.
fn dropped_as<T>(value: T, dropped: DropOf) {
    match dropped {
        DropOf::Plainly => drop(value),
        DropOf::WhileAPanicUnwinds => {
            let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _value = value;
                std::panic::resume_unwind(Box::new("the caller fails"));
            }));
            assert!(unwound.is_err(), "the panic of the caller goes on");
        }
    }
}

/// A unit of deferred work, by its destructor: it records what it saw, then
/// registers a unit whose destructor ends as `registers` says, when that is
/// `Some`, and then ends as `ends` says.
#[derive(Clone, Copy)]
struct Unit {
    registers: Option<Ends>,
    ends: Ends,
}

const RETURNS: Unit = Unit {
    registers: None,
    ends: Ends::Returns,
};
const PANICS: Unit = Unit {
    registers: None,
    ends: Ends::Panics,
};
const PAYLOAD_REGISTERS: Unit = Unit {
    registers: None,
    ends: Ends::PanicsWithAPayloadThatRegisters,
};

/// The text of the panic of the destructor of the unit `name`.
fn failure(name: char) -> String {
    format!("the destructor of the deferred work {name} fails")
}

/// What the destructor of a unit of deferred work saw: the marker of the
/// page and the number of `on_cleanup` hooks of its root Owner that had run.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Seen {
    unit: char,
    marker: Option<u8>,
    hooks: usize,
}

/// What the destructor of the unit `unit` sees under the Owner of the page,
/// before its hooks.
fn under_the_page(unit: char) -> Seen {
    Seen {
        unit,
        marker: Some(42),
        hooks: 0,
    }
}

/// What the destructor of the unit `h` that the `on_cleanup` hook registers
/// sees in that hook, which runs without a current Owner.
fn in_the_cleanup_hook() -> Seen {
    Seen {
        unit: 'h',
        marker: None,
        hooks: 1,
    }
}

/// What became of the deferred work of a life, and of the panics of its
/// destructors, once the life ended.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct AtTheEnd {
    /// What each destructor saw, in the order in which they ran.
    destroyed: Vec<Seen>,
    /// How many `on_cleanup` hooks of the root Owner ran.
    hooks: usize,
    /// The shared context still held deferred work.
    left: bool,
    /// `<unit> at <boundary>` for each report of the panic of a destructor,
    /// by unit.
    reports: Vec<String>,
}

/// The process that ended a life, as its parent saw it.
#[derive(Debug, PartialEq)]
struct Drained {
    /// The exit code of the process; `None` when a signal ended it.
    exit_code: Option<i32>,
    /// What the process wrote; `None` when it wrote nothing.
    at_the_end: Option<AtTheEnd>,
}

/// A unit of deferred work that records what [`Seen`] says when it is
/// dropped, and then ends as its [`Unit`] says.
struct UnitProbe {
    name: char,
    unit: Unit,
    seen: Arc<std::sync::Mutex<Vec<Seen>>>,
    hooks: Arc<std::sync::atomic::AtomicUsize>,
    shared: Arc<dyn SharedContext + Send + Sync>,
}

impl UnitProbe {
    /// Registers this unit with its shared context as work that waits for
    /// ever.
    fn defer(self) {
        let shared = self.shared.clone();
        shared.defer_stream(Box::pin(async move {
            let _probe = self;
            std::future::pending::<()>().await;
        }));
    }
}

impl Drop for UnitProbe {
    fn drop(&mut self) {
        self.seen.lock().unwrap().push(Seen {
            unit: self.name,
            marker: use_context::<Marker>().map(|marker| marker.0),
            hooks: self.hooks.load(std::sync::atomic::Ordering::SeqCst),
        });
        if let Some(ends) = self.unit.registers {
            UnitProbe {
                name: self.name.to_ascii_uppercase(),
                unit: Unit {
                    registers: None,
                    ends,
                },
                seen: self.seen.clone(),
                hooks: self.hooks.clone(),
                shared: self.shared.clone(),
            }
            .defer();
        }
        match self.unit.ends {
            Ends::Returns => {}
            Ends::Panics => std::panic::resume_unwind(Box::new(failure(self.name))),
            Ends::PanicsWithAPayloadThatRegisters => {
                std::panic::resume_unwind(Box::new(Registers(Some(UnitProbe {
                    name: self.name.to_ascii_uppercase(),
                    unit: RETURNS,
                    seen: self.seen.clone(),
                    hooks: self.hooks.clone(),
                    shared: self.shared.clone(),
                }))))
            }
        }
    }
}

/// The variable under which a leaf of
/// [`the_deferred_work_of_a_life_as_its_destructors_end`] ends its life in
/// a child process of its own, since a panic that leaves a destructor while
/// the thread unwinds aborts the process.
const DRAIN_ENV: &str = "LEPTOS_NTEX_DEFERRED_DRAIN";

/// The prefix of the line on which that child process writes its
/// [`AtTheEnd`].
const DRAINED: &str = "DRAINED ";

/// The circumstances of [`deferred_work_destroyed`].
#[derive(Clone, Copy)]
struct Drain {
    shared_by: SharedBy,
    units: &'static [Unit],
    hook: CleanupHook,
    kept: Kept,
    dropped: DropOf,
}

/// What became of `units`, registered in this order, `a` first, by the root
/// Owner of a life with its shared context from `shared_by`, beside
/// `Marker(42)` and one `on_cleanup` hook that does what `hook` says, once
/// they were destroyed where `kept` says, by a drop as `dropped` says, and
/// the last handle of the life dropped. A child process does this and
/// writes what it saw as JSON; it exits with 2 when that takes longer than
/// the step deadline.
fn deferred_work_destroyed(drain: Drain) -> Drained {
    use std::io::BufRead as _;
    if std::env::var_os(DRAIN_ENV).is_some() {
        // A technical deadline for a child that hangs, not a synchronization
        // point.
        let (finished, finishing) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                finishing.recv_timeout(crate::tests::step_deadline())
            {
                std::process::exit(2);
            }
        });
        let at_the_end = destroyed_in_this_process(drain);
        println!();
        println!("{DRAINED}{}", serde_json::to_string(&at_the_end).unwrap());
        let _ = finished.send(());
        std::process::exit(0);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg(std::thread::current().name().unwrap())
        .args(["--exact", "--nocapture", "--test-threads=1"])
        .env(DRAIN_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .unwrap();
    Drained {
        exit_code: output.status.code(),
        at_the_end: output
            .stdout
            .lines()
            .map_while(Result::ok)
            .find_map(|line| serde_json::from_str(line.strip_prefix(DRAINED)?).ok()),
    }
}

/// [`deferred_work_destroyed`] in this process.
fn destroyed_in_this_process(drain: Drain) -> AtTheEnd {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let Drain {
        shared_by,
        units,
        hook,
        kept,
        dropped,
    } = drain;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hooks = Arc::new(AtomicUsize::new(0));
    let registers = {
        let seen = seen.clone();
        let hooks = hooks.clone();
        move || {
            provide_context(Marker(42));
            let shared =
                Owner::current_shared_context().expect("the root Owner has a shared context");
            {
                let seen = seen.clone();
                let hooks = hooks.clone();
                let shared = shared.clone();
                on_cleanup(move || {
                    hooks.fetch_add(1, SeqCst);
                    if let CleanupHook::RegistersAUnit(ends) = hook {
                        UnitProbe {
                            name: 'h',
                            unit: Unit {
                                registers: None,
                                ends,
                            },
                            seen,
                            hooks,
                            shared,
                        }
                        .defer();
                    }
                });
            }
            for (name, unit) in ('a'..).zip(units) {
                UnitProbe {
                    name,
                    unit: *unit,
                    seen: seen.clone(),
                    hooks: hooks.clone(),
                    shared: shared.clone(),
                }
                .defer();
            }
        }
    };
    let _restore = RestoreOwner::capture();
    let (life, shared, _) = a_life_that_registered(shared_by, None, registers);
    match kept {
        Kept::InTheSharedContext => dropped_as(life, dropped),
        Kept::InABatchThatWorkOfTheLifeAwaits => {
            let awaited = shared.clone();
            let mut work = life.work(async move {
                while let Some(batch) = awaited.await_deferred() {
                    batch.await;
                }
            });
            let mut cx = Context::from_waker(std::task::Waker::noop());
            assert!(
                Pin::new(&mut work).poll(&mut cx).is_pending(),
                "the work awaits the batch"
            );
            dropped_as(work, dropped);
            drop(life);
        }
    }
    let destroyed = seen.lock().unwrap().clone();
    // The work that is left is not destroyed outside the life.
    let left = shared.await_deferred().map(std::mem::forget).is_some();
    let reports = ('a'..='c')
        .chain('A'..='C')
        .chain(['h'])
        .flat_map(|name| {
            journal::reports_of(&failure(name))
                .into_iter()
                .map(move |boundary| format!("{name} at {boundary:?}"))
        })
        .collect();
    AtTheEnd {
        destroyed,
        hooks: hooks.load(SeqCst),
        left,
        reports,
    }
}

/// What happened to a life before a function is given to its
/// [`Life::report_stops`].
#[derive(Clone, Copy)]
enum StopBefore {
    /// Nothing: it runs.
    Nothing,
    /// A panic in application code of the life stopped it.
    APanic,
    /// Its constructor was given a request scope whose close had recorded
    /// [`Teardown::Destroy`].
    TheCloseOfItsScope,
}

/// The causes with which [`Life::report_stops`] calls the function that it
/// is given for a life that went as `before` says, by the time it returns.
fn reported_at_the_registration(before: StopBefore) -> Vec<Stopped> {
    let scope = crate::RequestScope::new();
    let lives = scope.lives();
    let life = match before {
        StopBefore::Nothing | StopBefore::APanic => Life::root(Tasks::Run, None, Some(lives)),
        StopBefore::TheCloseOfItsScope => {
            drop(scope);
            Life::root(Tasks::Run, None, Some(lives))
        }
    };
    if let StopBefore::APanic = before {
        let _ = life.enter(|| std::panic::resume_unwind(Box::new("the application fails")));
    }
    let reported = Rc::new(RefCell::new(Vec::new()));
    let report = reported.clone();
    life.report_stops(move |cause| report.borrow_mut().push(cause));
    reported.take()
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
    /// It panics with a [`Destructing`] that ends this way with one less, or
    /// with its text at 0.
    PanicsWithAChainOf(usize),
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
            Ending::PanicsWithAChainOf(0) => std::panic::resume_unwind(Box::new(self.text)),
            Ending::PanicsWithAChainOf(more) => std::panic::resume_unwind(Box::new(Destructing {
                seen: self.seen.clone(),
                ending: Ending::PanicsWithAChainOf(more - 1),
                text: self.text,
            })),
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
    let trunk = Life::root(Tasks::Run, None, None);
    let branch_of_the_task = trunk.branch();
    let branch_that_drops = trunk.branch();
    let seen = Rc::new(std::cell::Cell::new(None));
    let task = PlaceOfItsDrop {
        owner: trunk.owner().expect("the trunk runs"),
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

/// The steps of the batch of [`a_batch_of_destructor_steps`], in order, each
/// with the text of its panic.
const STEPS: [(&str, &str); 3] = [
    ("first", "the first step of a batch fails"),
    ("second", "the second step of a batch fails"),
    ("third", "the third step of a batch fails"),
];

/// The text of the panic that unwinds when the batch begins.
const UNWIND: &str = "the panic that unwinds before the batch";

/// What a batch of destructor steps did.
#[derive(Debug, PartialEq)]
struct Batch {
    /// The names of the steps that ran, in order.
    ran: Vec<&'static str>,
    /// The text of the panic that left the batch, or that the thread
    /// unwound with after it; `None` when the batch returned.
    left: Option<String>,
}

/// Runs the three [`STEPS`] with [`finish_all`]; each step named in
/// `panicking` panics after it records its name. With `unwinding`, the batch
/// runs in a destructor while the thread unwinds with [`UNWIND`].
fn a_batch_of_destructor_steps(panicking: &[&str], unwinding: bool) -> Batch {
    /// Runs its batch with [`finish_all`] when it is dropped.
    struct RunsWhenDropped(Vec<Box<dyn FnOnce()>>);
    impl Drop for RunsWhenDropped {
        fn drop(&mut self) {
            finish_all(std::mem::take(&mut self.0));
        }
    }
    let ran = Rc::new(RefCell::new(Vec::new()));
    let steps: Vec<Box<dyn FnOnce()>> = STEPS
        .into_iter()
        .map(|(name, text)| {
            let ran = ran.clone();
            let panics = panicking.contains(&name);
            Box::new(move || {
                ran.borrow_mut().push(name);
                if panics {
                    std::panic::resume_unwind(Box::new(text));
                }
            }) as Box<dyn FnOnce()>
        })
        .collect();
    let left = if unwinding {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _batch = RunsWhenDropped(steps);
            std::panic::resume_unwind(Box::new(UNWIND))
        }))
    } else {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finish_all(steps)))
    };
    Batch {
        ran: ran.take(),
        left: left.err().map(|payload| {
            payload
                .downcast_ref::<&str>()
                .map_or_else(String::new, |text| (*text).to_owned())
        }),
    }
}

lets_expect! {
    expect(a_batch_of_destructor_steps(panicking, unwinding)) as a_batch_of_destructor_steps {
        let panicking: &[&str] = &[];
        let unwinding = false;
        to runs_every_step_in_order_and_returns {
            equal(Batch { ran: vec!["first", "second", "third"], left: None })
        }
        when one_step_panics {
            let panicking: &[&str] = &["second"];
            to runs_the_steps_after_it_and_then_resumes_its_panic {
                equal(Batch { ran: vec!["first", "second", "third"], left: Some("the second step of a batch fails".to_owned()) })
            }
        }
        when several_steps_panic {
            let panicking: &[&str] = &["first", "second"];
            to resumes_the_panic_of_the_first_after_the_last_step {
                equal(Batch { ran: vec!["first", "second", "third"], left: Some("the first step of a batch fails".to_owned()) })
            }
            when the_thread_is_already_unwinding {
                let unwinding = true;
                to runs_every_step_and_lets_the_unwind_go_on {
                    equal(Batch { ran: vec!["first", "second", "third"], left: Some("the panic that unwinds before the batch".to_owned()) })
                }
            }
        }
        // A panic resumed from a step while the thread unwinds aborts the process: tests/owner_cleanup_unwind.rs.
    }

    expect(woken_by_a_stop(held, polled, stop, before)) as a_value_that_a_life_holds {
        let held = Held::Future;
        let polled = true;
        let stop = StoppedBy::APanicOfATask;
        let before = TrunkBefore::Runs;
        to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::Panicked))) }
        when it_is_a_stream {
            let held = Held::Stream;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::Panicked))) }
        }
        when it_is_a_body {
            let held = Held::Body;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::Panicked))) }
        }
        when it_was_not_polled_before_the_stop {
            let polled = false;
            to wakes_no_task_and_returns_the_cause { equal((0, Some(Stopped::Panicked))) }
        }

        when the_request_scope_of_the_life_closes {
            let stop = StoppedBy::TheCloseOfItsScope;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            when it_is_a_stream {
                let held = Held::Stream;
                to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            }
            when it_is_a_body {
                let held = Held::Body;
                to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            }
            when it_was_not_polled_before_the_stop {
                let polled = false;
                to wakes_no_task_and_returns_the_cause { equal((0, Some(Stopped::ScopeClosed))) }
            }
        }

        when a_branch_holds_it_and_the_request_scope_of_its_trunk_closes {
            let stop = StoppedBy::TheCloseOfTheScopeOfItsTrunk;
            to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            when it_is_a_stream {
                let held = Held::Stream;
                to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            }
            when it_is_a_body {
                let held = Held::Body;
                to is_woken_once_by_the_stop_and_returns_the_cause { equal((1, Some(Stopped::ScopeClosed))) }
            }
            when it_was_not_polled_before_the_stop {
                let polled = false;
                to wakes_no_task_and_returns_the_cause { equal((0, Some(Stopped::ScopeClosed))) }
            }
            when a_panic_of_a_task_of_the_trunk_stopped_the_trunk_before_the_close {
                let before = TrunkBefore::StoppedByAPanic;
                to is_woken_once_by_the_close_and_returns_its_cause { equal((1, Some(Stopped::ScopeClosed))) }
                when it_is_a_stream {
                    let held = Held::Stream;
                    to is_woken_once_by_the_close_and_returns_its_cause { equal((1, Some(Stopped::ScopeClosed))) }
                }
                when it_is_a_body {
                    let held = Held::Body;
                    to is_woken_once_by_the_close_and_returns_its_cause { equal((1, Some(Stopped::ScopeClosed))) }
                }
                when it_was_not_polled_before_the_close {
                    let polled = false;
                    to wakes_no_task_and_returns_the_cause_of_the_close { equal((0, Some(Stopped::ScopeClosed))) }
                }
            }
        }

        when a_branch_holds_it_and_a_task_of_its_trunk_panics {
            let stop = StoppedBy::APanicOfATaskOfItsTrunk;
            to is_not_woken_and_waits_on { equal((0, None)) }
            when it_is_a_stream {
                let held = Held::Stream;
                to is_not_woken_and_waits_on { equal((0, None)) }
            }
            when it_is_a_body {
                let held = Held::Body;
                to is_not_woken_and_waits_on { equal((0, None)) }
            }
        }
    }

    expect(cleanups_of_a_life(teardown, before)) as the_cleanup_of_a_life_whose_request_scope_ends_its_lives {
        let teardown = Teardown::Destroy;
        let before = LifeBefore::Runs;
        to runs_once_at_the_end_of_its_lives { equal((1, 1)) }
        when a_panic_stopped_the_life_before {
            let before = LifeBefore::StoppedByAPanic;
            to runs_once_at_the_end_of_its_lives { equal((1, 1)) }
        }
        when the_scope_forgets_its_lives {
            let teardown = Teardown::Forget;
            to never_runs { equal((0, 0)) }
            when a_panic_stopped_the_life_before {
                let before = LifeBefore::StoppedByAPanic;
                to never_runs { equal((0, 0)) }
            }
        }
    }

    // For the code of an application: the deferred work that the shared
    // context of a life still holds when the life ends is destroyed under its
    // root Owner, before its hooks, only when the constructor of the life
    // gave that Owner its shared context. Characteristics: who gave the
    // shared context (the render, a root, the parent of the Owner of
    // `Life::over`), then how the life ends (its last handle, the close of
    // its scope, the close that forgets). A root given none and an Owner
    // without a shared context hold no deferred work.
    expect(deferred_work_at_the_end(shared_by, ended_by)) as the_deferred_work_of_a_life_at_its_end {
        let shared_by = SharedBy::Render;
        let ended_by = EndedBy::ItsLastHandle;
        to is_destroyed_under_the_root_owner_before_its_hooks {
            equal(DeferredAtTheEnd { in_destructor: Some((Some(42), 0)), hooks: 1, left: false })
        }
        when the_request_scope_of_the_life_closes {
            let ended_by = EndedBy::TheCloseOfItsScope;
            to is_destroyed_under_the_root_owner_before_its_hooks {
                equal(DeferredAtTheEnd { in_destructor: Some((Some(42), 0)), hooks: 1, left: false })
            }
        }
        when the_request_scope_of_the_life_forgets_its_lives {
            let ended_by = EndedBy::TheCloseOfItsScopeThatForgets;
            to is_left_with_the_forgotten_owner {
                equal(DeferredAtTheEnd { in_destructor: None, hooks: 0, left: true })
            }
        }
        when the_life_is_a_root_given_its_shared_context {
            let shared_by = SharedBy::Root;
            to is_destroyed_under_the_root_owner_before_its_hooks {
                equal(DeferredAtTheEnd { in_destructor: Some((Some(42), 0)), hooks: 1, left: false })
            }
            when the_request_scope_of_the_life_closes {
                let ended_by = EndedBy::TheCloseOfItsScope;
                to is_destroyed_under_the_root_owner_before_its_hooks {
                    equal(DeferredAtTheEnd { in_destructor: Some((Some(42), 0)), hooks: 1, left: false })
                }
            }
            when the_request_scope_of_the_life_forgets_its_lives {
                let ended_by = EndedBy::TheCloseOfItsScopeThatForgets;
                to is_left_with_the_forgotten_owner {
                    equal(DeferredAtTheEnd { in_destructor: None, hooks: 0, left: true })
                }
            }
        }
        when the_owner_of_the_life_inherits_the_shared_context_of_its_parent {
            let shared_by = SharedBy::ParentOfItsOwner;
            to is_left_to_the_parent {
                equal(DeferredAtTheEnd { in_destructor: None, hooks: 1, left: true })
            }
            when the_request_scope_of_the_life_closes {
                let ended_by = EndedBy::TheCloseOfItsScope;
                to is_left_to_the_parent {
                    equal(DeferredAtTheEnd { in_destructor: None, hooks: 1, left: true })
                }
            }
            when the_request_scope_of_the_life_forgets_its_lives {
                let ended_by = EndedBy::TheCloseOfItsScopeThatForgets;
                to is_left_to_the_parent {
                    equal(DeferredAtTheEnd { in_destructor: None, hooks: 0, left: true })
                }
            }
        }
    }

    // For the code of an application: each unit of deferred work that the
    // shared context of a life holds at its end, or that work of the life
    // took from it and awaits when that work is dropped, is destroyed under
    // the root Owner, before its hooks, also after a destructor, or the
    // payload of its panic, panicked or registered more; work registered
    // after the end of the life is destroyed where it is registered; the
    // process goes on, and the first panic of the units is reported once.
    // Characteristics: who gave the shared context (the render, dropped
    // before its work was polled, or a root); where the units are when they
    // are destroyed (in the shared context, in a batch that work of the life
    // awaits); whether that drop runs while a panic of the caller unwinds;
    // how many units there are (one, none, three, two in a batch); which
    // destructors panic (none, the first, the last, each); whether the first
    // unit registers a unit (no, its destructor and then returns or panics,
    // the destructor of the payload of its panic); and whether the
    // `on_cleanup` hook registers a unit (no, one that returns, one that
    // panics). Which panic and whether the first registers are crossed in
    // full: both decide when the destruction leaves its loop. A registration
    // before a panic needs the first to panic, and one by a payload needs it.
    // The other characteristics meet each state of the others at least once:
    // the hook runs after the units, and who gave the context and where the
    // units are change only the step that destroys them. The payload of the
    // panic of the first unit is not text, so its report is not listed. The
    // context of a parent is not destroyed at all
    // (`the_deferred_work_of_a_life_at_its_end`).
    expect(deferred_work_destroyed(Drain { shared_by, units, hook, kept, dropped })) as the_deferred_work_of_a_life_as_its_destructors_end {
        let shared_by = SharedBy::Render;
        let units: &'static [Unit] = &[RETURNS];
        let hook = CleanupHook::RegistersNothing;
        let kept = Kept::InTheSharedContext;
        let dropped = DropOf::Plainly;
        to is_destroyed_under_the_root_owner_before_its_hooks {
            equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                destroyed: vec![under_the_page('a')], hooks: 1, left: false, reports: vec![],
            }) })
        }
        when there_is_none {
            let units: &'static [Unit] = &[];
            to runs_the_hooks_only {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![], hooks: 1, left: false, reports: vec![],
                }) })
            }
        }
        when its_destructor_panics {
            let units: &'static [Unit] = &[PANICS];
            to is_destroyed_under_the_root_owner_and_its_panic_is_reported_once {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a')], hooks: 1, left: false,
                    reports: vec!["a at Destructor".to_owned()],
                }) })
            }
        }
        when its_destructor_panics_with_a_payload_whose_destructor_registers_a_unit {
            let units: &'static [Unit] = &[PAYLOAD_REGISTERS];
            to destroys_that_unit_after_it_under_the_root_owner_before_its_hooks {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a'), under_the_page('A')],
                    hooks: 1, left: false, reports: vec![],
                }) })
            }
        }
        when there_are_three_units {
            let units: &'static [Unit] = &[RETURNS, RETURNS, RETURNS];
            to are_destroyed_in_order_under_the_root_owner_before_its_hooks {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                    hooks: 1, left: false, reports: vec![],
                }) })
            }
            when the_first_destructor_panics {
                let units: &'static [Unit] = &[PANICS, RETURNS, RETURNS];
                to are_each_destroyed_under_the_root_owner_and_the_panic_is_reported_once {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when the_last_destructor_panics {
                let units: &'static [Unit] = &[RETURNS, RETURNS, PANICS];
                to are_each_destroyed_under_the_root_owner_and_the_panic_is_reported_once {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                        hooks: 1, left: false, reports: vec!["c at Destructor".to_owned()],
                    }) })
                }
            }
            when each_destructor_panics {
                let units: &'static [Unit] = &[PANICS, PANICS, PANICS];
                to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
                when the_life_ends_while_a_panic_of_the_caller_unwinds {
                    let dropped = DropOf::WhileAPanicUnwinds;
                    to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                            hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                        }) })
                    }
                }
            }
            when the_first_destructor_registers_a_unit_and_returns {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Returns }, RETURNS, RETURNS];
                to destroys_that_unit_after_the_others_under_the_root_owner_before_its_hooks {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec![],
                    }) })
                }
                when the_last_destructor_panics {
                    let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Returns }, RETURNS, PANICS];
                    to destroys_that_unit_after_the_others_under_the_root_owner_before_its_hooks {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                            hooks: 1, left: false, reports: vec!["c at Destructor".to_owned()],
                        }) })
                    }
                }
            }
            when the_first_destructor_registers_a_unit_and_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Panics }, RETURNS, RETURNS];
                to destroys_that_unit_after_the_others_under_the_root_owner_before_its_hooks {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
                when the_destructor_of_that_unit_panics_too {
                    let units: &'static [Unit] = &[Unit { registers: Some(Ends::Panics), ends: Ends::Panics }, RETURNS, RETURNS];
                    to destroys_it_under_the_root_owner_and_reports_only_the_first_panic {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                            hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                        }) })
                    }
                }
                when each_destructor_panics {
                    let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Panics }, PANICS, PANICS];
                    to destroys_that_unit_after_the_others_and_reports_only_the_first_panic {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                            hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                        }) })
                    }
                }
            }
        }
        when its_cleanup_hook_registers_a_unit {
            let hook = CleanupHook::RegistersAUnit(Ends::Returns);
            to destroys_that_unit_as_it_is_registered_after_the_others_without_an_owner {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a'), in_the_cleanup_hook()],
                    hooks: 1, left: false, reports: vec![],
                }) })
            }
            when there_is_none {
                let units: &'static [Unit] = &[];
                to destroys_that_unit_as_it_is_registered_without_an_owner {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![in_the_cleanup_hook()], hooks: 1, left: false, reports: vec![],
                    }) })
                }
            }
            when the_destructor_of_that_unit_panics {
                let hook = CleanupHook::RegistersAUnit(Ends::Panics);
                to destroys_that_unit_as_it_is_registered_and_reports_its_panic_once {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), in_the_cleanup_hook()],
                        hooks: 1, left: false, reports: vec!["h at Destructor".to_owned()],
                    }) })
                }
                when each_destructor_of_three_units_panics {
                    let units: &'static [Unit] = &[PANICS, PANICS, PANICS];
                    to reports_the_first_panic_of_the_units_and_that_of_that_unit {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), in_the_cleanup_hook()],
                            hooks: 1, left: false,
                            reports: vec!["a at Destructor".to_owned(), "h at Destructor".to_owned()],
                        }) })
                    }
                }
            }
            when the_first_of_three_registers_a_unit_and_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Panics }, RETURNS, RETURNS];
                to destroys_that_unit_as_it_is_registered_after_the_others_without_an_owner {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A'), in_the_cleanup_hook()],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when the_first_of_three_registers_a_unit_and_returns_and_the_last_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Returns }, RETURNS, PANICS];
                to destroys_that_unit_as_it_is_registered_after_the_others_without_an_owner {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A'), in_the_cleanup_hook()],
                        hooks: 1, left: false, reports: vec!["c at Destructor".to_owned()],
                    }) })
                }
            }
        }
        when work_of_the_life_awaits_them {
            let kept = Kept::InABatchThatWorkOfTheLifeAwaits;
            to is_destroyed_with_that_work_under_the_root_owner_before_its_hooks {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a')], hooks: 1, left: false, reports: vec![],
                }) })
            }
            when both_destructors_of_two_units_panic {
                let units: &'static [Unit] = &[PANICS, PANICS];
                to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when the_first_of_two_registers_a_unit_and_panics_and_the_second_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Panics }, PANICS];
                to destroys_that_unit_at_the_end_of_the_life_under_the_root_owner_before_its_hooks {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when that_work_is_dropped_while_a_panic_of_the_caller_unwinds {
                let dropped = DropOf::WhileAPanicUnwinds;
                let units: &'static [Unit] = &[PANICS];
                to is_destroyed_under_the_root_owner_and_its_panic_is_reported_once {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a')], hooks: 1, left: false,
                        reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
                when both_destructors_of_two_units_panic {
                    let units: &'static [Unit] = &[PANICS, PANICS];
                    to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b')],
                            hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                        }) })
                    }
                }
                when its_destructor_panics_with_a_payload_whose_destructor_registers_a_unit {
                    let units: &'static [Unit] = &[PAYLOAD_REGISTERS];
                    to destroys_that_unit_at_the_end_of_the_life_under_the_root_owner_before_its_hooks {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('A')],
                            hooks: 1, left: false, reports: vec![],
                        }) })
                    }
                }
            }
        }
        when the_life_is_a_root_given_its_shared_context {
            let shared_by = SharedBy::Root;
            to is_destroyed_under_the_root_owner_before_its_hooks {
                equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                    destroyed: vec![under_the_page('a')], hooks: 1, left: false, reports: vec![],
                }) })
            }
            when there_is_none {
                let units: &'static [Unit] = &[];
                to runs_the_hooks_only {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![], hooks: 1, left: false, reports: vec![],
                    }) })
                }
            }
            when each_destructor_of_three_units_panics {
                let units: &'static [Unit] = &[PANICS, PANICS, PANICS];
                to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when the_first_of_three_registers_a_unit_and_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Panics }, RETURNS, RETURNS];
                to destroys_that_unit_after_the_others_under_the_root_owner_before_its_hooks {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
            when the_first_of_three_registers_a_unit_and_returns_and_the_last_panics {
                let units: &'static [Unit] = &[Unit { registers: Some(Ends::Returns), ends: Ends::Returns }, RETURNS, PANICS];
                to destroys_that_unit_after_the_others_under_the_root_owner_before_its_hooks {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec!["c at Destructor".to_owned()],
                    }) })
                }
            }
            when the_first_of_three_panics_with_a_payload_whose_destructor_registers_a_unit_and_the_others_panic {
                let units: &'static [Unit] = &[PAYLOAD_REGISTERS, PANICS, PANICS];
                to destroys_that_unit_after_the_others_and_reports_only_the_first_panic {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A')],
                        hooks: 1, left: false, reports: vec![],
                    }) })
                }
                when its_cleanup_hook_registers_a_unit {
                    let hook = CleanupHook::RegistersAUnit(Ends::Returns);
                    to destroys_that_unit_of_the_hook_last_as_it_is_registered_without_an_owner {
                        equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                            destroyed: vec![under_the_page('a'), under_the_page('b'), under_the_page('c'), under_the_page('A'), in_the_cleanup_hook()],
                            hooks: 1, left: false, reports: vec![],
                        }) })
                    }
                }
            }
            when work_of_the_life_awaits_them_and_is_dropped_while_a_panic_of_the_caller_unwinds {
                let kept = Kept::InABatchThatWorkOfTheLifeAwaits;
                let dropped = DropOf::WhileAPanicUnwinds;
                let units: &'static [Unit] = &[PANICS, PANICS];
                to are_each_destroyed_under_the_root_owner_and_only_the_first_panic_is_reported {
                    equal(Drained { exit_code: Some(0), at_the_end: Some(AtTheEnd {
                        destroyed: vec![under_the_page('a'), under_the_page('b')],
                        hooks: 1, left: false, reports: vec!["a at Destructor".to_owned()],
                    }) })
                }
            }
        }
    }

    expect(reported_at_the_registration(before)) as a_function_given_to_report_the_stops_of_a_life {
        let before = StopBefore::Nothing;
        to is_not_called_while_the_life_runs { equal(Vec::<Stopped>::new()) }
        when a_panic_stopped_the_life {
            let before = StopBefore::APanic;
            to is_called_once_with_the_panic { equal(vec![Stopped::Panicked]) }
        }
        when its_constructor_was_given_a_request_scope_dropped_before {
            let before = StopBefore::TheCloseOfItsScope;
            to is_called_once_with_the_close { equal(vec![Stopped::ScopeClosed]) }
        }
    }

    expect(entered_after_the_scope_closed(entered)) as work_entered_after_the_request_scope_of_its_life_closed {
        let entered = Entered::TheLife;
        to does_not_run_and_returns_the_close { equal((Err(Stopped::ScopeClosed), false)) }
        when it_is_entered_in_a_branch {
            let entered = Entered::ABranch;
            to does_not_run_and_returns_the_close { equal((Err(Stopped::ScopeClosed), false)) }
        }
    }

    expect(markers_when_destroyed(held, destroyed, held_in, before)) as the_value_of_a_life {
        let held = Held::Future;
        let destroyed = Destroyed::WhileItWaits;
        let held_in = HeldIn::TheLife;
        let before = TrunkBefore::Runs;
        to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        when it_panics_in_its_poll {
            let destroyed = Destroyed::ByThePanicOfItsPoll;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        }
        when a_task_stopped_the_life_before_its_poll {
            let destroyed = Destroyed::ByAStopBeforeItsPoll;
            to is_destroyed_once_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        }
        when the_request_scope_of_the_life_closed_before_its_poll {
            let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
            to is_destroyed_once_without_an_owner { equal(vec![None]) }
        }
        when the_request_scope_of_the_life_closed_while_it_waits {
            let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
            to is_destroyed_once_without_an_owner { equal(vec![None]) }
        }
        when a_panic_of_a_task_stopped_the_life_and_then_its_request_scope_closed_before_its_poll {
            let before = TrunkBefore::StoppedByAPanic;
            let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
            to is_destroyed_once_without_an_owner { equal(vec![None]) }
        }
        when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_before_its_poll {
            let held_in = HeldIn::ABranch;
            let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
            to is_destroyed_once_without_an_owner { equal(vec![None]) }
        }
        when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_while_it_waits {
            let held_in = HeldIn::ABranch;
            let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
            to is_destroyed_once_without_an_owner { equal(vec![None]) }
        }
        when a_branch_holds_it {
            let held_in = HeldIn::ABranch;
            to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
            when it_panics_in_its_poll {
                let destroyed = Destroyed::ByThePanicOfItsPoll;
                to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
            }
            when a_task_stopped_the_branch_before_its_poll {
                let destroyed = Destroyed::ByAStopBeforeItsPoll;
                to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
            }
            when a_panic_of_a_task_stopped_its_trunk {
                let before = TrunkBefore::StoppedByAPanic;
                to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                when it_panics_in_its_poll {
                    let destroyed = Destroyed::ByThePanicOfItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when a_task_stopped_the_branch_before_its_poll {
                    let destroyed = Destroyed::ByAStopBeforeItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when the_request_scope_of_its_trunk_closed_before_its_poll {
                    let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                    to is_destroyed_once_without_an_owner { equal(vec![None]) }
                }
                when the_request_scope_of_its_trunk_closed_while_it_waits {
                    let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                    to is_destroyed_once_without_an_owner { equal(vec![None]) }
                }
            }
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
            when the_request_scope_of_the_life_closed_before_its_poll {
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when the_request_scope_of_the_life_closed_while_it_waits {
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_panic_of_a_task_stopped_the_life_and_then_its_request_scope_closed_before_its_poll {
                let before = TrunkBefore::StoppedByAPanic;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_before_its_poll {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_while_it_waits {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                when it_panics_in_its_poll {
                    let destroyed = Destroyed::ByThePanicOfItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when a_task_stopped_the_branch_before_its_poll {
                    let destroyed = Destroyed::ByAStopBeforeItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    when it_panics_in_its_poll {
                        let destroyed = Destroyed::ByThePanicOfItsPoll;
                        to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    }
                    when a_task_stopped_the_branch_before_its_poll {
                        let destroyed = Destroyed::ByAStopBeforeItsPoll;
                        to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    }
                    when the_request_scope_of_its_trunk_closed_before_its_poll {
                        let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                    when the_request_scope_of_its_trunk_closed_while_it_waits {
                        let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                }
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
            when the_request_scope_of_the_life_closed_before_its_poll {
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when the_request_scope_of_the_life_closed_while_it_waits {
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_panic_of_a_task_stopped_the_life_and_then_its_request_scope_closed_before_its_poll {
                let before = TrunkBefore::StoppedByAPanic;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_before_its_poll {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_while_it_waits {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                when it_panics_in_its_poll {
                    let destroyed = Destroyed::ByThePanicOfItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when a_task_stopped_the_branch_before_its_poll {
                    let destroyed = Destroyed::ByAStopBeforeItsPoll;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    when it_panics_in_its_poll {
                        let destroyed = Destroyed::ByThePanicOfItsPoll;
                        to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    }
                    when a_task_stopped_the_branch_before_its_poll {
                        let destroyed = Destroyed::ByAStopBeforeItsPoll;
                        to is_destroyed_once_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                    }
                    when the_request_scope_of_its_trunk_closed_before_its_poll {
                        let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                    when the_request_scope_of_its_trunk_closed_while_it_waits {
                        let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                }
            }
        }
        when it_is_held_under_an_owner_nested_in_the_life {
            let held = Held::Hold;
            to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
            when it_panics_in_its_poll {
                let destroyed = Destroyed::ByThePanicOfItsPoll;
                to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
            }
            when a_task_stopped_the_life_before_its_poll {
                let destroyed = Destroyed::ByAStopBeforeItsPoll;
                to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
            }
            when the_request_scope_of_the_life_closed_before_its_poll {
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when the_request_scope_of_the_life_closed_while_it_waits {
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_panic_of_a_task_stopped_the_life_and_then_its_request_scope_closed_before_its_poll {
                let before = TrunkBefore::StoppedByAPanic;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_before_its_poll {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it_and_the_request_scope_of_its_trunk_closed_while_it_waits {
                let held_in = HeldIn::ABranch;
                let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                to is_destroyed_once_without_an_owner { equal(vec![None]) }
            }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                when it_panics_in_its_poll {
                    let destroyed = Destroyed::ByThePanicOfItsPoll;
                    to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                }
                when a_task_stopped_the_branch_before_its_poll {
                    let destroyed = Destroyed::ByAStopBeforeItsPoll;
                    to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                    when it_panics_in_its_poll {
                        let destroyed = Destroyed::ByThePanicOfItsPoll;
                        to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                    }
                    when a_task_stopped_the_branch_before_its_poll {
                        let destroyed = Destroyed::ByAStopBeforeItsPoll;
                        to is_destroyed_once_under_that_owner { equal(vec![Some(43)]) }
                    }
                    when the_request_scope_of_its_trunk_closed_before_its_poll {
                        let destroyed = Destroyed::ByTheCloseOfItsScopeBeforeItsPoll;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                    when the_request_scope_of_its_trunk_closed_while_it_waits {
                        let destroyed = Destroyed::WhileItWaitsAfterItsScopeClosed;
                        to is_destroyed_once_without_an_owner { equal(vec![None]) }
                    }
                }
            }
        }
    }

    expect(markers_when_polled(held, held_in, before)) as the_poll_of_the_value_of_a_life {
        let held = Held::Future;
        let held_in = HeldIn::TheLife;
        let before = TrunkBefore::Runs;
        to runs_in_the_scope_of_the_life { equal(vec![Some(42)]) }
        when a_branch_holds_it {
            let held_in = HeldIn::ABranch;
            to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
            when a_panic_of_a_task_stopped_its_trunk {
                let before = TrunkBefore::StoppedByAPanic;
                to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
            }
        }
        when it_is_a_stream {
            let held = Held::Stream;
            to runs_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
            }
        }
        when it_is_a_body {
            let held = Held::Body;
            to runs_in_the_scope_of_the_life { equal(vec![Some(42)]) }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to runs_in_the_scope_of_its_trunk { equal(vec![Some(42)]) }
                }
            }
        }
        when it_is_held_under_an_owner_nested_in_the_life {
            let held = Held::Hold;
            to runs_under_that_owner { equal(vec![Some(43)]) }
            when a_branch_holds_it {
                let held_in = HeldIn::ABranch;
                to runs_under_that_owner { equal(vec![Some(43)]) }
                when a_panic_of_a_task_stopped_its_trunk {
                    let before = TrunkBefore::StoppedByAPanic;
                    to runs_under_that_owner { equal(vec![Some(43)]) }
                }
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
        when its_destructor_panics_with_a_chain_of_payloads_longer_than_the_bound {
            let ending = Ending::PanicsWithAChainOf(crate::payload::DESTRUCTIONS);
            let text = "the destructor of the last payload of a long chain fails";
            to destroys_the_payloads_up_to_the_bound_under_the_owner_of_the_caller_and_returns {
                equal(Dropped {
                    markers: vec![Some(7); crate::payload::DESTRUCTIONS],
                    unwound: false,
                    reports: vec![],
                })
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
        when the_request_scope_of_its_life_closed_before_the_body_was_attached {
            let sizing = Sizing::ScopeClosedBefore;
            to is_not_asked_and_is_the_close_of_that_scope { equal((Err(Stopped::ScopeClosed), 0, true)) }
        }
        when its_life_is_a_branch_and_the_request_scope_of_its_trunk_closed_before_the_body_was_attached {
            let sizing = Sizing::ScopeOfTheTrunkClosedBefore;
            to is_not_asked_and_is_the_close_of_that_scope_without_stopping_the_branch { equal((Err(Stopped::ScopeClosed), 0, false)) }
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
        when the_request_scope_of_its_life_closed_before_the_first_poll {
            let stop = Stop::ByTheCloseOfItsScopeBeforeTheFirstPoll;
            to yields_one_error_and_ends { equal(vec![Polled::Error, Polled::End, Polled::End]) }
        }
        when the_request_scope_of_its_life_closes_after_its_first_chunk {
            let stop = Stop::ByTheCloseOfItsScopeAfterTheFirstChunk;
            to yields_one_error_after_its_first_chunk_and_ends { equal(vec![Polled::Chunk, Polled::Error, Polled::End]) }
        }
        when its_life_is_a_branch_and_the_request_scope_of_its_trunk_closed_before_the_first_poll {
            let stop = Stop::ByTheCloseOfTheScopeOfItsTrunkBeforeTheFirstPoll;
            to yields_one_error_and_ends { equal(vec![Polled::Error, Polled::End, Polled::End]) }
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
