//! The identity of request scopes, what is bound to them, and the lives of
//! the adapter that belong to them.

use super::*;
use lets_expect::*;
use std::sync::Mutex;

/// The request scopes open on the thread.
#[derive(Clone, Copy, Debug)]
enum Scopes {
    None,
    One,
    /// An outer scope and one opened inside it.
    Nested,
    /// The outer of two nested scopes closed first.
    NestedWhoseOuterClosed,
}

/// Which of the open scopes `executor_scope` names.
fn executor_scope_among(scopes: Scopes) -> Result<&'static str, RequestAccessError> {
    let mut outer = None;
    let mut inner = None;
    match scopes {
        Scopes::None => {}
        Scopes::One => outer = Some(RequestScope::new()),
        Scopes::Nested | Scopes::NestedWhoseOuterClosed => {
            outer = Some(RequestScope::new());
            inner = Some(RequestScope::new());
        }
    }
    if let Scopes::NestedWhoseOuterClosed = scopes {
        drop(outer.take());
    }
    let found = executor_scope()?;
    let id = |scope: &Option<RequestScope>| scope.as_ref().map(|scope| scope.registry.id);
    Ok(if Some(found) == id(&outer) {
        "outer"
    } else if Some(found) == id(&inner) {
        "inner"
    } else {
        "another"
    })
}

/// A bound value that records the scopes it was told about, how each
/// closed and what each did with its values, sends each record on `sent`
/// when it has one, and panics after recording when `panics` says so.
struct Recorder {
    told: Mutex<Vec<(ScopeId, ScopeEnd, Teardown)>>,
    sent: Mutex<Option<std::sync::mpsc::Sender<(ScopeEnd, Teardown)>>>,
    panics: bool,
}

impl Recorder {
    fn new(panics: bool) -> Arc<Self> {
        Arc::new(Self {
            told: Mutex::new(Vec::new()),
            sent: Mutex::new(None),
            panics,
        })
    }

    /// A recorder that does not panic and sends each record on `sent`.
    fn sending(sent: std::sync::mpsc::Sender<(ScopeEnd, Teardown)>) -> Arc<Self> {
        let recorder = Self::new(false);
        *recorder.sent.lock().unwrap() = Some(sent);
        recorder
    }
}

impl ScopeBound for Recorder {
    fn scope_closed(&self, scope: ScopeId, end: ScopeEnd, teardown: Teardown) {
        self.told.lock().unwrap().push((scope, end, teardown));
        if let Some(sent) = &*self.sent.lock().unwrap() {
            let _ = sent.send((end, teardown));
        }
        if self.panics {
            // Unwinds without the panic hook, so that the output of a run
            // shows only the panics a specification does not expect.
            std::panic::resume_unwind(Box::new("a bound value panics"));
        }
    }
}

fn weak(recorder: &Arc<Recorder>) -> SyncWeak<dyn ScopeBound> {
    Arc::downgrade(recorder) as SyncWeak<Recorder>
}

/// How a value is bound before its scope closes.
#[derive(Clone, Copy, Debug)]
enum Binding {
    Once,
    Twice,
    /// To a scope opened inside the one that closes.
    ToANestedScope,
    /// After a value whose `scope_closed` panics.
    AfterAPanickingValue,
}

/// What a bound value saw when the outer of its thread's scopes closed.
#[derive(Debug, PartialEq)]
struct Told {
    /// How many times the value was told.
    times: usize,
    /// Each time named the scope it was bound to.
    named_its_scope: bool,
    /// Closing the scope panicked.
    panicked: bool,
}

fn told_when_the_scope_closes(binding: Binding) -> Told {
    let outer = RequestScope::new();
    let inner = RequestScope::new();
    let recorder = Recorder::new(false);
    let panicking = Recorder::new(true);
    let scope = match binding {
        Binding::ToANestedScope => inner.registry.id,
        Binding::Once | Binding::Twice | Binding::AfterAPanickingValue => outer.registry.id,
    };
    if let Binding::AfterAPanickingValue = binding {
        bind_to_scope(scope, weak(&panicking)).unwrap();
    }
    bind_to_scope(scope, weak(&recorder)).unwrap();
    if let Binding::Twice = binding {
        bind_to_scope(scope, weak(&recorder)).unwrap();
    }
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(outer))).is_err();
    let told = recorder.told.lock().unwrap().clone();
    drop(inner);
    Told {
        times: told.len(),
        named_its_scope: told.iter().all(|(told, _, _)| *told == scope),
        panicked,
    }
}

/// How the scope a value is bound to closes.
#[derive(Clone, Copy, Debug)]
enum Closing {
    /// A scope opened by hand is dropped while its thread runs on.
    Dropped,
    /// A scope opened by hand is dropped while its thread unwinds.
    DroppedWhileUnwinding,
    /// A scope opened by hand on the thread of a System without
    /// `RequestRuntime`, dropped while the System runs.
    DroppedOnASystem,
    /// The scope that the [`Opener`] opens on a thread of a System that ends
    /// as the [`ThreadEnd`] says.
    OfAThreadOfASystem(Opener, ThreadEnd),
    /// The scope that the adapter opens on the thread of a System after the
    /// `block_on` of that System unwound; the thread then ends.
    OpenedAfterItsSystemUnwound,
    /// That scope, on a thread where a later System then starts and returns
    /// at once.
    LeftForALaterSystem,
    /// [`Closing::OfAThreadOfASystem`] on a thread that holds the scope of
    /// [`Closing::OpenedAfterItsSystemUnwound`] with nothing in it.
    OfAThreadOfALaterSystem(Opener, ThreadEnd),
}

/// What opens the scope of a thread of a System.
#[derive(Clone, Copy, Debug)]
enum Opener {
    /// The adapter, on a System without `RequestRuntime`.
    TheAdapter,
    /// `RequestRuntime`, around the Runner of the System.
    RequestRuntime,
}

/// A kind of thread of a System.
#[derive(Clone, Copy, Debug)]
enum Side {
    /// The thread that runs `block_on` or `run` of the System.
    TheSystem,
    /// A worker, an arbiter that the System starts.
    AWorker,
}

/// How a thread of a System ends.
#[derive(Clone, Copy, Debug)]
enum ThreadEnd {
    OfTheSystem(SystemEnd),
    OfAWorker(WorkerEnd),
}

/// How the thread of a System ends.
#[derive(Clone, Copy, Debug)]
enum SystemEnd {
    /// Its `block_on` returns.
    BlockOnReturns,
    /// Its `run` returns after `System::stop`.
    RunStopped,
    /// Its root future panics.
    RootFuturePanics,
    /// Its `block_on` returns, and its runner then ends as the
    /// [`RunnerEnd`] says.
    Runner(RunnerEnd),
}

/// How a worker of a System ends.
#[derive(Clone, Copy, Debug)]
enum WorkerEnd {
    /// The System stops it through `Arbiter::stop`.
    Stopped,
    /// `System::stop` stops its System.
    SystemStopped,
    /// A task of it panics; the System then stops it through
    /// `Arbiter::stop`.
    TaskPanics,
    /// The System stops it through `Arbiter::stop`, and its runner then
    /// ends as the [`RunnerEnd`] says.
    Runner(RunnerEnd),
}

/// How a Runner ends once its runtime returned.
#[derive(Clone, Copy, Debug)]
enum RunnerEnd {
    ReturnsAPanic,
    Unwinds,
}

/// The ends of a thread of `side`.
fn ends_on(side: Side) -> [ThreadEnd; 5] {
    match side {
        Side::TheSystem => [
            SystemEnd::BlockOnReturns,
            SystemEnd::RunStopped,
            SystemEnd::RootFuturePanics,
            SystemEnd::Runner(RunnerEnd::ReturnsAPanic),
            SystemEnd::Runner(RunnerEnd::Unwinds),
        ]
        .map(ThreadEnd::OfTheSystem),
        Side::AWorker => [
            WorkerEnd::Stopped,
            WorkerEnd::SystemStopped,
            WorkerEnd::TaskPanics,
            WorkerEnd::Runner(RunnerEnd::ReturnsAPanic),
            WorkerEnd::Runner(RunnerEnd::Unwinds),
        ]
        .map(ThreadEnd::OfAWorker),
    }
}

/// Unwinds without the panic hook, so that the output of a run shows only
/// the panics a specification does not expect.
fn unwinds() -> ! {
    std::panic::resume_unwind(Box::new("the thread unwinds"))
}

/// The backend of the ntex runtime that the features of this build select,
/// told apart by the module of `ntex::rt` that `JoinError` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Neon,
    Tokio,
}

fn backend() -> Backend {
    let name = std::any::type_name::<ntex::rt::JoinError>();
    if name.contains("rt_tokio") {
        Backend::Tokio
    } else if name.ends_with("::rt::JoinError") {
        Backend::Neon
    } else {
        panic!(
            "backend() is written for the default and tokio runtimes of ntex-rt 4.9, whose \
             JoinError is in rt or rt_tokio; revisit it for {name}"
        )
    }
}

/// A Runner that runs `DefaultRuntime` and, on the threads of `on`, ends
/// as `end` says once that returned; a worker is a thread whose name ends
/// with `:worker`.
#[derive(Clone, Copy)]
struct Ends {
    on: Side,
    end: Option<RunnerEnd>,
}

impl ntex::rt::Runner for Ends {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let outcome = ntex::rt::DefaultRuntime.block_on(future);
        let on_a_worker = std::thread::current()
            .name()
            .is_some_and(|name| name.ends_with(":worker"));
        let here = match self.on {
            Side::TheSystem => !on_a_worker,
            Side::AWorker => on_a_worker,
        };
        match self.end.filter(|_| here) {
            None => outcome,
            Some(RunnerEnd::ReturnsAPanic) => Err(Box::new("the runner returns a panic")),
            Some(RunnerEnd::Unwinds) => unwinds(),
        }
    }
}

/// The technical deadline of a wait for a thread of this specification.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// A future of this specification with its type erased, so that the generic
/// functions of ntex that run one are instantiated once for all of them.
type Run = Pin<Box<dyn Future<Output = ()>>>;

/// A function of this specification that runs on another thread, with its
/// type erased for the same reason.
type Job = Box<dyn FnOnce() + Send>;

/// A function of this specification that runs on the thread of a scope
/// before it closes, and the future that the thread awaits after it, before
/// the scope closes.
type Bind = Box<dyn FnOnce() -> Run + Send>;

/// A future that is ready at once.
fn ready() -> Run {
    Box::pin(async {})
}

/// Awaits `run` on a thread without an ntex runtime, where it must be ready
/// at once: no runtime polls a task there that it could wait for.
fn settled(mut run: Run) {
    let mut cx = Context::from_waker(std::task::Waker::noop());
    assert!(
        run.as_mut().poll(&mut cx).is_ready(),
        "a thread without an ntex runtime has nothing to wait for"
    );
}

/// Runs `job` on a new thread and waits until that thread ended, also by a
/// panic.
fn on_a_thread(job: Job) {
    let _ = std::thread::spawn(job).join();
}

