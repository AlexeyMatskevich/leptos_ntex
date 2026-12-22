//! Runs of a specification on an ntex runtime, and the named steps of a
//! scenario inside them.
//!
//! A named step ([`happened`], [`within`], [`Worker::finished`],
//! `Gate::reached` and `Gate::reached_blocking` of `super::gate`,
//! `answered`, `bounded` and `attempt_while_each_held` of `super::blocking`,
//! and `on_a_thread` of `super::thread_end`)
//! waits with the step deadline and, when it reaches it, fails the leaf with
//! a message that names the step; [`happened`] and `answered` return that
//! message as `Err`. [`within`], through which the other async steps await,
//! awaits through [`happened`], which checks its deadline when its runtime
//! polls it; the blocking steps wait on the thread that calls them.
//! A run ([`run`], [`run_with`]) is waited for on the thread of the leaf
//! with twice the step deadline of the run as the timeout, and fails the
//! leaf with a message of its own. The step deadline is set by
//! [`DEADLINE_VARIABLE`], whose values [`limits_from`] states, and for the
//! steps of one future by [`with_step_deadline_ms`].
//!
//! A step other than [`happened`] and `answered`, or a run, that reaches its
//! limit fails the leaf through [`fail`].
//!
//! [`returned`] tells the one panic that a scenario expects of one of its
//! threads from any other panic of that thread, and [`caught`] runs a
//! scenario and tells them apart in its outcome.
//!
//! A run and a [`worker`] count the panics that begin on their thread as
//! `super::panics::under` does: none, unless the leaf declares their number
//! with [`run_expecting_panics`].

use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    future::{Future, poll_fn},
    panic::{self, AssertUnwindSafe},
    pin::pin,
    rc::Rc,
    sync::mpsc::{self, RecvTimeoutError},
    task::Poll,
    thread,
    time::{Duration, Instant},
};

use super::root::TempRoot;

use futures::{
    channel::oneshot,
    future::{Either, select},
};

/// The environment variable that sets the step deadline.
pub const DEADLINE_VARIABLE: &str = "LEPTOS_NTEX_TEST_DEADLINE_MS";

/// The step deadline when [`DEADLINE_VARIABLE`] is not set.
const DEFAULT_STEP_MS: u64 = 30_000;

/// The limits of the waits of this module, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The deadline of a named step.
    pub step_ms: u64,
    /// The limit of a run.
    pub run_ms: u64,
}

impl Limits {
    /// The limits for a step deadline of `step_ms`: a run is limited to
    /// twice that. `None` when `step_ms` is zero or when twice it does not
    /// fit in a `u64`.
    fn of_step(step_ms: u64) -> Option<Self> {
        let run_ms = step_ms.checked_mul(2)?;
        (step_ms > 0).then_some(Self { step_ms, run_ms })
    }

    fn step(self) -> Duration {
        Duration::from_millis(self.step_ms)
    }

    fn run(self) -> Duration {
        Duration::from_millis(self.run_ms)
    }
}

/// The limits that `value`, the value of [`DEADLINE_VARIABLE`], gives.
///
/// Without a value the step deadline is 30 s. A value is a number of
/// milliseconds, read by the [`FromStr`](std::str::FromStr) of `u64`, from 1
/// to 9223372036854775807, which becomes the step deadline. A run is limited
/// to twice the step deadline.
///
/// # Panics
///
/// When `value` is any other value, with a message that names the variable
/// and the values it takes.
#[doc(hidden)]
pub fn limits_from(value: Option<&OsStr>) -> Limits {
    let Some(value) = value else {
        return Limits::of_step(DEFAULT_STEP_MS).expect("the default step deadline is in range");
    };
    value
        .to_str()
        .and_then(|text| text.parse().ok())
        .and_then(Limits::of_step)
        .unwrap_or_else(|| {
            panic!(
                "{DEADLINE_VARIABLE} takes a number of milliseconds from 1 to {}, not {value:?}",
                u64::MAX / 2
            )
        })
}

/// Who set the limits of the waits of a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    /// The environment, through [`DEADLINE_VARIABLE`].
    Environment,
    /// The leaf, through [`run_with_deadline_ms`].
    Leaf,
}

