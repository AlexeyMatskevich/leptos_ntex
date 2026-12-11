//! What a spawn through `any_spawner` does in a future that ntex polls on
//! the thread of a System or of an Arbiter, when the application installed
//! the Tokio executor of `any_spawner` with `Executor::init_tokio` before the
//! adapter tried to install its own.
//!
//! The executor of `any_spawner` is installed once per process, so each case
//! runs in a fresh child process: the parent re-executes this binary with the
//! role [`process_role`] and the case, and the child installs the Tokio
//! executor, sees `try_init_executor` refuse, spawns one task on the thread
//! of the case and prints the [`Outcome`]. The outcome that is due depends on
//! the backend of ntex in this build, so the file is run without features and
//! with `--features ntex/tokio`.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::channel::oneshot;
use lets_expect::*;
use std::{
    panic::{self, AssertUnwindSafe},
    thread::{self, ThreadId},
};
use support::process;
use support::runtime::{happened, run_expecting_panics, within};
use support::thread_end::{Backend, backend};

/// The spawn of a case.
#[derive(Clone, Copy, Debug)]
enum Task {
    /// `leptos::task::spawn`, which takes a `Send` future.
    Send,
    /// `leptos::task::spawn_local`.
    Local,
}

/// The thread of ntex on which a case spawns its task.
#[derive(Clone, Copy, Debug)]
enum Thread {
    /// The thread of the System of the run.
    OfTheSystem,
    /// The thread of an `Arbiter` of that System, as the workers of a server
    /// of ntex have.
    OfAnArbiter,
}

/// What the spawn of a case did.
#[derive(Debug)]
enum Outcome {
    SpawnPanics,
    TaskRunsOnTheThreadOfTheSpawn,
    TaskRunsOnAnotherThread,
    TaskDoesNotRunWithinTheStepDeadline,
}

/// A spawn on one thread, before its task is awaited.
enum Spawned {
    /// The call of the spawn panicked.
    Panicked,
    /// The call returned; the task sends to `polled` the thread that polls it.
    Returned {
        spawner: ThreadId,
        polled: oneshot::Receiver<ThreadId>,
    },
}

/// Spawns `task` on this thread, catching a panic of the call.
fn spawn_on_this_thread(task: Task) -> Spawned {
    let spawner = thread::current().id();
    let (sent, polled) = oneshot::channel();
    let send_the_polling_thread = async move {
        let _ = sent.send(thread::current().id());
    };
    let call = support::panics::quiet(|| {
        panic::catch_unwind(AssertUnwindSafe(|| match task {
            Task::Send => leptos::task::spawn(send_the_polling_thread),
            Task::Local => leptos::task::spawn_local(send_the_polling_thread),
        }))
    });
    match call {
        Ok(()) => Spawned::Returned { spawner, polled },
        Err(_) => Spawned::Panicked,
    }
}

/// Waits for the task of `spawned` for at most the step deadline.
async fn outcome_of(spawned: Spawned) -> Outcome {
    let Spawned::Returned { spawner, polled } = spawned else {
        return Outcome::SpawnPanics;
    };
    match happened("the task sends the thread that polls it", polled).await {
        Ok(Ok(polling)) if polling == spawner => Outcome::TaskRunsOnTheThreadOfTheSpawn,
        Ok(Ok(_)) => Outcome::TaskRunsOnAnotherThread,
        Ok(Err(oneshot::Canceled)) | Err(_) => Outcome::TaskDoesNotRunWithinTheStepDeadline,
    }
}

/// In the child: installs the Tokio executor of `any_spawner`, then plays
/// the spawn of `case` and prints its outcome.
fn scenario(case: &str) {
    let (task, thread) = match case {
        "Send OfTheSystem" => (Task::Send, Thread::OfTheSystem),
        "Local OfTheSystem" => (Task::Local, Thread::OfTheSystem),
        "Send OfAnArbiter" => (Task::Send, Thread::OfAnArbiter),
        "Local OfAnArbiter" => (Task::Local, Thread::OfAnArbiter),
        _ => panic!("this spec has no case named {case}"),
    };
    any_spawner::Executor::init_tokio()
        .expect("the child installs the Tokio executor of any_spawner first");
    assert!(
        matches!(
            adapter::try_init_executor(),
            Err(any_spawner::ExecutorError::AlreadySet)
        ),
        "the adapter finds the Tokio executor installed"
    );
    // A spawn that panics on the thread of the run is the one panic that
    // begins there.
    let panics = match (backend(), thread) {
        (Backend::Neon, Thread::OfTheSystem) => 1,
        (Backend::Neon, Thread::OfAnArbiter) | (Backend::Tokio, _) => 0,
    };
    let outcome = run_expecting_panics(panics, move || async move {
        match thread {
            Thread::OfTheSystem => outcome_of(spawn_on_this_thread(task)).await,
            Thread::OfAnArbiter => {
                let mut arbiter = ntex::rt::Arbiter::new();
                let spawned = within(
                    "the arbiter spawns the task",
                    arbiter
                        .handle()
                        .spawn(async move { spawn_on_this_thread(task) }),
                )
                .await
                .expect("the job of the arbiter returns");
                let outcome = outcome_of(spawned).await;
                arbiter.stop();
                arbiter.join().expect("the thread of the arbiter returns");
                outcome
            }
        }
    });
    process::observed(outcome);
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

/// The outcome that the child printed for a spawn of `task` on `thread`.
fn spawn_of(task: Task, thread: Thread) -> String {
    process::fresh("process_role", &format!("{task:?} {thread:?}")).observation
}

/// The outcome that is due on the backend of this build: Neon enters no Tokio
/// runtime, and the Tokio backend polls the futures of a System and of an
/// Arbiter inside a Tokio runtime and a `LocalSet`.
fn due_on_this_backend() -> String {
    match backend() {
        Backend::Neon => String::from("SpawnPanics"),
        Backend::Tokio => String::from("TaskRunsOnTheThreadOfTheSpawn"),
    }
}

lets_expect! {
    expect(spawn_of(task, thread)) as a_spawn_after_init_tokio_on_a_thread_of_ntex {
        let task = Task::Send;
        let thread = Thread::OfTheSystem;

        to panics_under_neon_and_runs_on_its_thread_under_tokio { equal(due_on_this_backend()) }
        when the_task_is_local {
            let task = Task::Local;
            to panics_under_neon_and_runs_on_its_thread_under_tokio { equal(due_on_this_backend()) }
        }
        when the_thread_is_one_of_an_arbiter {
            let thread = Thread::OfAnArbiter;
            to panics_under_neon_and_runs_on_its_thread_under_tokio { equal(due_on_this_backend()) }
            when the_task_is_local {
                let task = Task::Local;
                to panics_under_neon_and_runs_on_its_thread_under_tokio { equal(due_on_this_backend()) }
            }
        }
    }
}
