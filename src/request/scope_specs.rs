//! The identity of request scopes and what is bound to them.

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
    let id = |scope: &Option<RequestScope>| scope.as_ref().map(|scope| ScopeId(scope.registry.id));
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
        Binding::ToANestedScope => ScopeId(inner.registry.id),
        Binding::Once | Binding::Twice | Binding::AfterAPanickingValue => {
            ScopeId(outer.registry.id)
        }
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
    /// The scope of `RequestRuntime`, whose System returns.
    RuntimeReturns,
    /// The scope of `RequestRuntime`, whose System's root future panics.
    RuntimePanics,
    /// A scope opened by hand on the thread of a System without
    /// `RequestRuntime`, dropped while the System runs.
    DroppedOnASystem,
    /// The scope that the adapter opens on the thread of a System without
    /// `RequestRuntime`, whose `block_on` returns.
    SystemReturns,
    /// That scope, on the thread of a System whose `run` returns after
    /// `System::stop`.
    SystemRunStopped,
    /// That scope, on the thread of a System whose root future panics; the
    /// thread then ends.
    SystemPanicsAndItsThreadEnds,
    /// That scope, on the thread of a System whose root future panics; the
    /// thread then starts another System.
    SystemPanicsAndItsThreadStartsAnother,
    /// The scope that the adapter opens on a worker, an arbiter of a System
    /// without `RequestRuntime`, which the System stops through
    /// `Arbiter::stop`.
    WorkerStopped,
    /// That scope, on a worker of a System that `System::stop` stops.
    WorkerOfAStoppedSystem,
    /// That scope, on a worker on which a task panics; the System then
    /// stops the worker through `Arbiter::stop`.
    WorkerWhoseTaskPanics,
    /// That scope, on a worker whose runner panics after its runtime
    /// returned.
    WorkerWhoseRunnerPanics,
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
    } else if name.contains("rt_default") {
        Backend::Neon
    } else {
        panic!(
            "backend() is written for the default and tokio runtimes of ntex-rt 3.17, whose \
             JoinError is in rt_default or rt_tokio; revisit it for {name}"
        )
    }
}

/// A Runner that runs `DefaultRuntime` and, on a thread whose name ends
/// with `:worker`, unwinds once it returned.
struct UnwindsOnWorkers;