thread_local! {
    /// The limits of the run or worker whose System this thread runs, and
    /// who set them.
    static LIMITS: Cell<Option<(Limits, Origin)>> = const { Cell::new(None) };
}

/// The limits of the run or worker on this thread and who set them; on
/// another thread, the limits that the environment gives.
pub(super) fn bound() -> (Limits, Origin) {
    LIMITS.get().unwrap_or_else(|| {
        let limits = limits_from(std::env::var_os(DEADLINE_VARIABLE).as_deref());
        (limits, Origin::Environment)
    })
}

/// Whether a run, a worker or a bounded step set the limits of this thread.
pub(super) fn on_a_thread_of_the_stand() -> bool {
    LIMITS.get().is_some()
}

/// The deadline of a named step on this thread.
pub fn step_deadline() -> Duration {
    bound().0.step()
}

/// Waits for the next message of `events` as the named step `step`, with
/// the step deadline of the calling thread: the message, or, when none
/// comes within that deadline, `Err` with the message of [`no_progress`].
pub(super) fn awaited<T>(step: &str, events: &mpsc::Receiver<T>) -> Result<T, String> {
    let deadline = step_deadline();
    match events.recv_timeout(deadline) {
        Ok(event) => Ok(event),
        Err(RecvTimeoutError::Timeout) => Err(stalled(step, deadline)),
        Err(RecvTimeoutError::Disconnected) => {
            unreachable!("the thread of a step sends its event before it ends")
        }
    }
}

/// [`awaited`] that fails the leaf through [`fail`] instead of returning
/// `Err`.
pub(super) fn received<T>(step: &str, events: &mpsc::Receiver<T>) -> T {
    awaited(step, events).unwrap_or_else(|message| fail(message))
}

/// Fails the leaf: `step` did not happen within `deadline`.
pub(super) fn no_progress(step: &str, deadline: Duration) -> ! {
    fail(stalled(step, deadline))
}

/// The message of a step `step` that did not happen within `deadline`.
fn stalled(step: &str, deadline: Duration) -> String {
    format!("{step}: no progress within {deadline:?}")
}

/// Fails the leaf with `message`: writes it to standard error and unwinds
/// with it as the payload, without the panic hook, so that no panic report
/// is printed for it.
pub(super) fn fail(message: String) -> ! {
    eprintln!("{message}");
    panic::resume_unwind(Box::new(message))
}

/// [`run_with`] with `RequestRuntime` around ntex's default runtime as
/// `runner`.
pub fn run<T, F>(make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    run_with(of_a_scenario(), make)
}

/// [`run`] for a leaf in which `expected` panics begin on the thread of the
/// run, as `super::panics::under` counts them.
pub fn run_expecting_panics<T, F>(expected: usize, make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    watched(bound(), expected, of_a_scenario(), make)
}

/// Runs the future that `make` creates on a new ntex System of [`system`],
/// built for testing with `runner`, and returns its output.
///
/// `make` and the System run on a new thread that has the name of the
/// calling thread; the calling thread only waits for the outcome. No timer
/// runs on the System for this wait, so a run whose future is never woken
/// and a run that blocks its thread fail the same way.
///
/// # Panics
///
/// When the future panics, the calling thread resumes that panic with its
/// payload. The calling thread waits for the outcome with the run limit as
/// the timeout; when that wait times out, it fails with the message
/// `the specification made no progress within {limit:?}`, where `limit` is
/// that [`Duration`], and the thread of the run is left behind.
pub fn run_with<R, T, F>(runner: R, make: impl FnOnce() -> F + Send + 'static) -> T
where
    R: ntex::rt::Runner,
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    watched(bound(), 0, runner, make)
}

/// [`run`] with a step deadline of `step_ms` milliseconds instead of the
/// one of [`limits_from`], and so with a run limit of twice that, for a
/// specification that names the limits of its run itself, as
/// [`with_step_deadline_ms`] needs.
#[doc(hidden)]
pub fn run_with_deadline_ms<T, F>(step_ms: u64, make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    let limits = Limits::of_step(step_ms).expect("a step deadline from 1 to u64::MAX / 2");
    watched((limits, Origin::Leaf), 0, of_a_scenario(), make)
}