/// Runs `run` on a new System of `runner` on this thread until it returns.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of a System, not built for testing, on a thread of the fixture"
)]
fn on_a_system(runner: impl ntex::rt::Runner, run: Run) {
    crate::tests::support::runtime::system("lazy", std::convert::identity, runner).block_on(run);
}

/// Runs `start` on a new System of `runner` on this thread, until
/// `System::stop`.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of a System, not built for testing, on a thread of the fixture"
)]
fn until_stopped(runner: impl ntex::rt::Runner, start: Run) {
    let started: Box<dyn FnOnce() -> std::io::Result<()>> = Box::new(move || {
        drop(ntex::rt::spawn(start));
        Ok(())
    });
    let _ =
        crate::tests::support::runtime::system("lazy", std::convert::identity, runner).run(started);
}

/// Starts a worker of the current System, runs `job` on it, and returns the
/// worker once the future that `job` returned is ready.
async fn worker_that_ran(job: Bind) -> ntex::rt::Arbiter {
    let worker =
        ntex::rt::Arbiter::with_name(format!("{}:worker", ntex::rt::System::current().name()));
    let (ran, ran_rx) = futures::channel::oneshot::channel();
    let run: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
        let job = job();
        let ran: Run = Box::pin(async move {
            job.await;
            let _ = ran.send(());
        });
        drop(ntex::rt::spawn(ran));
    });
    drop(worker.handle().spawn(run));
    ran_rx.await.unwrap();
    worker
}

/// Stops `worker` and waits until its thread ended.
fn stopped(mut worker: ntex::rt::Arbiter) {
    worker.stop();
    let _ = worker.join();
}

/// Binds to the scope of `executor_scope` on this thread a recorder that
/// sends on `sent` and lives until the process exits.
fn bind_sending(sent: std::sync::mpsc::Sender<(ScopeEnd, Teardown)>) {
    let recorder = Recorder::sending(sent);
    bind_to_scope(executor_scope().unwrap(), weak(&recorder)).unwrap();
    std::mem::forget(recorder);
}

/// How a value bound to the scope that `closing` closes is told it closed,
/// and what that scope did with its values.
fn told(closing: Closing) -> Vec<(ScopeEnd, Teardown)> {
    let (sent, received) = std::sync::mpsc::channel();
    closes(
        closing,
        Box::new(move || {
            bind_sending(sent);
            ready()
        }),
    );
    received
        .recv_timeout(DEADLINE)
        .into_iter()
        .chain(received.try_iter())
        .collect()
}

/// Calls `bind` where the scope that `closing` closes is the scope of
/// `executor_scope`, and awaits the future that it returns before the scope
/// closes; returns once the thread on which it runs the System of `closing`
/// ended, or, for a scope opened by hand on this thread, once that scope
/// closed. A worker of a System that is stopped without being joined may
/// still be closing its scope then.
fn closes(closing: Closing, bind: Bind) {
    use ntex::rt::DefaultRuntime;
    match closing {
        Closing::Dropped => {
            let scope = RequestScope::new();
            settled(bind());
            drop(scope);
        }
        Closing::DroppedWhileUnwinding => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _scope = RequestScope::new();
                settled(bind());
                unwinds();
            }));
        }
        Closing::DroppedOnASystem => on_a_thread(Box::new(move || {
            on_a_system(
                DefaultRuntime,
                Box::pin(async move {
                    let scope = RequestScope::new();
                    bind().await;
                    drop(scope);
                }),
            );
        })),
        Closing::OfAThreadOfASystem(opener, end)
        | Closing::OfAThreadOfALaterSystem(opener, end) => {
            let left = match closing {
                Closing::OfAThreadOfALaterSystem(..) => Left::AScopeOfAnEarlierSystem,
                _ => Left::Nothing,
            };
            let runner = match end {
                ThreadEnd::OfTheSystem(SystemEnd::Runner(end)) => Ends {
                    on: Side::TheSystem,
                    end: Some(end),
                },
                ThreadEnd::OfAWorker(WorkerEnd::Runner(end)) => Ends {
                    on: Side::AWorker,
                    end: Some(end),
                },
                ThreadEnd::OfTheSystem(_) | ThreadEnd::OfAWorker(_) => Ends {
                    on: Side::TheSystem,
                    end: None,
                },
            };
            match opener {
                Opener::TheAdapter => on_its_thread(runner, end, left, bind),
                Opener::RequestRuntime => {
                    on_its_thread(RequestRuntime::new(runner), end, left, bind);
                }
            }
        }
        Closing::OpenedAfterItsSystemUnwound => {
            on_a_thread(Box::new(move || after_a_system_unwound(bind)));
        }
        Closing::LeftForALaterSystem => on_a_thread(Box::new(move || {
            after_a_system_unwound(bind);
            on_a_system(DefaultRuntime, ready());
        })),
    }
}

/// Runs on this thread a System whose root future unwinds, then calls `bind`
/// and awaits the future that it returns, where it must be ready at once.
fn after_a_system_unwound(bind: Bind) {
    let _ = std::panic::catch_unwind(|| {
        on_a_system(ntex::rt::DefaultRuntime, Box::pin(async { unwinds() }));
    });
    settled(bind());
}

/// What the thread of a System holds when the System starts.
#[derive(Clone, Copy, Debug)]
enum Left {
    /// No scope.
    Nothing,
    /// The scope that the adapter opens there with nothing in it after the
    /// `block_on` of an earlier System on the thread unwound.
    AScopeOfAnEarlierSystem,
}

/// Calls `bind` on the thread that `end` names, of a new System of `runner`
/// on a new thread whose thread holds what `left` says, awaits the future
/// that it returns, and then ends that thread as `end` says; returns once
/// the thread of the System ended.
fn on_its_thread(runner: impl ntex::rt::Runner, end: ThreadEnd, left: Left, bind: Bind) {
    on_a_thread(Box::new(move || {
        if let Left::AScopeOfAnEarlierSystem = left {
            after_a_system_unwound(Box::new(|| {
                ensure_scope();
                ready()
            }));
        }
        ending(runner, end, bind);
    }));
}

/// Calls `bind` on the thread that `end` names, of a new System of `runner`
/// on this thread, awaits the future that it returns, and then ends that
/// thread as `end` says.
fn ending(runner: impl ntex::rt::Runner, end: ThreadEnd, bind: Bind) {
    match end {
        ThreadEnd::OfTheSystem(SystemEnd::BlockOnReturns | SystemEnd::Runner(_)) => {
            on_a_system(runner, Box::pin(async move { bind().await }));
        }
        ThreadEnd::OfTheSystem(SystemEnd::RunStopped) => until_stopped(
            runner,
            Box::pin(async move {
                bind().await;
                ntex::rt::System::current().stop();
            }),
        ),
        ThreadEnd::OfTheSystem(SystemEnd::RootFuturePanics) => on_a_system(
            runner,
            Box::pin(async move {
                bind().await;
                unwinds();
            }),
        ),
        ThreadEnd::OfAWorker(WorkerEnd::Stopped | WorkerEnd::Runner(_)) => on_a_system(
            runner,
            Box::pin(async move { stopped(worker_that_ran(bind).await) }),
        ),
        ThreadEnd::OfAWorker(WorkerEnd::SystemStopped) => until_stopped(
            runner,
            Box::pin(async move {
                drop(worker_that_ran(bind).await);
                ntex::rt::System::current().stop();
            }),
        ),
        ThreadEnd::OfAWorker(WorkerEnd::TaskPanics) => on_a_system(
            runner,
            Box::pin(async move {
                let worker = worker_that_ran(Box::new(move || {
                    let bound = bind();
                    Box::pin(async move {
                        bound.await;
                        let panics: Run = Box::pin(async {
                            unwinds();
                        });
                        drop(ntex::rt::spawn(panics));
                    }) as Run
                }))
                .await;
                stopped(worker);
            }),
        ),
    }
}

/// What the closing of a scope that a life of the adapter belongs to does,
/// in the order in which it happens.
#[derive(Debug, PartialEq)]
enum Event {
    /// The `on_cleanup` hook of the life that `life` numbers in the order of
    /// creation ran: whether it could read the request of that life, and
    /// whether `owner::spawn` refused a task that it gave; `None` when the
    /// [`Holder`] of the life gives it none.
    Hook {
        life: u8,
        request_readable: bool,
        spawn_refused: Option<bool>,
    },
    /// The `on_cleanup` hook of the life that `life` numbers, held as
    /// [`Holder::HandleDroppedAsTheScopeCloses`] says, ran or was destroyed
    /// without running: a value that the hook owns sends it as it drops.
    HookEnded { life: u8 },
    /// The value bound to the scope that keeps the handle of a life held as
    /// [`Holder::HandleDroppedAsTheScopeCloses`] says was told that the
    /// scope closed, and has not dropped that handle yet.
    HolderTold,
    /// That value dropped the handle.
    HandleDropped,
    /// A value bound to the scope was told how the scope closed.
    Told(ScopeEnd, Teardown),
    /// The native request of a life was destroyed.
    NativeDestroyed,
    /// An `on_stop` callback that the thread of the scope registered after
    /// the scope opened ran.
    ArbiterStopped,
}

/// A bound value that sends what it is told.
struct Tells(Mutex<std::sync::mpsc::Sender<Event>>);

impl ScopeBound for Tells {
    fn scope_closed(&self, _: ScopeId, end: ScopeEnd, teardown: Teardown) {
        let _ = self.0.lock().unwrap().send(Event::Told(end, teardown));
    }
}

/// Sends [`Event::NativeDestroyed`] when it is destroyed.
struct AnnouncesItsDrop(std::sync::mpsc::Sender<Event>);

impl Drop for AnnouncesItsDrop {
    fn drop(&mut self) {
        let _ = self.0.send(Event::NativeDestroyed);
    }
}

thread_local! {
    /// The place of a life with `Tasks::Park` that belongs to no scope, to
    /// which the hooks of [`live`] give a task: `owner::spawn` keeps it there
    /// unless it refuses it, so the spawn needs no runtime.
    static PARKING: RefCell<Option<crate::owner::Place>> = const { RefCell::new(None) };
}

/// What holds a life of [`live`] when its scope closes.
#[derive(Clone, Copy, Debug)]
enum Holder {
    /// A handle of the life that is never dropped. The `on_cleanup` hook of
    /// the life gives `owner::spawn` a task for the place in [`PARKING`].
    AHandleNeverDropped,
    /// A task that `Server::spawn` of `NtexServerFnBackend` started in the
    /// life on the ntex runtime of the thread, which was polled once and
    /// waits for ever. The hook gives no task; it runs when the life ends,
    /// whether the runtime destroys the task or the close ends the life.
    ATaskOfServerSpawnThatWaits,
    /// A handle of the life that a value bound to the scope, before the
    /// value that sends [`Event::Told`], keeps. When that value is told that
    /// the scope closed, it sends [`Event::HolderTold`] and then drops the
    /// handle: in the close, after the step of the close that ends the lives
    /// of the scope, on the thread of the scope, also when the close runs
    /// while the thread destroys its thread-local values. The hook of the
    /// life sends only [`Event::HookEnded`].
    HandleDroppedAsTheScopeCloses,
}