impl ntex::rt::Runner for UnwindsOnWorkers {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let outcome = ntex::rt::DefaultRuntime.block_on(future);
        if std::thread::current()
            .name()
            .is_some_and(|name| name.ends_with(":worker"))
        {
            unwinds();
        }
        outcome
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

/// Runs `job` on a new thread and waits until that thread ended, also by a
/// panic.
fn on_a_thread(job: Job) {
    let _ = std::thread::spawn(job).join();
}

/// Runs `run` on a new System of `runner` on this thread until it returns.
fn on_a_system(runner: impl ntex::rt::Runner, run: Run) {
    ntex::rt::System::new("lazy", runner).block_on(run);
}

/// Runs `start` on a new System of `DefaultRuntime` on this thread, until
/// `System::stop`.
fn until_stopped(start: Run) {
    let started: Box<dyn FnOnce() -> std::io::Result<()>> = Box::new(move || {
        drop(ntex::rt::spawn(start));
        Ok(())
    });
    let _ = ntex::rt::System::new("lazy", ntex::rt::DefaultRuntime).run(started);
}

/// Starts a worker of the current System, runs `job` on it, and returns the
/// worker once `job` returned.
async fn worker_that_ran(job: Job) -> ntex::rt::Arbiter {
    let worker =
        ntex::rt::Arbiter::with_name(format!("{}:worker", ntex::rt::System::current().name()));
    let (ran, ran_rx) = futures::channel::oneshot::channel();
    let run: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
        job();
        let _ = ran.send(());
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
    use ntex::rt::DefaultRuntime;
    let (sent, received) = std::sync::mpsc::channel();
    let bind = move || bind_sending(sent);
    match closing {
        Closing::Dropped => {
            let scope = RequestScope::new();
            bind();
            drop(scope);
        }
        Closing::DroppedWhileUnwinding => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _scope = RequestScope::new();
                bind();
                unwinds();
            }));
        }
        Closing::RuntimeReturns | Closing::RuntimePanics => {
            let panics = matches!(closing, Closing::RuntimePanics);
            on_a_thread(Box::new(move || {
                on_a_system(
                    RequestRuntime::new(DefaultRuntime),
                    Box::pin(async move {
                        bind();
                        if panics {
                            unwinds();
                        }
                    }),
                );
            }));
        }
        Closing::DroppedOnASystem => on_a_thread(Box::new(move || {
            on_a_system(
                DefaultRuntime,
                Box::pin(async move {
                    let scope = RequestScope::new();
                    bind();
                    drop(scope);
                }),
            );
        })),
        Closing::SystemReturns => on_a_thread(Box::new(move || {
            on_a_system(DefaultRuntime, Box::pin(async move { bind() }));
        })),
        Closing::SystemRunStopped => on_a_thread(Box::new(move || {
            until_stopped(Box::pin(async move {
                bind();
                ntex::rt::System::current().stop();
            }));
        })),
        Closing::SystemPanicsAndItsThreadEnds | Closing::SystemPanicsAndItsThreadStartsAnother => {
            let another = matches!(closing, Closing::SystemPanicsAndItsThreadStartsAnother);
            on_a_thread(Box::new(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    on_a_system(
                        DefaultRuntime,
                        Box::pin(async move {
                            bind();
                            unwinds();
                        }),
                    );
                }));
                if another {
                    on_a_system(DefaultRuntime, Box::pin(async {}));
                }
            }));
        }
        Closing::WorkerStopped => on_a_thread(Box::new(move || {
            on_a_system(
                DefaultRuntime,
                Box::pin(async move { stopped(worker_that_ran(Box::new(bind)).await) }),
            );
        })),
        Closing::WorkerOfAStoppedSystem => on_a_thread(Box::new(move || {
            until_stopped(Box::pin(async move {
                drop(worker_that_ran(Box::new(bind)).await);
                ntex::rt::System::current().stop();
            }));
        })),
        Closing::WorkerWhoseTaskPanics => on_a_thread(Box::new(move || {
            on_a_system(
                DefaultRuntime,
                Box::pin(async move {
                    let worker = worker_that_ran(Box::new(move || {
                        bind();
                        let panics: Run = Box::pin(async {
                            unwinds();
                        });
                        drop(ntex::rt::spawn(panics));
                    }))
                    .await;
                    stopped(worker);
                }),
            );
        })),
        Closing::WorkerWhoseRunnerPanics => on_a_thread(Box::new(move || {
            on_a_system(
                UnwindsOnWorkers,
                Box::pin(async move { stopped(worker_that_ran(Box::new(bind)).await) }),
            );
        })),
    }
    received
        .recv_timeout(DEADLINE)
        .into_iter()
        .chain(received.try_iter())
        .collect()
}