/// Awaits `steps` and returns its output. Each step that begins while
/// `steps` is polled has a step deadline of `step_ms` milliseconds, counted
/// from its beginning, so what the run did before `steps`, such as building
/// its System and its peers, does not count against it. The run limit stays
/// the one of the run.
///
/// It sets that deadline only for steps in a run whose limits the leaf
/// names with [`run_with_deadline_ms`] and whose run limit is at least
/// twice `step_ms`, as [`limits_from`] limits a run to twice its step
/// deadline: under the limits that [`DEADLINE_VARIABLE`] gives, the run
/// limit could end the run before its steps reach their deadline.
///
/// # Panics
///
/// When `step_ms` is not from 1 to `u64::MAX / 2`. When it is polled
/// outside such a run, it fails the leaf through [`fail`] before it polls
/// `steps`, with a message that names that area, the step deadline, and
/// the run limit that the leaf named or the environment that gave it.
pub async fn with_step_deadline_ms<T>(step_ms: u64, steps: impl Future<Output = T>) -> T {
    let scoped = Limits::of_step(step_ms).expect("a step deadline from 1 to u64::MAX / 2");
    let mut steps = pin!(steps);
    poll_fn(|cx| {
        let (run, origin) = bound();
        let named = origin == Origin::Leaf;
        let room = run.run_ms >= scoped.run_ms;
        if !(named && room) {
            outside_a_named_run(scoped, run, origin);
        }
        let limits = Limits {
            run_ms: run.run_ms,
            ..scoped
        };
        let _restored = Restored(LIMITS.replace(Some((limits, origin))));
        steps.as_mut().poll(cx)
    })
    .await
}

fn outside_a_named_run(scoped: Limits, run: Limits, origin: Origin) -> ! {
    let under = match origin {
        Origin::Environment => "under the limits of the environment".to_owned(),
        Origin::Leaf => format!("in a run limited to {:?}", run.run()),
    };
    fail(format!(
        "with_step_deadline_ms sets a deadline for steps in a run whose limits the leaf names with run_with_deadline_ms and whose run limit is at least twice that deadline; revisit it for a step deadline of {:?} {under}",
        scoped.step()
    ))
}

/// Sets back the limits of the thread it holds when it drops.
struct Restored(Option<(Limits, Origin)>);

impl Drop for Restored {
    fn drop(&mut self) {
        LIMITS.set(self.0);
    }
}

/// What a thread of a scenario returned, from `outcome`, the result of
/// running it: `Some` of its output when it returned, and `None` when it
/// panicked with `expected`, that is with a `&'static str` payload equal to
/// it. Any other panic is resumed with its payload, so that it fails the
/// leaf: every panic when `expected` is `None`, and otherwise every panic
/// with another payload, such as a named step that did not happen.
pub fn returned<T>(outcome: thread::Result<T>, expected: Option<&'static str>) -> Option<T> {
    match outcome {
        Ok(output) => Some(output),
        Err(payload)
            if expected
                .is_some_and(|expected| payload.downcast_ref::<&str>() == Some(&expected)) =>
        {
            None
        }
        Err(payload) => panic::resume_unwind(payload),
    }
}

/// Runs `scenario` on this thread and returns what [`returned`] makes of
/// its outcome with `expected`: the output of `scenario` when it returned,
/// `None` when it panicked with `expected`, and any other panic resumed.
pub fn caught<T>(
    scenario: impl FnOnce() -> Option<T>,
    expected: Option<&'static str>,
) -> Option<T> {
    returned(panic::catch_unwind(AssertUnwindSafe(scenario)), expected).flatten()
}

/// The Runner of [`run`] and [`worker`].
fn of_a_scenario() -> impl ntex::rt::Runner {
    super::adapter::RequestRuntime::new(ntex::rt::DefaultRuntime)
}