/// Each [`Holder`].
const HOLDERS: [Holder; 3] = [
    Holder::AHandleNeverDropped,
    Holder::ATaskOfServerSpawnThatWaits,
    Holder::HandleDroppedAsTheScopeCloses,
];

/// Sends [`Event::HookEnded`] for the life that it numbers when it drops.
struct AnnouncesTheEndOfItsHook {
    life: u8,
    sent: std::sync::mpsc::Sender<Event>,
}

impl Drop for AnnouncesTheEndOfItsHook {
    fn drop(&mut self) {
        let _ = self.sent.send(Event::HookEnded { life: self.life });
    }
}

/// The handles of lives that the [`DropsItsLife`] values of a thread keep,
/// by their keys.
type Kept = RefCell<Vec<(u64, crate::owner::Life)>>;

thread_local! {
    /// The [`Kept`] of this thread. The slot holds a leaked cell and so has no
    /// destructor: it can be read while the thread destroys its thread-local
    /// values.
    static KEPT: Cell<Option<&'static Kept>> = const { Cell::new(None) };
}

/// The key of the next handle that [`keep`] puts in [`KEPT`].
static NEXT_KEPT: AtomicU64 = AtomicU64::new(0);

/// The cell of [`KEPT`] on this thread.
fn kept_here() -> &'static Kept {
    KEPT.with(|slot| match slot.get() {
        Some(kept) => kept,
        None => {
            let kept: &'static Kept = Box::leak(Box::default());
            slot.set(Some(kept));
            kept
        }
    })
}

/// Puts `life` in [`KEPT`] on this thread; its key there.
fn keep(life: crate::owner::Life) -> u64 {
    let key = NEXT_KEPT.fetch_add(1, Ordering::Relaxed);
    kept_here().borrow_mut().push((key, life));
    key
}

/// A bound value that, when it is told that its scope closed, sends
/// [`Event::HolderTold`], drops the handle of a life that it keeps in
/// [`KEPT`], then sends [`Event::HandleDropped`]. The scope tells it on the
/// thread of the scope, where the life was created.
struct DropsItsLife(Mutex<Option<(u64, std::sync::mpsc::Sender<Event>)>>);

impl ScopeBound for DropsItsLife {
    fn scope_closed(&self, _: ScopeId, _: ScopeEnd, _: Teardown) {
        let kept = self.0.lock().unwrap().take();
        if let Some((key, sent)) = kept {
            let _ = sent.send(Event::HolderTold);
            let life = {
                let mut kept = kept_here().borrow_mut();
                let at = kept
                    .iter()
                    .position(|(kept, _)| *kept == key)
                    .expect("the scope tells its bound values on its own thread");
                kept.swap_remove(at).1
            };
            drop(life);
            let _ = sent.send(Event::HandleDropped);
        }
    }
}

/// Creates `lives` lives of the adapter in the scope of `executor_scope` on
/// this thread, each held as `holder` says, with a request registered there
/// and an `on_cleanup` hook that sends an [`Event::Hook`], and binds to that
/// scope a value that sends [`Event::Told`]. Each request is held by a
/// handle that is never dropped, so that only the scope destroys its native
/// request. The future that it returns is ready once each task of
/// [`Holder::ATaskOfServerSpawnThatWaits`] was polled.
fn live(sent: std::sync::mpsc::Sender<Event>, lives: u8, holder: Holder) -> Run {
    use crate::owner::{Life, Tasks};
    use server_fn::server::Server;
    let scope = executor_scope().unwrap();
    let parking = Life::root(Tasks::Park, None, None);
    PARKING.with(|place| *place.borrow_mut() = Some(parking.place()));
    std::mem::forget(parking);
    let mut first_polls = Vec::new();
    for life in 1..=lives {
        let native = ntex::web::test::TestRequest::get().to_http_request();
        native
            .extensions_mut()
            .insert(AnnouncesItsDrop(sent.clone()));
        let (request, lives) = Request::try_new_in(Some(scope), &native).unwrap();
        std::mem::forget(request.clone());
        let hook = sent.clone();
        let held = Life::root(Tasks::Run, None, Some(lives));
        let (polled, first_poll) = futures::channel::oneshot::channel::<()>();
        held.enter(move || {
            if let Holder::HandleDroppedAsTheScopeCloses = holder {
                let ends = AnnouncesTheEndOfItsHook { life, sent: hook };
                leptos::prelude::on_cleanup(move || drop(ends));
                return;
            }
            leptos::prelude::on_cleanup(move || {
                let request_readable = request.with(|_| ()).is_ok();
                let spawn_refused = match holder {
                    Holder::AHandleNeverDropped => {
                        let parking = PARKING.with(|place| place.borrow().clone());
                        let spawned = crate::owner::spawn(Box::pin(async {}), parking);
                        Some(spawned == Err(crate::owner::Refused))
                    }
                    Holder::ATaskOfServerSpawnThatWaits | Holder::HandleDroppedAsTheScopeCloses => {
                        None
                    }
                };
                let _ = hook.send(Event::Hook {
                    life,
                    request_readable,
                    spawn_refused,
                });
            });
            if let Holder::ATaskOfServerSpawnThatWaits = holder {
                let (never, waits) = futures::channel::oneshot::channel::<()>();
                // Nothing completes the wait, and no other thread wakes the
                // task.
                std::mem::forget(never);
                <crate::NtexServerFnBackend as Server<server_fn::ServerFnError>>::spawn(
                    async move {
                        let _ = polled.send(());
                        let _ = waits.await;
                    },
                )
                .unwrap();
            }
        })
        .unwrap();
        match holder {
            Holder::AHandleNeverDropped => std::mem::forget(held),
            Holder::ATaskOfServerSpawnThatWaits => {
                drop(held);
                first_polls.push(first_poll);
            }
            Holder::HandleDroppedAsTheScopeCloses => {
                let drops = Arc::new(DropsItsLife(Mutex::new(Some((keep(held), sent.clone())))));
                bind_to_scope(scope, Arc::downgrade(&drops) as SyncWeak<dyn ScopeBound>).unwrap();
                std::mem::forget(drops);
            }
        }
    }
    let tells = Arc::new(Tells(Mutex::new(sent)));
    bind_to_scope(scope, Arc::downgrade(&tells) as SyncWeak<dyn ScopeBound>).unwrap();
    std::mem::forget(tells);
    Box::pin(async move {
        for first_poll in first_polls {
            first_poll.await.unwrap();
        }
    })
}

/// What the closing of the scope that `closing` closes does to one life of
/// the adapter that belongs to it, as [`live`] creates it with `holder`.
fn lives_when(closing: Closing, holder: Holder) -> Vec<Event> {
    lives_of(closing, 1, holder)
}

/// [`lives_when`] for `lives` lives: the events until the close is over,
/// which a worker that the System stops may still be in when the thread of
/// the System ended, and those that were sent by then, such as those of a
/// handle that the thread of the scope dropped while the scope closed.
fn lives_of(closing: Closing, lives: u8, holder: Holder) -> Vec<Event> {
    let (sent, received) = std::sync::mpsc::channel();
    closes(closing, Box::new(move || live(sent, lives, holder)));
    let mut events = Vec::new();
    while !over(&events, lives) {
        match received.recv_timeout(DEADLINE) {
            Ok(event) => events.push(event),
            Err(_) => break,
        }
    }
    events.extend(received.try_iter());
    events
}

/// Whether `events` hold the last event of a close of a scope with `lives`
/// lives: [`Event::Told`] with [`Teardown::Forget`], or, after
/// [`Event::Told`] with [`Teardown::Destroy`], the destruction of the native
/// request of each life.
fn over(events: &[Event], lives: u8) -> bool {
    match events
        .iter()
        .position(|event| matches!(event, Event::Told(..)))
    {
        Some(told) => match events[told] {
            Event::Told(_, Teardown::Forget) => true,
            _ => {
                events[told..]
                    .iter()
                    .filter(|event| **event == Event::NativeDestroyed)
                    .count()
                    == usize::from(lives)
            }
        },
        None => false,
    }
}

/// Whether `ensure_scope` opens a scope in an `on_stop` callback of a
/// thread of `side` that runs after the one that closed the scope of the
/// adapter on it, and how often a value bound to that scope was told it
/// closed. The runner of the thread returns a panic, so its System is still
/// current then.
fn reopened_after_the_close(side: Side) -> (bool, usize) {
    let (sent, received) = std::sync::mpsc::channel();
    let (reopened, reopened_rx) = std::sync::mpsc::channel();
    let bind: Bind = Box::new(move || {
        bind_sending(sent);
        let _ = ntex::rt::Arbiter::current().on_stop(move || {
            let _ = reopened.send(ensure_scope());
        });
        ready()
    });
    let end = match side {
        Side::TheSystem => ThreadEnd::OfTheSystem(SystemEnd::Runner(RunnerEnd::ReturnsAPanic)),
        Side::AWorker => ThreadEnd::OfAWorker(WorkerEnd::Runner(RunnerEnd::ReturnsAPanic)),
    };
    closes(Closing::OfAThreadOfASystem(Opener::TheAdapter, end), bind);
    let opened = reopened_rx.recv_timeout(DEADLINE).unwrap();
    (opened, received.try_iter().count())
}

/// The scope of a thread: whether `ensure_scope` reports one open, and
/// whether it is a scope that the adapter opened.
fn ensured_on(thread: Thread) -> (bool, bool) {
    use ntex::rt::DefaultRuntime;
    let (seen, seen_rx) = std::sync::mpsc::channel();
    let probe = move || {
        let opened = ensure_scope();
        let lazy = LAZY.with(|lazy| lazy.open.borrow().is_some());
        let _ = seen.send((opened, lazy));
    };
    match thread {
        Thread::WithoutASystem => on_a_thread(Box::new(probe)),
        Thread::OfASystem => on_a_thread(Box::new(move || {
            on_a_system(DefaultRuntime, Box::pin(async move { probe() }));
        })),
        Thread::OfARequestRuntime => on_a_thread(Box::new(move || {
            on_a_system(
                RequestRuntime::new(DefaultRuntime),
                Box::pin(async move { probe() }),
            );
        })),
        Thread::OfASystemWithAScopeOpenedByHand => on_a_thread(Box::new(move || {
            on_a_system(
                DefaultRuntime,
                Box::pin(async move {
                    let _scope = RequestScope::new();
                    probe();
                }),
            );
        })),
    }
    seen_rx.recv_timeout(DEADLINE).unwrap()
}

/// The thread on which `ensure_scope` runs.
#[derive(Clone, Copy, Debug)]
enum Thread {
    WithoutASystem,
    OfASystem,
    OfARequestRuntime,
    OfASystemWithAScopeOpenedByHand,
}

/// What the adapter does on the thread of a System after the last handle of
/// a request of its scope was dropped on another thread.
#[derive(Clone, Copy, Debug)]
enum Next {
    /// Nothing; the thread yields to its runtime.
    Nothing,
    /// It finds the scope of the thread again, as when it answers another
    /// request there.
    FindsTheScope,
}