/// Whether `ensure_scope` opens a scope in an `on_stop` callback of a
/// worker that runs after the one that closed the scope of the adapter on
/// it, and how often a value bound to that scope was told it closed. A task
/// of the worker panics, and the System then stops it.
fn reopened_after_the_close_on_a_worker() -> (bool, usize) {
    let (sent, received) = std::sync::mpsc::channel();
    let (reopened, reopened_rx) = std::sync::mpsc::channel();
    on_a_thread(Box::new(move || {
        on_a_system(
            ntex::rt::DefaultRuntime,
            Box::pin(async move {
                let worker = worker_that_ran(Box::new(move || {
                    bind_sending(sent);
                    let _ = ntex::rt::Arbiter::current().on_stop(move || {
                        let _ = reopened.send(ensure_scope());
                    });
                    let panics: Run = Box::pin(async {
                        unwinds();
                    });
                    drop(ntex::rt::spawn(panics));
                }))
                .await;
                stopped(worker);
            }),
        );
    }));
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
                let entries = || registry(scope.0).unwrap().entries.borrow().len();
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

/// Sends on its channel when it is destroyed.
struct SendsOnDrop(std::sync::mpsc::Sender<()>);

impl Drop for SendsOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// The thread of a scope that the adapter opens.
#[derive(Clone, Copy, Debug)]
enum Opened {
    /// The thread of a System whose `block_on` returns.
    OnTheThreadOfTheSystem,
    /// A worker of a System, which the System stops.
    OnAWorker,
}

/// Whether the native request of a request registered in the scope that the
/// adapter opens on the thread that `opened` names, whose handle outlives
/// the scope, is destroyed when that scope closes.
fn native_destroyed_when_the_scope_closes(opened: Opened) -> bool {
    let (gone, gone_rx) = std::sync::mpsc::channel();
    let register: Job = Box::new(move || {
        let native = ntex::web::test::TestRequest::get().to_http_request();
        native.extensions_mut().insert(SendsOnDrop(gone));
        executor_scope().unwrap();
        // The handle outlives the scope, so that only the scope holds the
        // native request when it closes.
        std::mem::forget(Request::try_new(&native).unwrap());
    });
    on_a_thread(Box::new(move || {
        on_a_system(
            ntex::rt::DefaultRuntime,
            Box::pin(async move {
                match opened {
                    Opened::OnTheThreadOfTheSystem => register(),
                    Opened::OnAWorker => stopped(worker_that_ran(register).await),
                }
            }),
        );
    }));
    gone_rx.try_recv().is_ok()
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

/// Binds a value to a scope that has closed.
fn bound_to_a_closed_scope() -> Result<(), RequestAccessError> {
    let scope = RequestScope::new();
    let id = ScopeId(scope.registry.id);
    drop(scope);
    bind_to_scope(id, weak(&Recorder::new(false)))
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
        when it_is_the_scope_of_a_request_runtime_whose_system_returns {
            let closing = Closing::RuntimeReturns;
            to is_told_its_thread_returned_and_its_values_destroyed { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
        }
        when it_is_the_scope_of_a_request_runtime_whose_root_future_panics {
            let closing = Closing::RuntimePanics;
            to is_told_its_thread_unwound_and_its_values_destroyed { equal(vec![(ScopeEnd::Unwound, Teardown::Destroy)]) }
        }
        when it_is_a_scope_opened_by_hand_on_a_system_without_request_runtime {
            let closing = Closing::DroppedOnASystem;
            to is_told_once_by_that_scope { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
        }

        when it_is_the_scope_the_adapter_opens_on_the_thread_of_a_system {
            let closing = Closing::SystemReturns;
            to is_told_its_thread_returned_and_its_values_left { equal(vec![(ScopeEnd::Returned, Teardown::Forget)]) }
            when the_system_runs_until_it_is_stopped {
                let closing = Closing::SystemRunStopped;
                to is_told_its_thread_returned_and_its_values_left { equal(vec![(ScopeEnd::Returned, Teardown::Forget)]) }
            }
            when the_root_future_panics_and_the_thread_ends {
                let closing = Closing::SystemPanicsAndItsThreadEnds;
                to is_told_its_thread_unwound_and_its_values_left { equal(vec![(ScopeEnd::Unwound, Teardown::Forget)]) }
            }
            when the_root_future_panics_and_the_thread_starts_another_system {
                let closing = Closing::SystemPanicsAndItsThreadStartsAnother;
                to is_told_its_thread_returned_and_its_values_left { equal(vec![(ScopeEnd::Returned, Teardown::Forget)]) }
            }
        }

        when it_is_the_scope_the_adapter_opens_on_a_worker {
            let closing = Closing::WorkerStopped;
            to is_told_its_thread_returned_and_its_values_destroyed { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
            when the_system_of_the_worker_is_stopped {
                let closing = Closing::WorkerOfAStoppedSystem;
                to is_told_its_thread_returned_and_its_values_destroyed { equal(vec![(ScopeEnd::Returned, Teardown::Destroy)]) }
            }
            when a_task_of_the_worker_panics {
                let closing = Closing::WorkerWhoseTaskPanics;
                to is_told_as_the_runtime_backend_ends_the_worker {
                    equal(vec![match backend() {
                        // A panic of a task leaves the neon runtime, whose
                        // runner returns it.
                        Backend::Neon => (ScopeEnd::Unwound, Teardown::Destroy),
                        // Tokio keeps the panic of a task in the task; the
                        // worker runs until it is stopped.
                        Backend::Tokio => (ScopeEnd::Returned, Teardown::Destroy),
                    }])
                }
            }
            when the_runner_of_the_worker_panics {
                let closing = Closing::WorkerWhoseRunnerPanics;
                to is_told_its_thread_unwound_and_its_values_left { equal(vec![(ScopeEnd::Unwound, Teardown::Forget)]) }
            }
        }
    }

    expect(reopened_after_the_close_on_a_worker()) as the_scope_the_adapter_opens_on_a_worker_after_it_closed {
        to opens_no_second_scope_and_is_told_once { equal((false, 1)) }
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

    expect(native_destroyed_when_the_scope_closes(opened)) as the_native_request_of_a_request_of_the_scope_the_adapter_opens {
        let opened = Opened::OnAWorker;
        to is_destroyed_when_the_scope_closes_on_a_worker { equal(true) }
        when the_scope_is_on_the_thread_of_the_system {
            let opened = Opened::OnTheThreadOfTheSystem;
            to is_left_when_the_scope_closes { equal(false) }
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

    expect(bound_to_a_closed_scope()) as binding_to_a_closed_scope {
        to is_refused { equal(Err(RequestAccessError::Closed)) }
    }
}