fn watched<R, T, F>(
    bound: (Limits, Origin),
    panics: usize,
    runner: R,
    make: impl FnOnce() -> F + Send + 'static,
) -> T
where
    R: ntex::rt::Runner,
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    let (sender, outcome) = mpsc::sync_channel(1);
    start(
        bound,
        move || on_a_system(panics, runner, make),
        move |outcome| {
            let _ = sender.send(outcome);
        },
    );
    let limit = bound.0.run();
    match outcome.recv_timeout(limit) {
        Ok(Ok(output)) => output,
        Ok(Err(payload)) => panic::resume_unwind(payload),
        Err(RecvTimeoutError::Timeout) => fail(format!(
            "the specification made no progress within {limit:?}"
        )),
        Err(RecvTimeoutError::Disconnected) => {
            unreachable!("the thread of a run sends its outcome before it ends")
        }
    }
}

/// Runs `work` on a new thread that has the name of the calling thread and
/// whose waits have the limits of `bound`, set by its origin, and hands its
/// outcome, its value or the payload of its panic, to `deliver` on that
/// thread.
pub(super) fn start<T>(
    bound: (Limits, Origin),
    work: impl FnOnce() -> T + Send + 'static,
    deliver: impl FnOnce(thread::Result<T>) + Send + 'static,
) {
    let mut helper = thread::Builder::new();
    if let Some(name) = thread::current().name() {
        helper = helper.name(name.to_owned());
    }
    helper
        .spawn(move || {
            LIMITS.set(Some(bound));
            deliver(panic::catch_unwind(AssertUnwindSafe(work)));
        })
        .expect("cannot spawn the thread of a run");
}

/// Runs the future that `make` creates on a new ntex System of [`system`],
/// built with `testing` and `ping_interval(0)` and with `runner`, in which
/// `panics` panics begin on this thread, as `super::panics::under` counts
/// them.
#[allow(
    clippy::disallowed_methods,
    reason = "the builder of the System of a run, which the clippy.toml of ci/clippy-library-tests disallows elsewhere"
)]
fn on_a_system<R, T, F>(panics: usize, runner: R, make: impl FnOnce() -> F) -> T
where
    R: ntex::rt::Runner,
    F: Future<Output = T> + 'static,
    T: 'static,
{
    super::panics::under(panics, || {
        block_on(
            system("ntex", |builder| builder.testing().ping_interval(0), runner),
            make,
        )
    })
}

thread_local! {
    /// The roots made on this thread during a call of [`block_on`]; `None`
    /// outside one.
    static ROOTS: RefCell<Option<Vec<TempRoot>>> = const { RefCell::new(None) };
}

/// Keeps a clone of `root` until the call of [`block_on`] on this thread
/// returns, when there is one.
pub(super) fn keep(root: &TempRoot) {
    ROOTS.with_borrow_mut(|roots| {
        if let Some(roots) = roots {
            roots.push(root.clone());
        }
    });
}

/// Runs the future that `make` creates on the System of `runner` and returns
/// its output, as `SystemRunner::block_on` does.
///
/// Before it returns or resumes a panic of the future, it waits until
/// `System::pool_metrics` shows no running and no queued blocking task, or
/// until the step deadline has passed, and then drops its clones of the roots
/// of `super::root` made on this thread during the call. That covers the
/// blocking work that this thread handed over. Work that another arbiter of
/// the System or a `super::wire::server` handed over may still run then: a
/// leaf that needs its end waits for it with a named step.
#[allow(
    clippy::disallowed_methods,
    reason = "the run of a System that the clippy.toml files of ci/clippy-library-tests and ci/clippy-integration-tests disallow elsewhere"
)]
pub fn block_on<T, F>(runner: ntex::rt::SystemRunner, make: impl FnOnce() -> F) -> T
where
    F: Future<Output = T> + 'static,
    T: 'static,
{
    let system = Rc::new(RefCell::new(None));
    let _settled = Settled {
        system: system.clone(),
        outer: ROOTS.replace(Some(Vec::new())),
    };
    let future = make();
    runner.block_on(async move {
        *system.borrow_mut() = Some(ntex::rt::System::current());
        future.await
    })
}