/// The entries left in the scope of the adapter on the thread of a System
/// after the last handle of a request registered there is dropped on
/// another thread and the adapter does `next`.
fn entries_after_a_drop_elsewhere(next: Next) -> usize {
    let (left, left_rx) = std::sync::mpsc::channel();
    on_a_thread(Box::new(move || {
        on_a_system(
            ntex::rt::DefaultRuntime,
            Box::pin(async move {
                let scope = executor_scope().unwrap();
                let request =
                    Request::try_new(&ntex::web::test::TestRequest::get().to_http_request())
                        .unwrap();
                let entries = || registry(scope).unwrap().entries.borrow().len();
                assert_eq!(entries(), 1, "the request is registered in the scope");
                on_a_thread(Box::new(move || drop(request)));
                yield_once().await;
                if let Next::FindsTheScope = next {
                    ensure_scope();
                }
                let _ = left.send(entries());
            }),
        );
    }));
    left_rx.recv_timeout(DEADLINE).unwrap()
}

/// The scope open on a thread under a later System when static work starts
/// there.
#[derive(Clone, Copy, Debug)]
enum Above {
    /// None.
    Nothing,
    /// The scope of the `RequestRuntime` of that System.
    TheScopeOfRequestRuntime,
    /// A scope opened by hand in the root future of that System.
    AScopeOpenedByHand,
}

/// Whether the static work started under a later System on a thread, with
/// the scope that `above` names open, belongs to the scope that the adapter
/// opened there after the `block_on` of an earlier System on the thread
/// unwound.
fn static_work_owned_by_an_earlier_system(above: Above) -> bool {
    use ntex::rt::DefaultRuntime;
    let (seen, seen_rx) = std::sync::mpsc::channel();
    on_a_thread(Box::new(move || {
        let (earlier, earlier_rx) = std::sync::mpsc::channel();
        after_a_system_unwound(Box::new(move || {
            let _ = earlier.send(executor_scope().unwrap());
            ready()
        }));
        let earlier = earlier_rx.recv().unwrap();
        let probe: Run = Box::pin(async move {
            let _scope = matches!(above, Above::AScopeOpenedByHand).then(RequestScope::new);
            let _ = seen.send(executor_scope().ok() == Some(earlier));
        });
        match above {
            Above::Nothing | Above::AScopeOpenedByHand => on_a_system(DefaultRuntime, probe),
            Above::TheScopeOfRequestRuntime => {
                on_a_system(RequestRuntime::new(DefaultRuntime), probe);
            }
        }
    }));
    seen_rx.recv_timeout(DEADLINE).unwrap()
}

/// What `Request::try_new` gives under a later System on a thread where the
/// adapter opened a scope after the `block_on` of an earlier System
/// unwound, before the adapter opens or finds a scope under that System.
fn request_created_under_a_later_system() -> Result<(), RequestAccessError> {
    let (created, created_rx) = std::sync::mpsc::channel();
    on_a_thread(Box::new(move || {
        after_a_system_unwound(Box::new(|| {
            ensure_scope();
            ready()
        }));
        on_a_system(
            ntex::rt::DefaultRuntime,
            Box::pin(async move {
                let native = ntex::web::test::TestRequest::get().to_http_request();
                let _ = created.send(Request::try_new(&native).map(drop));
            }),
        );
    }));
    created_rx.recv_timeout(DEADLINE).unwrap()
}

/// How code of the application reaches the scope of its thread.
#[derive(Clone, Copy, Debug)]
enum Reach {
    /// It registers a value in the current scope, as `Request::try_new` does.
    TheCurrentScope,
    /// It creates a value of the adapter, which opens a scope when none is.
    AValueOfTheAdapter,
    /// It starts static work.
    StaticWork,
}

/// What a thread did with ntex before it ended.
#[derive(Clone, Copy, Debug)]
enum Before {
    /// It ran no System.
    NoSystem,
    /// The adapter opened its scope after the `block_on` of a System unwound.
    AScopeOpenedAfterItsSystemUnwound,
    /// It read the ntex storage before it ran a System, then as the variant
    /// above, so it destroys the arbiter of ntex before that storage.
    TheStorageReadThenAScopeOpenedAfterItsSystemUnwound,
}

/// What the adapter answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Registered,
    Refused(RequestAccessError),
    Panicked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WhileDestroyed {
    /// Whether the thread-local values of ntex were gone then.
    ntex_gone: bool,
    answer: Answer,
    /// The panics that began after the job of the thread returned, before
    /// the reach.
    panics_before_the_reach: usize,
    /// The panics that began as it reached the scope.
    panics_in_the_reach: usize,
}

/// Reaches the scope of its thread as `reach` says while it is destroyed,
/// and sends what it saw; the panics of its thread after its job returned
/// print nothing.
struct ReachesAsItDrops {
    reach: Reach,
    /// The panics begun when the job of its thread returned.
    prepared: usize,
    sent: std::sync::mpsc::Sender<WhileDestroyed>,
}

impl Drop for ReachesAsItDrops {
    fn drop(&mut self) {
        use crate::tests::support::panics;
        let panics_before_the_reach = panics::begun() - self.prepared;
        let reach = self.reach;
        let (answer, panics_in_the_reach) = panics::quiet(|| {
            let begun = panics::begun();
            let answer = match std::panic::catch_unwind(move || match reach {
                Reach::TheCurrentScope => Affine::try_new_in(None, 0u8).map(drop),
                Reach::AValueOfTheAdapter => Affine::try_new(0u8).map(drop),
                Reach::StaticWork => executor_scope().map(drop),
            }) {
                Ok(Ok(())) => Answer::Registered,
                Ok(Err(error)) => Answer::Refused(error),
                Err(_) => Answer::Panicked,
            };
            (answer, panics::begun() - begun)
        });
        let ntex_gone =
            panics::quiet(|| std::panic::catch_unwind(ntex::rt::System::try_current).is_err());
        let _ = self.sent.send(WhileDestroyed {
            ntex_gone,
            answer,
            panics_before_the_reach,
            panics_in_the_reach,
        });
    }
}

thread_local! {
    static REACHES: RefCell<Option<ReachesAsItDrops>> = const { RefCell::new(None) };
}

/// What [`ReachesAsItDrops`] sends on a new thread that did what `before`
/// says, from a thread-local value destroyed after those of ntex and before
/// those of the adapter.
fn reached_while_destroyed(before: Before, reach: Reach) -> WhileDestroyed {
    use crate::tests::support::panics;
    let (sent, received) = std::sync::mpsc::channel();
    on_a_thread(Box::new(move || {
        let _ = panics::begun();
        // Touches the thread-local values of the adapter, and not those of
        // ntex, so that the adapter's are destroyed last.
        let _ = Affine::try_new_in(None, 0u8).map(drop);
        LAZY.with(|_| ());
        REACHES.with(|reaches| {
            *reaches.borrow_mut() = Some(ReachesAsItDrops {
                reach,
                prepared: 0,
                sent,
            });
        });
        let opened_after_its_system_unwound = || {
            after_a_system_unwound(Box::new(|| {
                ensure_scope();
                ready()
            }));
        };
        match before {
            Before::NoSystem => drop(ntex::rt::System::try_current()),
            Before::AScopeOpenedAfterItsSystemUnwound => opened_after_its_system_unwound(),
            Before::TheStorageReadThenAScopeOpenedAfterItsSystemUnwound => {
                let _ = ntex::rt::get_item::<u8>();
                opened_after_its_system_unwound();
            }
        }
        panics::quiet_until_the_thread_ends();
        let prepared = panics::begun();
        REACHES.with(|reaches| {
            if let Some(reaches) = reaches.borrow_mut().as_mut() {
                reaches.prepared = prepared;
            }
        });
    }));
    received.recv_timeout(DEADLINE).unwrap()
}

/// What [`reached_while_destroyed`] sends after `before` for `reach`: the
/// scope that the adapter opened is still open, and without a System there
/// is none. A panic begins only where the adapter has no scope and reads
/// the destroyed System to open one, which `System::try_current` of ntex-rt
/// 4.9 answers with a panic that the adapter catches.
fn due_while_destroyed(before: Before, reach: Reach) -> WhileDestroyed {
    let refused = |panics_in_the_reach| WhileDestroyed {
        ntex_gone: true,
        answer: Answer::Refused(RequestAccessError::MissingScope),
        panics_before_the_reach: 0,
        panics_in_the_reach,
    };
    match (before, reach) {
        (Before::NoSystem, Reach::TheCurrentScope) => refused(0),
        (Before::NoSystem, Reach::AValueOfTheAdapter | Reach::StaticWork) => refused(1),
        (
            Before::AScopeOpenedAfterItsSystemUnwound
            | Before::TheStorageReadThenAScopeOpenedAfterItsSystemUnwound,
            Reach::TheCurrentScope | Reach::AValueOfTheAdapter | Reach::StaticWork,
        ) => WhileDestroyed {
            ntex_gone: true,
            answer: Answer::Registered,
            panics_before_the_reach: 0,
            panics_in_the_reach: 0,
        },
    }
}

/// The first [`Before`] and [`Reach`] at which [`reached_while_destroyed`]
/// departs from [`due_while_destroyed`], with both; `None` when none
/// departs.
fn departure_while_destroyed() -> Option<String> {
    for before in [
        Before::AScopeOpenedAfterItsSystemUnwound,
        Before::TheStorageReadThenAScopeOpenedAfterItsSystemUnwound,
        Before::NoSystem,
    ] {
        for reach in [
            Reach::TheCurrentScope,
            Reach::AValueOfTheAdapter,
            Reach::StaticWork,
        ] {
            let seen = reached_while_destroyed(before, reach);
            let due = due_while_destroyed(before, reach);
            if seen != due {
                return Some(format!("{before:?}, {reach:?}: {seen:?}, not {due:?}"));
            }
        }
    }
    None
}

/// The events of [`lives_when`] for a scope of a thread of a System that
/// ends as `end` says and whose life is held as `holder` says: the scope
/// closes once, as [`ScopeEnd::Unwound`] when the runner of the thread
/// returned a panic or unwound and as [`ScopeEnd::Returned`] otherwise,
/// with [`Teardown::Destroy`].
fn close_of(end: ThreadEnd, holder: Holder) -> Vec<Event> {
    let how = match end {
        ThreadEnd::OfTheSystem(SystemEnd::BlockOnReturns | SystemEnd::RunStopped)
        | ThreadEnd::OfAWorker(WorkerEnd::Stopped | WorkerEnd::SystemStopped) => ScopeEnd::Returned,
        ThreadEnd::OfTheSystem(SystemEnd::RootFuturePanics | SystemEnd::Runner(_))
        | ThreadEnd::OfAWorker(WorkerEnd::Runner(_)) => ScopeEnd::Unwound,
        ThreadEnd::OfAWorker(WorkerEnd::TaskPanics) => match backend() {
            // A panic of a task leaves the neon runtime, whose runner
            // returns it.
            Backend::Neon => ScopeEnd::Unwound,
            // Tokio keeps the panic of a task in the task; the worker runs
            // until it is stopped.
            Backend::Tokio => ScopeEnd::Returned,
        },
    };
    let told = Event::Told(how, Teardown::Destroy);
    match holder {
        Holder::AHandleNeverDropped => vec![
            Event::Hook {
                life: 1,
                request_readable: true,
                spawn_refused: Some(true),
            },
            told,
            Event::NativeDestroyed,
        ],
        Holder::ATaskOfServerSpawnThatWaits => vec![
            Event::Hook {
                life: 1,
                request_readable: true,
                spawn_refused: None,
            },
            told,
            Event::NativeDestroyed,
        ],
        Holder::HandleDroppedAsTheScopeCloses => vec![
            Event::HookEnded { life: 1 },
            Event::HolderTold,
            Event::HandleDropped,
            told,
            Event::NativeDestroyed,
        ],
    }
}

