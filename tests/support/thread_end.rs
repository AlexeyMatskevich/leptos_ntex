//! The ends of a thread of an ntex System, for the specifications whose
//! subject is what ends with that thread: each end is reached on a thread of
//! its own, with the runtime that the features of this build select.

use std::{future::Future, pin::Pin};

use super::blocking::bounded;

/// What opens the request scope of a thread of a System.
#[derive(Clone, Copy, Debug)]
pub enum Opener {
    /// The adapter, on a System without `RequestRuntime`.
    TheAdapter,
    /// `RequestRuntime`, around the Runner of the System.
    RequestRuntime,
}

/// A kind of thread of a System.
#[derive(Clone, Copy, Debug)]
pub enum Side {
    /// The thread that runs `block_on` or `run` of the System.
    TheSystem,
    /// A worker, an arbiter that the System starts.
    AWorker,
}

/// How a thread of a System ends.
#[derive(Clone, Copy, Debug)]
pub enum ThreadEnd {
    OfTheSystem(SystemEnd),
    OfAWorker(WorkerEnd),
}

/// How the thread of a System ends.
#[derive(Clone, Copy, Debug)]
pub enum SystemEnd {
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
pub enum WorkerEnd {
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
pub enum RunnerEnd {
    ReturnsAPanic,
    Unwinds,
}

/// The ends of a thread of `side`.
pub fn ends_on(side: Side) -> [ThreadEnd; 5] {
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
pub fn unwinds() -> ! {
    std::panic::resume_unwind(Box::new("the thread unwinds"))
}

/// The backend of the ntex runtime that the features of this build select,
/// told apart by the module of `ntex::rt` that `JoinError` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Neon,
    Tokio,
}

pub fn backend() -> Backend {
    let name = std::any::type_name::<ntex::rt::JoinError>();
    if name.contains("rt_tokio") {
        Backend::Tokio
    } else if name.ends_with("::rt::JoinError") {
        Backend::Neon
    } else {
        panic!(
            "backend() is written for the default and tokio runtimes of ntex-rt 4.12, whose \
             JoinError is in rt or rt_tokio; revisit it for {name}"
        )
    }
}

/// Whether the request scope of a thread that ends as `end` says closes as
/// a panic: when the root future of the thread panics, or its runner
/// returns a panic or unwinds. A panic of a task of a worker leaves the Neon
/// runtime, whose runner returns it; Tokio keeps the panic of a task in the
/// task, and the worker runs until it is stopped.
pub fn closes_as_a_panic(end: ThreadEnd) -> bool {
    match end {
        ThreadEnd::OfTheSystem(SystemEnd::BlockOnReturns | SystemEnd::RunStopped)
        | ThreadEnd::OfAWorker(WorkerEnd::Stopped | WorkerEnd::SystemStopped) => false,
        ThreadEnd::OfTheSystem(SystemEnd::RootFuturePanics | SystemEnd::Runner(_))
        | ThreadEnd::OfAWorker(WorkerEnd::Runner(_)) => true,
        ThreadEnd::OfAWorker(WorkerEnd::TaskPanics) => match backend() {
            Backend::Neon => true,
            Backend::Tokio => false,
        },
    }
}

/// A Runner that runs `DefaultRuntime` and, on the threads of `on`, ends
/// as `end` says once that returned; a worker is a thread whose name ends
/// with `:worker`.
#[derive(Clone, Copy)]
pub struct Ends {
    pub on: Side,
    pub end: Option<RunnerEnd>,
}

impl Ends {
    /// The Runner under which a thread ends as `end` says.
    pub fn of(end: ThreadEnd) -> Self {
        match end {
            ThreadEnd::OfTheSystem(SystemEnd::Runner(end)) => Self {
                on: Side::TheSystem,
                end: Some(end),
            },
            ThreadEnd::OfAWorker(WorkerEnd::Runner(end)) => Self {
                on: Side::AWorker,
                end: Some(end),
            },
            ThreadEnd::OfTheSystem(_) | ThreadEnd::OfAWorker(_) => Self {
                on: Side::TheSystem,
                end: None,
            },
        }
    }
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

/// A future of a specification with its type erased, so that the generic
/// functions of ntex that run one are instantiated once for all of them.
pub type Run = Pin<Box<dyn Future<Output = ()>>>;

/// A function of a specification that runs on another thread, with its type
/// erased for the same reason.
pub type Job = Box<dyn FnOnce() + Send>;

/// A function of a specification that runs on the thread that ends, and the
/// future that the thread awaits after it, before it ends.
pub type Bind = Box<dyn FnOnce() -> Run + Send>;

/// A future that is ready at once.
pub fn ready() -> Run {
    Box::pin(async {})
}

/// Runs `job` on a new thread and waits until that thread ended, also by a
/// panic, as the named step `the thread of the specification ends`; when the
/// step deadline passes first, the thread is left behind.
///
/// # Panics
///
/// When that thread has not ended within the step deadline of the calling
/// thread.
pub fn on_a_thread(job: Job) {
    let thread = std::thread::spawn(job);
    let _ = bounded("the thread of the specification ends", move || {
        thread.join()
    });
}

/// Runs `run` on a new System of `runner` on this thread until it returns.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of a System, not built for testing, on a thread of the fixture"
)]
pub fn on_a_system(runner: impl ntex::rt::Runner, run: Run) {
    super::runtime::system("lazy", std::convert::identity, runner).block_on(run);
}

/// Runs `start` on a new System of `runner` on this thread, until
/// `System::stop`.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of a System, not built for testing, on a thread of the fixture"
)]
pub fn until_stopped(runner: impl ntex::rt::Runner, start: Run) {
    let started: Box<dyn FnOnce() -> std::io::Result<()>> = Box::new(move || {
        drop(ntex::rt::spawn(start));
        Ok(())
    });
    let _ = super::runtime::system("lazy", std::convert::identity, runner).run(started);
}

/// Starts a worker of the current System, runs `job` on it, and returns the
/// worker once the future that `job` returned is ready.
pub async fn worker_that_ran(job: Bind) -> ntex::rt::Arbiter {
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
pub fn stopped(mut worker: ntex::rt::Arbiter) {
    worker.stop();
    let _ = worker.join();
}

/// Calls `bind` on the thread that `end` names, of a new System of `runner`
/// on this thread, awaits the future that it returns, and then ends that
/// thread as `end` says.
pub fn ending(runner: impl ntex::rt::Runner, end: ThreadEnd, bind: Bind) {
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

/// [`ending`] under the Runner of `end` that `opener` wraps: as it is for
/// [`Opener::TheAdapter`], in `RequestRuntime` for
/// [`Opener::RequestRuntime`].
pub fn ending_under(opener: Opener, end: ThreadEnd, bind: Bind) {
    let runner = Ends::of(end);
    match opener {
        Opener::TheAdapter => ending(runner, end, bind),
        Opener::RequestRuntime => ending(super::adapter::RequestRuntime::new(runner), end, bind),
    }
}