/// The end of a call of [`block_on`]: the System it ran, once its future was
/// polled, and the roots of an enclosing call.
struct Settled {
    system: Rc<RefCell<Option<ntex::rt::System>>>,
    outer: Option<Vec<TempRoot>>,
}

impl Drop for Settled {
    #[allow(
        clippy::disallowed_methods,
        reason = "the pool of blocking tasks of a System tells its emptying by counters alone, with no event to wait for, so the drop looks at them until the step deadline"
    )]
    fn drop(&mut self) {
        if let Some(system) = self.system.borrow_mut().take() {
            let deadline = Instant::now() + step_deadline();
            while Instant::now() < deadline {
                let metrics = system.pool_metrics();
                if metrics.active_tasks == 0 && metrics.queue_depth == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
        drop(ROOTS.replace(self.outer.take()));
    }
}

/// Builds a System named `name` with `runner` and the options that
/// `configure` sets, and with the latency sampler of ntex off, whatever
/// `configure` sets for it.
///
/// With the sampler on, ntex-rt 4.12.1 runs on the thread of the System and of
/// each of its arbiters a task that sleeps for the sampling interval, 100 ms
/// by default, and starts for the System a watchdog thread that logs an
/// arbiter whose sample is late by more than the ping threshold. A System of
/// this function runs no such task and no such thread, so no sampler runs in
/// the turns of [`settle`], and a leaf that blocks the thread of its System is
/// not reported as a stalled arbiter.
/// Its arbiters, and the System of a `super::wire::server` started on
/// it, take its configuration and so sample nothing either.
///
/// A leaf of the integration tests that builds its System itself, as an
/// application does, keeps the sampler of ntex and does not depend on it:
/// the sampler records the latency of its arbiter and nothing of the
/// adapter, and its watchdog writes through `log`, for which no test of
/// this package installs a logger.
///
/// The function keeps no System. Once the run of a System ended and its
/// thread ended as well, ntex keeps no clone of it, and the workers of its
/// blocking pools end. While that thread lives on, an idle worker may stay
/// until its wait for work times out.
#[allow(
    clippy::disallowed_methods,
    reason = "the builder of a System that the clippy.toml files of ci/clippy-library-tests and ci/clippy-integration-tests disallow elsewhere"
)]
pub fn system<R: ntex::rt::Runner>(
    name: &str,
    configure: impl FnOnce(ntex::rt::Builder) -> ntex::rt::Builder,
    runner: R,
) -> ntex::rt::SystemRunner {
    configure(ntex::rt::System::build().name(name))
        .latency_interval(0)
        .build(runner)
}

/// Awaits `event`, one named step of a scenario: its output, or `Err` with
/// the message `{step}: no progress within {deadline:?}` when the step
/// deadline passes first.
///
/// At its first poll it creates an `ntex::time::sleep` of the step
/// deadline, and at each poll it polls that sleep before `event`, so an
/// event that becomes ready at the wake of the sleep itself gives `Err`.
#[allow(
    clippy::disallowed_methods,
    reason = "the deadline of a step of the support, which bounds the wait for its event"
)]
pub async fn happened<T>(step: &'static str, event: impl Future<Output = T>) -> Result<T, String> {
    let deadline = step_deadline();
    let expiry = ntex::time::sleep(deadline);
    let mut event = pin!(event);
    poll_fn(|cx| {
        if expiry.poll_elapsed(cx).is_ready() {
            return Poll::Ready(Err(stalled(step, deadline)));
        }
        event.as_mut().poll(cx).map(Ok)
    })
    .await
}

/// [`happened`] that fails the leaf through [`fail`] instead of returning
/// `Err`.
pub async fn within<T>(step: &'static str, event: impl Future<Output = T>) -> T {
    happened(step, event)
        .await
        .unwrap_or_else(|message| fail(message))
}

/// An event that becomes ready at the step deadline of this thread.
#[allow(
    clippy::disallowed_methods,
    reason = "the event of the steps below is the deadline of the step itself"
)]
fn the_deadline_of_a_step() -> ntex::time::Sleep {
    ntex::time::sleep(step_deadline())
}