/// The first end of a thread of `side` and [`Holder`] at which the events
/// of [`lives_when`] for the scope that `opener` opens there, on a thread of
/// that System that holds what `left` says when it starts, depart from
/// [`close_of`], with both lists; `None` when none departs.
fn departure_from_close_of(opener: Opener, side: Side, left: Left) -> Option<String> {
    for end in ends_on(side) {
        let closing = match left {
            Left::Nothing => Closing::OfAThreadOfASystem(opener, end),
            Left::AScopeOfAnEarlierSystem => Closing::OfAThreadOfALaterSystem(opener, end),
        };
        for holder in HOLDERS {
            let events = lives_when(closing, holder);
            let due = close_of(end, holder);
            if events != due {
                return Some(format!("{end:?}, {holder:?}: {events:?}, not {due:?}"));
            }
        }
    }
    None
}

/// Sends [`Event::NativeDestroyed`] when it is destroyed, then unwinds with
/// its text as the payload, without the panic hook.
struct PanicsAsItDrops {
    sent: std::sync::mpsc::Sender<Event>,
    text: String,
}

impl Drop for PanicsAsItDrops {
    fn drop(&mut self) {
        let _ = self.sent.send(Event::NativeDestroyed);
        std::panic::resume_unwind(Box::new(std::mem::take(&mut self.text)));
    }
}

/// Registers in the scope of `executor_scope` on this thread two requests
/// whose native requests each hold a [`PanicsAsItDrops`] with `text` and
/// whose handles are never dropped, binds to that scope a value that sends
/// [`Event::Told`], and registers on the arbiter of the thread an `on_stop`
/// callback that sends [`Event::ArbiterStopped`].
fn panics_as_they_drop(sent: std::sync::mpsc::Sender<Event>, text: String) -> Run {
    let scope = executor_scope().unwrap();
    for _ in 0..2 {
        let native = ntex::web::test::TestRequest::get().to_http_request();
        native.extensions_mut().insert(PanicsAsItDrops {
            sent: sent.clone(),
            text: text.clone(),
        });
        let (request, _) = Request::try_new_in(Some(scope), &native).unwrap();
        std::mem::forget(request);
    }
    let tells = Arc::new(Tells(Mutex::new(sent.clone())));
    bind_to_scope(scope, Arc::downgrade(&tells) as SyncWeak<dyn ScopeBound>).unwrap();
    std::mem::forget(tells);
    let _ = ntex::rt::Arbiter::current().on_stop(move || {
        let _ = sent.send(Event::ArbiterStopped);
    });
    ready()
}

/// What a close of a scope does that [`panics_as_they_drop`] set up: how
/// often the bound value was told, how many native requests were destroyed
/// by the run of the `on_stop` callback, and the reports of their panics.
type PanicsSeen = (usize, usize, Vec<crate::owner::Boundary>);

/// The first end of a thread of `side` at which the close of the scope that
/// the adapter opens there, set up by [`panics_as_they_drop`], departs from
/// one told value, two destroyed native requests and two reports at
/// [`crate::owner::Boundary::Destructor`], with what it did; `None` when
/// none departs. A panic that leaves an `on_stop` callback after the runner
/// returned a panic aborts the process.
fn departure_of_panicking_destructors(side: Side) -> Option<String> {
    for end in ends_on(side) {
        let text = format!("a native request panics as the scope destroys it: {end:?}");
        let (sent, received) = std::sync::mpsc::channel();
        let given = text.clone();
        closes(
            Closing::OfAThreadOfASystem(Opener::TheAdapter, end),
            Box::new(move || panics_as_they_drop(sent, given)),
        );
        let mut events = Vec::new();
        while !events.contains(&Event::ArbiterStopped) {
            match received.recv_timeout(DEADLINE) {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        let count = |of: fn(&Event) -> bool| events.iter().filter(|event| of(event)).count();
        let seen: PanicsSeen = (
            count(|event| matches!(event, Event::Told(..))),
            count(|event| *event == Event::NativeDestroyed),
            crate::owner::journal::reports_of(&text),
        );
        let due: PanicsSeen = (1, 2, vec![crate::owner::Boundary::Destructor; 2]);
        if seen != due {
            return Some(format!("{end:?}: {seen:?}, not {due:?}"));
        }
    }
    None
}

/// Returns `Pending` once, waking its task first.
async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

/// The constructor of a life of the adapter that a specification calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Born {
    /// `Life::rendering`, whose render is polled once in `Life::work`.
    Rendering,
    /// `Life::root` with `Tasks::Run`.
    Root,
    /// `Life::root` with `Tasks::Park`.
    RootThatKeepsItsTasks,
    /// `Life::over` an Owner on which an `on_cleanup` hook is registered.
    Over,
}

/// What the first work of a life gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Work {
    /// It was ready with its output.
    Done,
    /// It waits.
    Waits,
    /// It returned the cause without running.
    Refused(crate::owner::Stopped),
}

/// What became of a life that one of [`Born`] created, as [`newborn`] sees
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Newborn {
    /// The call of `Life::enter` of its work, or, for [`Born::Rendering`],
    /// the first poll of `Life::work` of its render.
    work: Work,
    /// How many times the application code given to it ran: the work, or
    /// the `app_fn` of the render.
    ran: usize,
    /// How many `on_cleanup` hooks of its root Owner ran by the return of
    /// its constructor, and in all once its handle was dropped. The work and
    /// the `app_fn` register one each; for [`Born::Over`], one more is
    /// registered on the Owner before the constructor.
    cleanups: (usize, usize),
}

/// The stream of a render that is ready at once and empty.
fn rendered_at_once(
    _: (),
    _: leptos_integration_utils::BoxedFnOnce<leptos_integration_utils::PinnedStream<String>>,
    _: bool,
) -> leptos_integration_utils::PinnedFuture<leptos_integration_utils::PinnedStream<String>> {
    Box::pin(async {
        Box::pin(futures::stream::empty()) as leptos_integration_utils::PinnedStream<String>
    })
}

/// Creates a life with `born` in `scope`, runs its first work, drops its
/// handle, and says what became of it.
fn newborn(scope: ScopeOfLives, born: Born) -> Newborn {
    use crate::owner::{Life, Tasks};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let ran = Arc::new(AtomicUsize::new(0));
    let cleanups = Arc::new(AtomicUsize::new(0));
    let work = {
        let ran = ran.clone();
        let cleanups = cleanups.clone();
        move || {
            ran.fetch_add(1, SeqCst);
            leptos::prelude::on_cleanup(move || {
                cleanups.fetch_add(1, SeqCst);
            });
        }
    };
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let (life, by_return, work) = match born {
        Born::Rendering => {
            let (life, render, _) =
                Life::rendering(work, || {}, rendered_at_once, false, Some(scope));
            let by_return = cleanups.load(SeqCst);
            let mut render = life.work(render);
            let work = match Pin::new(&mut render).poll(&mut cx) {
                Poll::Ready(Ok(_)) => Work::Done,
                Poll::Ready(Err(cause)) => Work::Refused(cause),
                Poll::Pending => Work::Waits,
            };
            drop(render);
            (life, by_return, work)
        }
        Born::Root | Born::RootThatKeepsItsTasks | Born::Over => {
            let life = match born {
                Born::Root => Life::root(Tasks::Run, None, Some(scope)),
                Born::RootThatKeepsItsTasks => Life::root(Tasks::Park, None, Some(scope)),
                _ => {
                    let owner = leptos::reactive::owner::Owner::new_root(None);
                    let hook = cleanups.clone();
                    owner.with(|| {
                        leptos::prelude::on_cleanup(move || {
                            hook.fetch_add(1, SeqCst);
                        });
                    });
                    Life::over(owner, Some(scope))
                }
            };
            let by_return = cleanups.load(SeqCst);
            let work = match life.enter(work) {
                Ok(()) => Work::Done,
                Err(cause) => Work::Refused(cause),
            };
            (life, by_return, work)
        }
    };
    drop(life);
    Newborn {
        work,
        ran: ran.load(SeqCst),
        cleanups: (by_return, cleanups.load(SeqCst)),
    }
}

/// What became of a life that `born` created in a request scope opened by
/// hand on this thread that, before the constructor was called, stayed open
/// for `None` and closed with the teardown of `Some`: by its drop for
/// [`Teardown::Destroy`], and by [`close`] with [`Teardown::Forget`] for
/// that teardown.
fn created_in(closed: Option<Teardown>, born: Born) -> Newborn {
    let scope = RequestScope::new();
    let lives = scope.lives();
    let open = match closed {
        None => Some(scope),
        Some(Teardown::Destroy) => {
            drop(scope);
            None
        }
        Some(Teardown::Forget) => {
            crate::owner::contained(close(&scope.registry, ScopeEnd::Returned, Teardown::Forget));
            std::mem::forget(scope);
            None
        }
    };
    let newborn = newborn(lives, born);
    drop(open);
    newborn
}

/// Where application code of a life of a closing scope runs while the
/// close ends that life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reentry {
    /// An `on_cleanup` hook of its root Owner.
    Hook,
    /// The destructor of a context value of its root Owner.
    ContextValue,
    /// The destructor of a value that a task that the life keeps, with
    /// `Tasks::Park`, holds.
    KeptTask,
    /// The destructor of the value of a `Life::work` of the life that a
    /// task that the life keeps holds.
    ValueOfAKeptTask,
}

/// A life created where [`Reentry`] says with [`Born`], with what became of
/// it, or the error of the registration of its request.
type Reborn = (Reentry, Born, Result<Newborn, RequestAccessError>);

/// Registers a request in `scope` and creates a life with `born` in the
/// scope of that registration, as a handler of the adapter does, and sends
/// what became of it.
struct CreatesALife {
    scope: ScopeId,
    at: Reentry,
    born: Born,
    sent: std::sync::mpsc::Sender<Reborn>,
}

impl CreatesALife {
    fn create(&self) {
        let native = ntex::web::test::TestRequest::get().to_http_request();
        let created = Request::try_new_in(Some(self.scope), &native)
            .map(|(_request, lives)| newborn(lives, self.born));
        let _ = self.sent.send((self.at, self.born, created));
    }
}

/// Does what [`CreatesALife`] does when it is destroyed.
struct CreatesALifeAsItDrops(CreatesALife);

impl Drop for CreatesALifeAsItDrops {
    fn drop(&mut self) {
        self.0.create();
    }
}

