//! Runs of a specification on an ntex runtime.

use std::{
    future::Future,
    panic::{self, AssertUnwindSafe},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

/// The limit of [`run_with`].
const LIMIT: Duration = Duration::from_secs(60);

/// Runs the future that `make` creates on a new ntex System, built for
/// testing, whose Runner is `RequestRuntime` around ntex's default runtime,
/// and returns its output. As [`run_with`] otherwise.
pub fn run<T, F>(make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    run_with(
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
        make,
    )
}

/// Runs the future that `make` creates on a new ntex System, built for
/// testing with `runner`, and returns its output.
///
/// `make` and the System run on a new thread that has the name of the
/// calling thread; the calling thread only waits for the outcome. No timer
/// runs on the System for this wait, so a run whose future is never woken
/// and a run that blocks its thread fail the same way.
///
/// # Panics
///
/// When the future panics, the calling thread resumes that panic with its
/// payload. When no outcome arrives within `LIMIT`, the calling thread
/// panics with the message `the specification made no progress within
/// {limit:?}`, where `limit` is that [`Duration`]; the thread of the run is
/// left behind.
pub fn run_with<R, T, F>(runner: R, make: impl FnOnce() -> F + Send + 'static) -> T
where
    R: ntex::rt::Runner,
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    watched(LIMIT, runner, make)
}

/// [`run`] with a limit of `limit` milliseconds instead of `LIMIT`, for the
/// specifications of this module.
#[doc(hidden)]
pub fn run_with_limit_ms<T, F>(limit: u64, make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    watched(
        Duration::from_millis(limit),
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
        make,
    )
}

fn watched<R, T, F>(limit: Duration, runner: R, make: impl FnOnce() -> F + Send + 'static) -> T
where
    R: ntex::rt::Runner,
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    let (sender, outcome) = mpsc::sync_channel(1);
    let mut helper = thread::Builder::new();
    if let Some(name) = thread::current().name() {
        helper = helper.name(name.to_owned());
    }
    helper
        .spawn(move || {
            let _ = sender.send(panic::catch_unwind(AssertUnwindSafe(|| {
                ntex::rt::System::build()
                    .testing()
                    .ping_interval(0)
                    .build(runner)
                    .block_on(make())
            })));
        })
        .expect("cannot spawn the thread of a run");
    match outcome.recv_timeout(limit) {
        Ok(Ok(output)) => output,
        Ok(Err(payload)) => panic::resume_unwind(payload),
        Err(RecvTimeoutError::Timeout) => {
            panic!("the specification made no progress within {limit:?}")
        }
        Err(RecvTimeoutError::Disconnected) => {
            unreachable!("the thread of a run sends its outcome before it ends")
        }
    }
}