/// [`within`] over an event that becomes ready at the deadline of the step
/// itself, for the specifications of this module.
#[doc(hidden)]
pub async fn a_step_whose_event_comes_with_its_deadline(step: &'static str) {
    let event = the_deadline_of_a_step();
    within(step, event).await;
}

/// [`happened`] over the event of
/// [`a_step_whose_event_comes_with_its_deadline`].
#[doc(hidden)]
pub async fn whether_a_step_whose_event_comes_with_its_deadline_happened(
    step: &'static str,
) -> Result<(), String> {
    let event = the_deadline_of_a_step();
    happened(step, event).await
}

/// The least number of times [`settle`] yields.
const SETTLE_YIELDS: usize = 64;

/// The least number of turns of the runtime that end while [`settle`] waits.
const SETTLE_TURNS: u64 = 16;

/// Yields to the runtime until it has yielded `SETTLE_YIELDS` times and
/// `SETTLE_TURNS` turns of the runtime have ended, so that the other tasks of
/// the runtime run in between.
///
/// A turn polls a bounded batch of the ready tasks, and what a connection
/// writes may reach its transport only when the turn ends. A runtime of Tokio
/// counts no turns; on it only the yields are counted.
///
/// It uses no clock and does not wait for a timer or for another thread. A
/// yield is a poll of the calling task, and neither it nor a turn is a span
/// of time: where the tasks that a leaf observes after it are woken only on
/// this thread, by the leaf and by one another, the load of the machine does
/// not change what they have done when it returns. What a timer, another
/// thread or the operating system wakes is not ordered with its turns. It
/// serves a negative observation, that something has not happened, whose
/// positive twin, the same observation once that thing has happened, is made
/// after `settle` as well. Each yield wakes the calling task, so in the root
/// future of a run it polls that future again by itself; a leaf that observes
/// whether a wake reaches the root future does not call it there.
pub async fn settle() {
    let runtime = ntex::rt::Handle::current();
    let begun = runtime.poll_count();
    let mut yields = 0;
    poll_fn(|cx| {
        let turned = runtime
            .poll_count()
            .zip(begun)
            .is_none_or(|(now, begun)| now - begun >= SETTLE_TURNS);
        if yields >= SETTLE_YIELDS && turned {
            return Poll::Ready(());
        }
        yields += 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// A second runtime thread of a scenario, made by [`worker`].
///
/// Dropping it before its future finishes drops the future on its thread,
/// unless that thread is blocked; the thread is never joined.
pub struct Worker<T> {
    outcome: oneshot::Receiver<thread::Result<Option<T>>>,
    _cancel: oneshot::Sender<()>,
}

/// Runs the future that `make` creates on a new ntex System, on a new
/// thread with the name of the calling thread, as [`run`] does, while the
/// calling thread goes on.
pub fn worker<T, F>(make: impl FnOnce() -> F + Send + 'static) -> Worker<T>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    let (cancel, cancelled) = oneshot::channel::<()>();
    let (sender, outcome) = oneshot::channel();
    start(
        bound(),
        move || {
            on_a_system(0, of_a_scenario(), move || async move {
                match select(pin!(make()), cancelled).await {
                    Either::Left((output, _)) => Some(output),
                    Either::Right(_) => None,
                }
            })
        },
        move |outcome| {
            let _ = sender.send(outcome);
        },
    );
    Worker {
        outcome,
        _cancel: cancel,
    }
}

impl<T> Worker<T> {
    /// Awaits the output of the future of the worker as the named step
    /// `step` of [`within`].
    ///
    /// # Panics
    ///
    /// As [`within`]; when the future panics, with the payload of that
    /// panic.
    pub async fn finished(mut self, step: &'static str) -> T {
        match within(step, &mut self.outcome).await {
            Ok(Ok(Some(output))) => output,
            Ok(Err(payload)) => panic::resume_unwind(payload),
            Ok(Ok(None)) => unreachable!("a worker is cancelled only when it drops"),
            Err(oneshot::Canceled) => {
                unreachable!("the thread of a worker sends its outcome before it ends")
            }
        }
    }
}