/// The constructors of the lives that [`created_while_closing`] creates at
/// each [`Reentry`].
const BORN_WHILE_CLOSING: [Born; 3] = [Born::Rendering, Born::Root, Born::Over];

/// Creates in the scope of `executor_scope` on this thread, for each
/// [`Reentry`] and each of [`BORN_WHILE_CLOSING`], a life of the adapter
/// whose request is registered there and whose handle is never dropped, and
/// in it the application code that [`Reentry`] names, which does what
/// [`CreatesALife`] does with that pair.
fn reentering(sent: std::sync::mpsc::Sender<Reborn>) -> Run {
    use crate::owner::{Life, Tasks};
    let scope = executor_scope().unwrap();
    for at in [
        Reentry::Hook,
        Reentry::ContextValue,
        Reentry::KeptTask,
        Reentry::ValueOfAKeptTask,
    ] {
        for born in BORN_WHILE_CLOSING {
            let native = ntex::web::test::TestRequest::get().to_http_request();
            let (_request, lives) = Request::try_new_in(Some(scope), &native).unwrap();
            let creates = CreatesALife {
                scope,
                at,
                born,
                sent: sent.clone(),
            };
            let life = match at {
                Reentry::Hook => {
                    let life = Life::root(Tasks::Run, None, Some(lives));
                    life.enter(move || leptos::prelude::on_cleanup(move || creates.create()))
                        .unwrap();
                    life
                }
                Reentry::ContextValue => {
                    let life = Life::root(Tasks::Run, None, Some(lives));
                    let value = CreatesALifeAsItDrops(creates);
                    life.enter(move || leptos::prelude::provide_context(Arc::new(value)))
                        .unwrap();
                    life
                }
                Reentry::KeptTask => {
                    let life = Life::root(Tasks::Park, None, Some(lives));
                    let value = CreatesALifeAsItDrops(creates);
                    crate::owner::spawn(
                        Box::pin(async move {
                            drop(value);
                        }),
                        Some(life.place()),
                    )
                    .unwrap();
                    life
                }
                Reentry::ValueOfAKeptTask => {
                    let life = Life::root(Tasks::Park, None, Some(lives));
                    let value = CreatesALifeAsItDrops(creates);
                    let held = life.work(async move {
                        drop(value);
                    });
                    crate::owner::spawn(
                        Box::pin(async move {
                            let _ = held.await;
                        }),
                        Some(life.place()),
                    )
                    .unwrap();
                    life
                }
            };
            std::mem::forget(life);
        }
    }
    ready()
}

/// The lives that application code of the lives of the scope that `closing`
/// closes creates in that scope while the close ends them, as
/// [`reentering`] sets them up, in the order of [`Reentry`] and [`Born`].
fn created_while_closing(closing: Closing) -> Vec<Reborn> {
    let (sent, received) = std::sync::mpsc::channel();
    closes(closing, Box::new(move || reentering(sent)));
    let mut created = Vec::new();
    while created.len() < 4 * BORN_WHILE_CLOSING.len() {
        match received.recv_timeout(DEADLINE) {
            Ok(reborn) => created.push(reborn),
            Err(_) => break,
        }
    }
    created.sort_by_key(|(at, born, _)| (*at, *born));
    created
}

/// What [`newborn`] sees of a life that its constructor ended for the
/// close of its scope: its work refused, nothing of it run.
const ENDED: Newborn = Newborn {
    work: Work::Refused(crate::owner::Stopped::ScopeClosed),
    ran: 0,
    cleanups: (0, 0),
};

/// What [`newborn`] sees of a life of [`Born::Over`] that its constructor
/// ended for the close of its scope: its work refused, the hook registered
/// on its Owner before the constructor run by its return.
const OVER_ENDED: Newborn = Newborn {
    work: Work::Refused(crate::owner::Stopped::ScopeClosed),
    ran: 0,
    cleanups: (1, 1),
};

/// [`created_while_closing`] when each of its lives is ended at its birth.
const EACH_ENDED: [Reborn; 12] = [
    (Reentry::Hook, Born::Rendering, Ok(ENDED)),
    (Reentry::Hook, Born::Root, Ok(ENDED)),
    (Reentry::Hook, Born::Over, Ok(OVER_ENDED)),
    (Reentry::ContextValue, Born::Rendering, Ok(ENDED)),
    (Reentry::ContextValue, Born::Root, Ok(ENDED)),
    (Reentry::ContextValue, Born::Over, Ok(OVER_ENDED)),
    (Reentry::KeptTask, Born::Rendering, Ok(ENDED)),
    (Reentry::KeptTask, Born::Root, Ok(ENDED)),
    (Reentry::KeptTask, Born::Over, Ok(OVER_ENDED)),
    (Reentry::ValueOfAKeptTask, Born::Rendering, Ok(ENDED)),
    (Reentry::ValueOfAKeptTask, Born::Root, Ok(ENDED)),
    (Reentry::ValueOfAKeptTask, Born::Over, Ok(OVER_ENDED)),
];

/// Binds a value to a scope that has closed.
fn bound_to_a_closed_scope() -> Result<(), RequestAccessError> {
    let scope = RequestScope::new();
    let id = scope.registry.id;
    drop(scope);
    bind_to_scope(id, weak(&Recorder::new(false)))
}

/// The key from which a scope searches the key of the next registration.
#[derive(Clone, Copy, Debug)]
enum NextKey {
    /// The key of the first registration of a new scope.
    First,
    /// `usize::MAX`.
    Last,
}

/// The requests that hold keys of a scope, from its next key on, when a
/// request registers there.
#[derive(Clone, Copy, Debug)]
enum Held {
    Nothing,
    /// A live request at the next key.
    ALiveRequest,
    /// A request at the next key whose handle was dropped on another
    /// thread, which the scope has not collected.
    ARequestDroppedElsewhere,
    /// A live request at the next key and, at the key after it, a request
    /// dropped on another thread.
    ALiveRequestThenOneDroppedElsewhere,
}

/// Why a request gave no path.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Failure {
    /// Its registration panicked.
    Panicked,
    /// Its registration or its read returned this error.
    Refused(RequestAccessError),
}

/// Registers a request for `path` in the scope current on this thread, a
/// panic of the registration caught as [`Failure::Panicked`] without output.
fn registered(path: &str) -> Result<Request, Failure> {
    let native = ntex::web::test::TestRequest::with_uri(path).to_http_request();
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Request::try_new(&native)))
    })
    .map_err(|_| Failure::Panicked)?
    .map_err(Failure::Refused)
}

/// The path that `request` reads.
fn path_of(request: &Result<Request, Failure>) -> Result<String, Failure> {
    request
        .as_ref()
        .map_err(|failure| *failure)?
        .with(|native| native.path().to_owned())
        .map_err(Failure::Refused)
}

/// What the requests of a scope read after the request `/b` registered there.
#[derive(Debug, PartialEq)]
struct AfterARegistration {
    /// What `/b` reads.
    registered: Result<String, Failure>,
    /// What the live request `/a` that the scope held reads; `None` without
    /// one.
    held: Option<Result<String, Failure>>,
    /// What `/b` reads after `/a` was dropped on this thread; `None` without
    /// `/a`.
    after_the_held_request_dropped: Option<Result<String, Failure>>,
    /// What the request `/c` registered after it reads.
    next: Result<String, Failure>,
    /// What `RequestScope::collect` reclaims after `/c` registered.
    collected: usize,
}

/// What the requests of a new scope whose next key is `next` read after
/// `/b` registered while the scope held `held`.
fn after_a_registration(next: NextKey, held: Held) -> AfterARegistration {
    let scope = RequestScope::new();
    if let NextKey::Last = next {
        scope.registry.next.set(usize::MAX);
    }
    let start = scope.registry.next.get();
    let live = matches!(
        held,
        Held::ALiveRequest | Held::ALiveRequestThenOneDroppedElsewhere
    )
    .then(|| registered("/a"));
    let elsewhere = matches!(
        held,
        Held::ARequestDroppedElsewhere | Held::ALiveRequestThenOneDroppedElsewhere
    )
    .then(|| registered("/z"));
    if let Some(Ok(dropped)) = elsewhere {
        on_a_thread(Box::new(move || drop(dropped)));
    }
    scope.registry.next.set(start);
    let request = registered("/b");
    let read = path_of(&request);
    let held = live.as_ref().map(path_of);
    let after_the_held_request_dropped = live.map(|live| {
        drop(live);
        path_of(&request)
    });
    let next = path_of(&registered("/c"));
    AfterARegistration {
        registered: read,
        held,
        after_the_held_request_dropped,
        next,
        collected: scope.collect(),
    }
}

/// How many scopes the process has opened before a scope opens.
#[derive(Clone, Copy, Debug)]
enum Openings {
    /// As many as the process has opened so far.
    SoFar,
    /// At least `2^32`, more than an identity of 32 bits counts.
    MoreThanThirtyTwoBitsCount,
}

/// Opens a scope on this thread, a panic of the opening caught as
/// [`Failure::Panicked`] without output.
fn opened() -> Result<RequestScope, Failure> {
    crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(RequestScope::new))
    })
    .map_err(|_| Failure::Panicked)
}

/// What a scope opened inside another, in which `/a` is registered, does.
#[derive(Debug, PartialEq)]
struct AfterAnOpening {
    /// Whether the scope opened.
    opened: Result<(), Failure>,
    /// Whether its identity differs from that of the other scope.
    told_apart: Result<bool, Failure>,
    /// What `/b`, registered in it, reads while it is open.
    registered: Result<String, Failure>,
    /// What `/b` reads after the scope closed.
    after_it_closed: Result<String, Failure>,
    /// What `/a` reads after the scope closed.
    held: Result<String, Failure>,
}

/// What a scope opened inside another does after the process made
/// `openings`.
fn opened_after(openings: Openings) -> AfterAnOpening {
    let other = opened();
    let held = registered("/a");
    if let Openings::MoreThanThirtyTwoBitsCount = openings {
        // Only forward: the leaves of this binary share the counter.
        NEXT_SCOPE.fetch_max(1_u64 << 32, Ordering::Relaxed);
    }
    let scope = opened();
    let told_apart = match (&other, &scope) {
        (Ok(other), Ok(scope)) => Ok(other.id() != scope.id()),
        (Err(failure), _) | (_, Err(failure)) => Err(*failure),
    };
    let request = match &scope {
        Ok(_) => registered("/b"),
        Err(failure) => Err(*failure),
    };
    let registered = path_of(&request);
    let opened = scope.map(drop);
    AfterAnOpening {
        opened,
        told_apart,
        registered,
        after_it_closed: path_of(&request),
        held: path_of(&held),
    }
}

lets_expect! {
    expect(executor_scope_among(scopes)) as the_executor_scope {
        let scopes = Scopes::One;
        to is_the_open_scope { equal(Ok("outer")) }
        when no_scope_is_open {
            let scopes = Scopes::None;
            to is_missing { equal(Err(RequestAccessError::MissingScope)) }
        }
        when a_scope_is_open_inside_another {
            let scopes = Scopes::Nested;
            to is_the_outer_scope { equal(Ok("outer")) }
            when the_outer_scope_closed_first {
                let scopes = Scopes::NestedWhoseOuterClosed;
                to is_the_scope_still_open { equal(Ok("inner")) }
            }
        }
    }

    expect(told_when_the_scope_closes(binding)) as a_value_bound_to_a_scope {
        let binding = Binding::Once;
        to is_told_once_with_its_scope { equal(Told { times: 1, named_its_scope: true, panicked: false }) }
        when it_is_bound_twice {
            let binding = Binding::Twice;
            to is_told_once_with_its_scope { equal(Told { times: 1, named_its_scope: true, panicked: false }) }
        }
        when it_is_bound_to_a_nested_scope {
            let binding = Binding::ToANestedScope;
            to is_not_told_while_its_scope_stays_open { equal(Told { times: 0, named_its_scope: true, panicked: false }) }
        }
        when it_is_bound_after_a_value_that_panics {
            let binding = Binding::AfterAPanickingValue;
            to is_still_told_and_the_panic_leaves_the_close { equal(Told { times: 1, named_its_scope: true, panicked: true }) }
        }
    }

    expect(told(closing)) as a_value_bound_to_a_closing_scope {
        let closing = Closing::Dropped;
        to is_told_its_thread_returned_and_its_values_destroyed { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
        when the_scope_is_dropped_while_its_thread_unwinds {
            let closing = Closing::DroppedWhileUnwinding;
            to is_told_its_thread_unwound_and_its_values_destroyed { equal(vec![(ScopeEnd::Unwound, Teardown::Destroy)]) }
        }
        when it_is_a_scope_opened_by_hand_on_a_system_without_request_runtime {
            let closing = Closing::DroppedOnASystem;
            to is_told_once_by_that_scope { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
        }
        when it_is_the_scope_the_adapter_opens_after_the_system_of_its_thread_unwound {
            let closing = Closing::OpenedAfterItsSystemUnwound;
            to is_told_its_thread_unwound_and_its_values_left { equal(vec![(ScopeEnd::Unwound, Teardown::Forget)]) }
            when a_later_system_starts_on_that_thread {
                let closing = Closing::LeftForALaterSystem;
                to is_told_its_thread_unwound_and_its_values_destroyed { equal(vec![(ScopeEnd::Unwound, Teardown::Destroy)]) }
            }
        }
    }

    expect(lives_when(closing, holder)) as a_life_of_a_closing_scope {
        let closing = Closing::Dropped;
        let holder = Holder::AHandleNeverDropped;
        to is_ended_first_with_its_request_readable_and_tasks_refused { equal(vec![Event::Hook { life: 1, request_readable: true, spawn_refused: Some(true) }, Event::Told(ScopeEnd::Returned, Teardown::Destroy), Event::NativeDestroyed]) }
        when it_is_held_by_a_handle_dropped_as_the_scope_closes {
            let holder = Holder::HandleDroppedAsTheScopeCloses;
            to is_ended_once_before_the_holder_of_that_handle_is_told_of_the_close { equal(vec![Event::HookEnded { life: 1 }, Event::HolderTold, Event::HandleDropped, Event::Told(ScopeEnd::Returned, Teardown::Destroy), Event::NativeDestroyed]) }
        }
        when the_scope_is_dropped_while_its_thread_unwinds {
            let closing = Closing::DroppedWhileUnwinding;
            to is_ended_first_with_its_request_readable_and_tasks_refused { equal(vec![Event::Hook { life: 1, request_readable: true, spawn_refused: Some(true) }, Event::Told(ScopeEnd::Unwound, Teardown::Destroy), Event::NativeDestroyed]) }
        }
        when it_is_a_scope_opened_by_hand_on_a_system_without_request_runtime {
            let closing = Closing::DroppedOnASystem;
            to is_ended_first_with_its_request_readable_and_tasks_refused { equal(vec![Event::Hook { life: 1, request_readable: true, spawn_refused: Some(true) }, Event::Told(ScopeEnd::Returned, Teardown::Destroy), Event::NativeDestroyed]) }
            when it_is_held_by_a_task_of_server_spawn_that_waits {
                let holder = Holder::ATaskOfServerSpawnThatWaits;
                to is_ended_first_with_its_request_readable { equal(vec![Event::Hook { life: 1, request_readable: true, spawn_refused: None }, Event::Told(ScopeEnd::Returned, Teardown::Destroy), Event::NativeDestroyed]) }
            }
        }
        // A task of `Server::spawn` needs the runtime that the thread no
        // longer runs when the adapter opens this scope.
        when it_is_the_scope_the_adapter_opens_after_the_system_of_its_thread_unwound {
            let closing = Closing::OpenedAfterItsSystemUnwound;
            to is_left_with_the_native_requests { equal(vec![Event::Told(ScopeEnd::Unwound, Teardown::Forget)]) }
            when it_is_held_by_a_handle_dropped_as_the_scope_closes {
                let holder = Holder::HandleDroppedAsTheScopeCloses;
                to is_left_also_when_that_handle_drops { equal(vec![Event::HolderTold, Event::HandleDropped, Event::Told(ScopeEnd::Unwound, Teardown::Forget)]) }
            }
            when a_later_system_starts_on_that_thread {
                let closing = Closing::LeftForALaterSystem;
                to is_ended_first_with_its_request_readable_and_tasks_refused { equal(vec![Event::Hook { life: 1, request_readable: true, spawn_refused: Some(true) }, Event::Told(ScopeEnd::Unwound, Teardown::Destroy), Event::NativeDestroyed]) }
                when it_is_held_by_a_handle_dropped_as_the_scope_closes {
                    let holder = Holder::HandleDroppedAsTheScopeCloses;
                    to is_ended_once_before_the_holder_of_that_handle_is_told_of_the_close { equal(vec![Event::HookEnded { life: 1 }, Event::HolderTold, Event::HandleDropped, Event::Told(ScopeEnd::Unwound, Teardown::Destroy), Event::NativeDestroyed]) }
                }
            }
        }
    }

    // Each leaf walks the five ends of its kind of thread and the three
    // holders of a life, and names the first cell that departs from
    // `close_of`, so that a scope that never closes waits once.
    // A worker is a thread of its own System, on which no scope of an
    // earlier System is left.
    expect(departure_from_close_of(opener, side, left)) as the_scope_of_a_thread_of_a_system_at_each_end_of_its_thread {
        let opener = Opener::TheAdapter;
        let side = Side::TheSystem;
        let left = Left::Nothing;
        to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
        when it_is_on_a_worker {
            let side = Side::AWorker;
            to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
        }
        when the_thread_holds_a_scope_that_the_adapter_opened_under_an_earlier_system {
            let left = Left::AScopeOfAnEarlierSystem;
            to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
        }
        when it_is_the_scope_of_request_runtime {
            let opener = Opener::RequestRuntime;
            to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
            when it_is_on_a_worker {
                let side = Side::AWorker;
                to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
            }
            when the_thread_holds_a_scope_that_the_adapter_opened_under_an_earlier_system {
                let left = Left::AScopeOfAnEarlierSystem;
                to is_closed_once_as_its_runner_ended_and_destroys_its_values { equal(None) }
            }
        }
    }

    expect(static_work_owned_by_an_earlier_system(above)) as static_work_started_under_a_later_system_on_a_thread_with_a_scope_of_an_earlier_one {
        let above = Above::Nothing;
        to is_not_owned_by_that_scope { equal(false) }
        when the_scope_of_a_request_runtime_is_open {
            let above = Above::TheScopeOfRequestRuntime;
            to is_not_owned_by_that_scope { equal(false) }
        }
        when a_scope_opened_by_hand_is_open {
            let above = Above::AScopeOpenedByHand;
            to is_not_owned_by_that_scope { equal(false) }
        }
    }

    expect(request_created_under_a_later_system()) as a_request_created_by_hand_under_a_later_system_on_a_thread_with_a_scope_of_an_earlier_one {
        to is_refused_as_no_scope_is_open_under_that_system { equal(Err(RequestAccessError::MissingScope)) }
    }

    // On Linux, the platform of CI, a thread destroys its thread-local values
    // in the reverse order of their first access; each cell checks that those
    // of ntex are gone.
    expect(departure_while_destroyed()) as the_scope_of_a_thread_looked_for_while_the_thread_destroys_its_thread_local_values {
        to answers_as_its_scope_says_and_begins_a_panic_only_where_it_must_read_the_system { equal(None) }
    }

    expect(departure_of_panicking_destructors(side)) as a_native_request_that_panics_as_the_scope_the_adapter_opens_destroys_it {
        let side = Side::TheSystem;
        to is_destroyed_with_the_others_and_its_panic_reported_in_the_close { equal(None) }
        when it_is_on_a_worker {
            let side = Side::AWorker;
            to is_destroyed_with_the_others_and_its_panic_reported_in_the_close { equal(None) }
        }
    }

    expect(lives_of(Closing::Dropped, 2, Holder::AHandleNeverDropped)) as two_lives_of_a_closing_scope {
        to are_ended_from_the_last_created {
            equal(vec![
                Event::Hook { life: 2, request_readable: true, spawn_refused: Some(true) },
                Event::Hook { life: 1, request_readable: true, spawn_refused: Some(true) },
                Event::Told(ScopeEnd::Returned, Teardown::Destroy),
                Event::NativeDestroyed,
                Event::NativeDestroyed,
            ])
        }
    }

    expect(reopened_after_the_close(side)) as the_scope_the_adapter_opens_after_it_closed {
        let side = Side::TheSystem;
        to opens_no_second_scope_and_is_told_once { equal((false, 1)) }
        when it_is_on_a_worker {
            let side = Side::AWorker;
            to opens_no_second_scope_and_is_told_once { equal((false, 1)) }
        }
    }

    expect(ensured_on(thread)) as the_scope_that_ensure_scope_finds {
        let thread = Thread::OfASystem;
        to is_one_the_adapter_opens { equal((true, true)) }
        when the_thread_has_no_system {
            let thread = Thread::WithoutASystem;
            to is_missing { equal((false, false)) }
        }
        when the_thread_runs_a_request_runtime {
            let thread = Thread::OfARequestRuntime;
            to is_the_scope_of_the_runtime { equal((true, false)) }
        }
        when a_scope_is_opened_by_hand_on_the_thread_of_the_system {
            let thread = Thread::OfASystemWithAScopeOpenedByHand;
            to is_the_scope_opened_by_hand { equal((true, false)) }
        }
    }

    expect(entries_after_a_drop_elsewhere(next)) as a_request_of_the_scope_the_adapter_opens_dropped_on_another_thread {
        let next = Next::FindsTheScope;
        to is_reclaimed_when_the_adapter_finds_the_scope_again { equal(0) }
        when the_adapter_does_not_find_the_scope_again {
            let next = Next::Nothing;
            to is_kept_by_the_scope { equal(1) }
        }
    }

    expect(created_in(closed, born)) as a_life_created_in_a_request_scope {
        let closed = None;
        let born = Born::Root;
        to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
        when it_keeps_its_tasks {
            let born = Born::RootThatKeepsItsTasks;
            to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
        }
        when it_renders {
            let born = Born::Rendering;
            to runs_its_render_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
        }
        when it_is_over_an_owner_with_a_hook {
            let born = Born::Over;
            to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 2) }) }
        }

        when the_scope_closed_by_its_drop_before {
            let closed = Some(Teardown::Destroy);
            to is_ended_by_its_constructor_without_running_its_work { equal(ENDED) }
            when it_keeps_its_tasks {
                let born = Born::RootThatKeepsItsTasks;
                to is_ended_by_its_constructor_without_running_its_work { equal(ENDED) }
            }
            when it_renders {
                let born = Born::Rendering;
                to is_ended_by_its_constructor_without_running_its_render { equal(ENDED) }
            }
            when it_is_over_an_owner_with_a_hook {
                let born = Born::Over;
                to is_ended_by_its_constructor_with_that_hook_run { equal(OVER_ENDED) }
            }
        }

        when the_scope_closed_leaving_its_values_before {
            let closed = Some(Teardown::Forget);
            to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
            when it_keeps_its_tasks {
                let born = Born::RootThatKeepsItsTasks;
                to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
            }
            when it_renders {
                let born = Born::Rendering;
                to runs_its_render_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 1) }) }
            }
            when it_is_over_an_owner_with_a_hook {
                let born = Born::Over;
                to runs_its_work_and_is_cleaned_up_at_its_drop { equal(Newborn { work: Work::Done, ran: 1, cleanups: (0, 2) }) }
            }
        }
    }

    expect(created_while_closing(closing)) as a_life_created_in_a_scope_by_a_life_that_its_close_ends {
        let closing = Closing::Dropped;
        to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
        when the_scope_is_dropped_while_its_thread_unwinds {
            let closing = Closing::DroppedWhileUnwinding;
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
        }
        when it_is_the_scope_of_a_request_runtime_whose_system_returns {
            let closing = Closing::OfAThreadOfASystem(Opener::RequestRuntime, ThreadEnd::OfTheSystem(SystemEnd::BlockOnReturns));
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
        }
        when it_is_the_scope_of_a_request_runtime_whose_root_future_panics {
            let closing = Closing::OfAThreadOfASystem(Opener::RequestRuntime, ThreadEnd::OfTheSystem(SystemEnd::RootFuturePanics));
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
        }
        when it_is_a_scope_opened_by_hand_on_a_system_without_request_runtime {
            let closing = Closing::DroppedOnASystem;
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
        }
        when it_is_the_scope_the_adapter_opens_on_the_thread_of_a_system {
            let closing = Closing::OfAThreadOfASystem(Opener::TheAdapter, ThreadEnd::OfTheSystem(SystemEnd::BlockOnReturns));
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
            when its_root_future_panics {
                let closing = Closing::OfAThreadOfASystem(Opener::TheAdapter, ThreadEnd::OfTheSystem(SystemEnd::RootFuturePanics));
                to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
            }
        }
        when it_is_the_scope_the_adapter_opens_on_a_worker {
            let closing = Closing::OfAThreadOfASystem(Opener::TheAdapter, ThreadEnd::OfAWorker(WorkerEnd::Stopped));
            to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
            when the_system_of_the_worker_is_stopped {
                let closing = Closing::OfAThreadOfASystem(Opener::TheAdapter, ThreadEnd::OfAWorker(WorkerEnd::SystemStopped));
                to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
            }
            when a_task_of_the_worker_panics {
                let closing = Closing::OfAThreadOfASystem(Opener::TheAdapter, ThreadEnd::OfAWorker(WorkerEnd::TaskPanics));
                to is_ended_by_its_constructor { equal(EACH_ENDED.to_vec()) }
            }
        }
    }

    expect(bound_to_a_closed_scope()) as binding_to_a_closed_scope {
        to is_refused { equal(Err(RequestAccessError::Closed)) }
    }

    // A first registration in a scope that holds nothing reads its own
    // path: `expect_creation::to_reads_owned_value` of
    // tests/managed_request.rs.
    expect(after_a_registration(next, held)) as a_request_registered_in_a_request_scope {
        let next = NextKey::First;
        let held = Held::ALiveRequest;
        to leaves_the_held_request_reading_its_own_path { have(held) equal(Some(Ok("/a".to_owned()))) }
        to still_reads_its_own_path_after_the_held_request_is_dropped { have(after_the_held_request_dropped) equal(Some(Ok("/b".to_owned()))) }
        when the_scope_holds_a_request_dropped_on_another_thread {
            let held = Held::ARequestDroppedElsewhere;
            to leaves_that_request_to_the_collection { have(collected) equal(1) }
        }
        when the_scope_holds_a_live_request_and_after_it_one_dropped_on_another_thread {
            let held = Held::ALiveRequestThenOneDroppedElsewhere;
            to leaves_the_held_request_reading_its_own_path { have(held) equal(Some(Ok("/a".to_owned()))) }
            to still_reads_its_own_path_after_the_held_request_is_dropped { have(after_the_held_request_dropped) equal(Some(Ok("/b".to_owned()))) }
            to leaves_the_request_dropped_elsewhere_to_the_collection { have(collected) equal(1) }
        }

        when the_next_key_of_the_scope_is_usize_max {
            let next = NextKey::Last;
            let held = Held::Nothing;
            to reads_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
            to lets_the_next_request_read_its_own_path { have(next) equal(Ok("/c".to_owned())) }
            when the_scope_holds_a_live_request {
                let held = Held::ALiveRequest;
                to reads_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
                to leaves_the_held_request_reading_its_own_path { have(held) equal(Some(Ok("/a".to_owned()))) }
                to still_reads_its_own_path_after_the_held_request_is_dropped { have(after_the_held_request_dropped) equal(Some(Ok("/b".to_owned()))) }
                to lets_the_next_request_read_its_own_path { have(next) equal(Ok("/c".to_owned())) }
            }
            when the_scope_holds_a_request_dropped_on_another_thread {
                let held = Held::ARequestDroppedElsewhere;
                to reads_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
                to leaves_that_request_to_the_collection { have(collected) equal(1) }
                to lets_the_next_request_read_its_own_path { have(next) equal(Ok("/c".to_owned())) }
            }
            when the_scope_holds_a_live_request_and_after_it_one_dropped_on_another_thread {
                let held = Held::ALiveRequestThenOneDroppedElsewhere;
                to reads_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
                to leaves_the_held_request_reading_its_own_path { have(held) equal(Some(Ok("/a".to_owned()))) }
                to still_reads_its_own_path_after_the_held_request_is_dropped { have(after_the_held_request_dropped) equal(Some(Ok("/b".to_owned()))) }
                to leaves_the_request_dropped_elsewhere_to_the_collection { have(collected) equal(1) }
                to lets_the_next_request_read_its_own_path { have(next) equal(Ok("/c".to_owned())) }
            }
        }
    }

    expect(opened_after(openings)) as a_request_scope_opened_inside_another {
        let openings = Openings::SoFar;
        to opens { have(opened) equal(Ok(())) }
        to has_an_identity_of_its_own { have(told_apart) equal(Ok(true)) }
        to lets_its_request_read_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
        to closes_its_request_when_it_closes { have(after_it_closed) equal(Err(Failure::Refused(RequestAccessError::Closed))) }
        to leaves_the_request_of_the_other_scope_reading_its_own_path { have(held) equal(Ok("/a".to_owned())) }
        when the_process_has_opened_more_scopes_than_32_bits_count {
            let openings = Openings::MoreThanThirtyTwoBitsCount;
            to opens { have(opened) equal(Ok(())) }
            to has_an_identity_of_its_own { have(told_apart) equal(Ok(true)) }
            to lets_its_request_read_its_own_path { have(registered) equal(Ok("/b".to_owned())) }
            to closes_its_request_when_it_closes { have(after_it_closed) equal(Err(Failure::Refused(RequestAccessError::Closed))) }
            to leaves_the_request_of_the_other_scope_reading_its_own_path { have(held) equal(Ok("/a".to_owned())) }
        }
    }
}

/// Which access to a value of a scope runs inside the callback of another
/// access to it: a read through [`Affine::with`], a change through
/// [`Affine::with_mut`] or a poll through [`Affine::poll_mut`].
#[derive(Clone, Copy, Debug)]
enum Nesting {
    ReadInRead,
    ChangeInRead,
    ReadInChange,
    ChangeInChange,
    PollInPoll,
}

/// What the inner access of `nesting` gives to the outer one, as text, or
/// `panicked`.
fn nested_access(nesting: Nesting) -> String {
    let _scope = RequestScope::new();
    let (value, _) = Affine::try_new_in(None, 7_u32).expect("a scope is open");
    let read = |value: &Affine<u32>| value.with(|number| *number);
    let change = |value: &Affine<u32>| {
        value.with_mut(|number| {
            *number += 1;
            *number
        })
    };
    let poll = |value: &Affine<u32>| value.poll_mut(|number| Poll::Ready(*number));
    let nested = crate::tests::support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match nesting {
            Nesting::ReadInRead => format!("{:?}", value.with(|_| read(&value))),
            Nesting::ChangeInRead => format!("{:?}", value.with(|_| change(&value))),
            Nesting::ReadInChange => format!("{:?}", value.with_mut(|_| read(&value))),
            Nesting::ChangeInChange => format!("{:?}", value.with_mut(|_| change(&value))),
            Nesting::PollInPoll => {
                format!("{:?}", value.poll_mut(|_| Poll::Ready(poll(&value))))
            }
        }))
    });
    nested.unwrap_or_else(|_| "panicked".to_owned())
}

/// What `try_take` of a value of a scope returns, and the entries left in
/// the scope after it.
fn taken_value() -> (Result<u32, RequestAccessError>, usize) {
    let scope = RequestScope::new();
    let (value, _) = Affine::try_new_in(None, 7_u32).expect("a scope is open");
    let taken = value.try_take();
    (taken, scope.registry.entries.borrow().len())
}

lets_expect! {
    expect(nested_access(nesting)) as an_access_to_a_value_of_a_scope_inside_another {
        when it_reads_inside_a_read {
            let nesting = Nesting::ReadInRead;
            to reads_the_value { equal("Ok(Ok(7))".to_owned()) }
        }
        when it_changes_inside_a_read {
            let nesting = Nesting::ChangeInRead;
            to is_refused_as_in_use { equal("Ok(Err(InUse))".to_owned()) }
        }
        when it_reads_inside_a_change {
            let nesting = Nesting::ReadInChange;
            to is_refused_as_in_use { equal("Ok(Err(InUse))".to_owned()) }
        }
        when it_changes_inside_a_change {
            let nesting = Nesting::ChangeInChange;
            to is_refused_as_in_use { equal("Ok(Err(InUse))".to_owned()) }
        }
        when it_polls_inside_a_poll {
            let nesting = Nesting::PollInPoll;
            to is_refused_as_in_use { equal("Ready(Ok(Ready(Err(InUse))))".to_owned()) }
        }
    }

    expect(taken_value()) as a_value_of_a_scope_taken_on_its_origin {
        to is_returned_and_leaves_no_entry { equal((Ok(7), 0)) }
    }
}
