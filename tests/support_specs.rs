//! Specifications of the test support module: the temporary directories of
//! `support::root`, the runs and named steps of `support::runtime` and the
//! gates of `support::gate`.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{FutureExt, channel::oneshot};
use leptos_ntex_unofficial::{Request, RequestAccessError, RequestRuntime};
use lets_expect::*;
use ntex::{rt::DefaultRuntime, web::test::TestRequest};
use std::{
    any::Any,
    cell::Cell,
    collections::BTreeSet,
    ffi::OsStr,
    io::ErrorKind,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use support::{
    gate::gate,
    root::TempRoot,
    runtime::{
        Limits, a_step_whose_event_comes_with_its_deadline, limits_from, run, run_with,
        run_with_deadline_ms, settle, within, worker,
    },
};

/// What a leaf finds at a path.
#[derive(Debug, PartialEq)]
enum Found {
    EmptyDirectory,
    DirectoryWithEntries,
    OtherEntry,
    Nothing,
}

fn found(path: &Path) -> Found {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Found::Nothing,
        Err(error) => panic!("cannot read {}: {error}", path.display()),
        Ok(entry) if !entry.is_dir() => Found::OtherEntry,
        Ok(_) => match std::fs::read_dir(path).unwrap().next() {
            None => Found::EmptyDirectory,
            Some(_) => Found::DirectoryWithEntries,
        },
    }
}

/// Gives `root` a file in a subdirectory.
fn fill(root: &Path) {
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join("nested").join("page.html"), "<p>page</p>").unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Base {
    SystemTemporaryDirectory,
    GivenDirectory,
}

/// What a new root is, and whether it lies directly in the directory it was
/// created in.
#[derive(Debug, PartialEq)]
struct Created {
    found: Found,
    in_the_requested_directory: bool,
}

fn created(base: Base) -> Created {
    let given = TempRoot::new("support_specs_base");
    let (root, requested) = match base {
        Base::SystemTemporaryDirectory => {
            (TempRoot::new("support_specs_created"), std::env::temp_dir())
        }
        Base::GivenDirectory => (
            TempRoot::new_in(&given, "support_specs_created"),
            given.to_path_buf(),
        ),
    };
    Created {
        found: found(&root),
        in_the_requested_directory: root.parent() == Some(requested.as_path()),
    }
}

/// What is at the path of a filled root after each of its `handles`
/// handles drops, in the order of the drops.
fn after_each_drop(handles: usize) -> Vec<Found> {
    let root = TempRoot::new("support_specs_drops");
    fill(&root);
    let path = root.to_path_buf();
    let mut handles: Vec<TempRoot> = std::iter::repeat_n(root, handles).collect();
    let mut seen = Vec::new();
    while let Some(handle) = handles.pop() {
        drop(handle);
        seen.push(found(&path));
    }
    seen
}

#[derive(Debug, PartialEq)]
struct AfterPanic {
    the_leaf_panicked: bool,
    found: Found,
}

/// What is at the path of a filled root after a leaf that holds it panics.
/// The leaf unwinds with `resume_unwind`, which does not run the panic hook,
/// so this unwind prints no panic message.
fn after_a_panic() -> AfterPanic {
    let mut path = None;
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let root = TempRoot::new("support_specs_panic");
        fill(&root);
        path = Some(root.to_path_buf());
        std::panic::resume_unwind(Box::new("the leaf fails while it holds its root"));
    }));
    AfterPanic {
        the_leaf_panicked: outcome.is_err(),
        found: found(&path.expect("the leaf created its root")),
    }
}

/// What already exists at a path that a root's counter gives.
#[derive(Clone, Copy, Debug)]
enum Leftover {
    DirectoryWithAFile,
    File,
}

#[derive(Debug, PartialEq)]
struct BesideLeftovers {
    new_root: Found,
    next_value_of_the_counter: u64,
    leftovers_after_it_drops: Vec<Found>,
}

/// How a root ends that `TempRoot::counting` creates with a counter from
/// zero, where `leftovers` entries of the kind `leftover` exist at the paths
/// of the first values of that counter.
fn beside_leftovers(leftovers: u64, leftover: Leftover) -> Ended<BesideLeftovers> {
    let base = TempRoot::new("support_specs_leftovers");
    let paths: Vec<PathBuf> = (0..leftovers)
        .map(|value| {
            base.join(format!(
                "leptos_ntex_leftover_{}_{value}",
                std::process::id()
            ))
        })
        .collect();
    for path in &paths {
        match leftover {
            Leftover::DirectoryWithAFile => {
                std::fs::create_dir(path).unwrap();
                std::fs::write(path.join("left.txt"), "left behind").unwrap();
            }
            Leftover::File => std::fs::write(path, "left behind").unwrap(),
        }
    }
    let counter = AtomicU64::new(0);
    ended(|| {
        let root = TempRoot::counting(&counter, &base, "leftover");
        let new_root = found(&root);
        drop(root);
        BesideLeftovers {
            new_root,
            next_value_of_the_counter: counter.load(Ordering::Relaxed),
            leftovers_after_it_drops: paths.iter().map(|path| found(path)).collect(),
        }
    })
}

/// Whether a root takes the path of a root of the same name that was
/// created in the same directory and removed before it.
fn takes_the_path_of_a_removed_root() -> bool {
    let base = TempRoot::new("support_specs_reuse");
    let removed = TempRoot::new_in(&base, "reuse").to_path_buf();
    let next = TempRoot::new_in(&base, "reuse");
    next.path() == removed
}

const THREADS: usize = 4;
const ROOTS_PER_THREAD: usize = 8;

/// The number of distinct empty directories among the roots that `THREADS`
/// threads, released together, create with one name in one directory,
/// `ROOTS_PER_THREAD` each, while all of them are alive.
fn distinct_directories_created_together() -> usize {
    let base = TempRoot::new("support_specs_together");
    let release = Barrier::new(THREADS);
    let roots: Vec<TempRoot> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|_| {
                scope.spawn(|| {
                    release.wait();
                    (0..ROOTS_PER_THREAD)
                        .map(|_| TempRoot::new_in(&base, "together"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    });
    roots
        .iter()
        .filter(|root| found(root) == Found::EmptyDirectory)
        .map(|root| root.to_path_buf())
        .collect::<BTreeSet<_>>()
        .len()
}

/// How a call ends, seen from the leaf that makes it.
#[derive(Debug, PartialEq)]
enum Ended<T> {
    Returned(T),
    Failed(String),
}

fn ended<T>(call: impl FnOnce() -> T) -> Ended<T> {
    match std::panic::catch_unwind(AssertUnwindSafe(call)) {
        Ok(value) => Ended::Returned(value),
        Err(payload) => Ended::Failed(panic_message(payload)),
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => (*message).to_owned(),
            Err(_) => "a panic whose payload is not a message".to_owned(),
        },
    }
}

#[derive(Clone, Copy, Debug)]
enum Subject {
    ReturningAValue,
    Panicking,
    NeverWoken,
    BlockingItsRuntimeThread,
}

/// A subject that unwinds with `resume_unwind`, which does not run the panic
/// hook, so its unwind prints no panic message.
async fn panicking_subject() -> u8 {
    std::panic::resume_unwind(Box::new("the subject fails"))
}

/// How a run of `subject` ends. A subject that does not finish by itself
/// runs with a step deadline of 25 ms, and so a run limit of 50 ms, and is
/// released once the run has ended, so that the thread it holds ends too.
fn a_run_of(subject: Subject) -> Ended<u8> {
    match subject {
        Subject::ReturningAValue => ended(|| run(|| async { 7 })),
        Subject::Panicking => ended(|| run(panicking_subject)),
        Subject::NeverWoken => {
            let (release, event) = futures::channel::oneshot::channel::<()>();
            let seen = ended(|| {
                run_with_deadline_ms(25, move || async move {
                    let _ = event.await;
                    7
                })
            });
            drop(release);
            seen
        }
        Subject::BlockingItsRuntimeThread => {
            let (release, event) = std::sync::mpsc::channel::<()>();
            let seen = ended(|| {
                run_with_deadline_ms(25, move || async move {
                    let _ = event.recv();
                    7
                })
            });
            drop(release);
            seen
        }
    }
}

fn two_runs() -> (u8, u8) {
    (run(|| async { 1 }), run(|| async { 2 }))
}

#[derive(Clone, Copy, Debug)]
enum Runtime {
    OfRun,
    OfAWorkerOfTheRun,
    ChosenWithoutARequestScope,
    ChosenWithARequestScope,
}

/// The result of registering a request inside a run on `runtime`.
fn registering_a_request(runtime: Runtime) -> Result<(), RequestAccessError> {
    let register =
        || async { Request::try_new(&TestRequest::default().to_http_request()).map(drop) };
    match runtime {
        Runtime::OfRun => run(register),
        Runtime::OfAWorkerOfTheRun => run(move || async move {
            worker(register)
                .finished("the worker registers a request")
                .await
        }),
        Runtime::ChosenWithoutARequestScope => run_with(DefaultRuntime, register),
        Runtime::ChosenWithARequestScope => run_with(RequestRuntime::new(DefaultRuntime), register),
    }
}

#[derive(Debug, PartialEq)]
struct ThreadOfARun {
    named_as_the_leaf_thread: bool,
    the_leaf_thread: bool,
}

fn the_thread_of_a_run() -> ThreadOfARun {
    let leaf = std::thread::current();
    let (name, id) = run(|| async {
        let thread = std::thread::current();
        (thread.name().map(str::to_owned), thread.id())
    });
    ThreadOfARun {
        named_as_the_leaf_thread: name.as_deref() == leaf.name(),
        the_leaf_thread: id == leaf.id(),
    }
}

/// The thread that a worker of a run runs on, compared with the thread of
/// the leaf and with the thread of the run.
#[derive(Debug, PartialEq)]
struct ThreadOfAWorker {
    named_as_the_leaf_thread: bool,
    the_leaf_thread: bool,
    the_thread_of_the_run: bool,
}

fn the_thread_of_a_worker() -> ThreadOfAWorker {
    let leaf = std::thread::current();
    let (subject, of_the_run) = run(|| async {
        let of_the_run = std::thread::current().id();
        let subject = worker(|| async { std::thread::current() })
            .finished("the worker reports its thread")
            .await;
        (subject, of_the_run)
    });
    ThreadOfAWorker {
        named_as_the_leaf_thread: subject.name() == leaf.name(),
        the_leaf_thread: subject.id() == leaf.id(),
        the_thread_of_the_run: subject.id() == of_the_run,
    }
}

/// How the limits of the waits that a value of the deadline variable gives
/// come out.
fn limits_for(value: Option<&'static str>) -> Ended<Limits> {
    ended(|| limits_from(value.map(OsStr::new)))
}

/// The step deadline of the runs of the named steps below, whose root
/// future begins its step. Their run limit is twice it, and the leaves below
/// expect a step that never happens to fail by its name.
const STEP_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug)]
enum Step {
    AnEventThatHappens,
    AnEventThatNeverHappens,
    AnEventAtTheDeadline,
    AnArrivalAtAGate,
    AnArrivalAtAGateAwaitedByBlocking,
    TheEndOfAWorker,
}

/// How a run ends whose root future awaits `step` as a named step, with a
/// step deadline of `STEP_MS`. A participant that never arrives keeps its
/// pass until the run ends.
fn awaiting(step: Step) -> Ended<u8> {
    ended(|| {
        run_with_deadline_ms(STEP_MS, move || async move {
            match step {
                Step::AnEventThatHappens => within("the ready event", async { 7 }).await,
                Step::AnEventThatNeverHappens => {
                    within("the awaited event", futures::future::pending()).await
                }
                Step::AnEventAtTheDeadline => {
                    a_step_whose_event_comes_with_its_deadline("the event at the deadline").await;
                    7
                }
                Step::AnArrivalAtAGate => {
                    let (mut gate, _pass) = gate();
                    gate.reached("the participant arrives").await;
                    7
                }
                Step::AnArrivalAtAGateAwaitedByBlocking => {
                    let (mut gate, _pass) = gate();
                    gate.reached_blocking("the participant arrives at the blocking gate");
                    7
                }
                Step::TheEndOfAWorker => {
                    worker(futures::future::pending::<u8>)
                        .finished("the worker finishes")
                        .await
                }
            }
        })
    })
}

#[derive(Clone, Copy, Debug)]
enum Participant {
    TaskOfTheRun,
    Thread,
    Worker,
}

#[derive(Clone, Copy, Debug)]
enum Release {
    Opened,
    DroppedByAFailingLeaf,
}

/// The order of what happens at a gate.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AtTheGate {
    /// The specification saw the participant arrive, and settled.
    Arrived,
    /// The participant went through.
    Passed,
}

/// What happens when `participant` goes through a gate that the
/// specification releases by `release`, once it has seen the participant
/// arrive and settled.
fn passage(participant: Participant, release: Release) -> Ended<Vec<AtTheGate>> {
    ended(|| {
        run(move || async move {
            let log = Arc::new(Mutex::new(Vec::new()));
            let (mut gate, pass) = gate();
            let (passed, passage) = oneshot::channel::<()>();
            let participant_log = Arc::clone(&log);
            let report = move || {
                participant_log.lock().unwrap().push(AtTheGate::Passed);
                let _ = passed.send(());
            };
            let _worker = match participant {
                Participant::TaskOfTheRun => {
                    ntex::rt::spawn(async move {
                        pass.through().await;
                        report();
                    });
                    None
                }
                Participant::Thread => {
                    std::thread::spawn(move || {
                        pass.through_blocking();
                        report();
                    });
                    None
                }
                Participant::Worker => Some(worker(move || async move {
                    pass.through().await;
                    report();
                })),
            };
            gate.reached("the participant arrives").await;
            settle().await;
            log.lock().unwrap().push(AtTheGate::Arrived);
            match release {
                Release::Opened => gate.open(),
                Release::DroppedByAFailingLeaf => {
                    let leaf = AssertUnwindSafe(async move {
                        let _gate = gate;
                        std::panic::resume_unwind(Box::new("the leaf fails"))
                    });
                    let failed = leaf.catch_unwind().await;
                    assert!(failed.is_err(), "the leaf fails while it holds the gate");
                }
            }
            within("the participant passes", passage)
                .await
                .expect("the participant reports its passage");
            log.lock().unwrap().clone()
        })
    })
}

#[derive(Clone, Copy, Debug)]
enum Work {
    ReturningAValue,
    Panicking,
}

/// How a run ends that awaits a worker of `work`.
fn a_worker_doing(work: Work) -> Ended<u8> {
    ended(|| {
        run(move || async move {
            match work {
                Work::ReturningAValue => {
                    worker(|| async { 7 }).finished("the worker returns").await
                }
                Work::Panicking => {
                    worker(panicking_subject)
                        .finished("the worker panics")
                        .await
                }
            }
        })
    })
}

/// Sends on its channel when it drops.
struct SendsWhenDropped(Option<oneshot::Sender<()>>);

impl Drop for SendsWhenDropped {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

/// Whether the future of a worker that never finishes is dropped once the
/// specification drops the worker.
fn dropping_a_worker() -> Ended<bool> {
    ended(|| {
        run(|| async {
            let (sender, dropped) = oneshot::channel();
            let guard = SendsWhenDropped(Some(sender));
            let worker = worker(move || async move {
                let _guard = guard;
                futures::future::pending::<()>().await
            });
            drop(worker);
            within("the future of the dropped worker drops", dropped)
                .await
                .is_ok()
        })
    })
}

#[derive(Clone, Copy, Debug)]
enum Spawned {
    FinishingOnItsFirstPoll,
    FinishingAfterEightYields,
    WaitingForAnEventNeverSent,
    YieldingForever,
}

/// Yields to the runtime once.
async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
}

/// Whether a task of `spawned`, spawned by the root future of a run, has
/// finished when `settle` returns in that root future.
fn finished_after_settle(spawned: Spawned) -> bool {
    run(move || async move {
        let finished = Rc::new(Cell::new(false));
        let done = Rc::clone(&finished);
        let (_never_sent, event) = oneshot::channel::<()>();
        ntex::rt::spawn(async move {
            match spawned {
                Spawned::FinishingOnItsFirstPoll => {}
                Spawned::FinishingAfterEightYields => {
                    for _ in 0..8 {
                        yield_once().await;
                    }
                }
                Spawned::WaitingForAnEventNeverSent => {
                    let _ = event.await;
                }
                Spawned::YieldingForever => loop {
                    yield_once().await;
                },
            }
            done.set(true);
        });
        settle().await;
        finished.get()
    })
}

lets_expect! {
    expect(created(base)) as a_new_root {
        let base = Base::SystemTemporaryDirectory;
        to is_an_empty_directory_in_the_system_temporary_directory {
            equal(Created { found: Found::EmptyDirectory, in_the_requested_directory: true })
        }
        when it_is_created_in_a_given_directory {
            let base = Base::GivenDirectory;
            to is_an_empty_directory_in_that_directory {
                equal(Created { found: Found::EmptyDirectory, in_the_requested_directory: true })
            }
        }
    }

    expect(after_each_drop(handles)) as a_root_whose_last_handle_drops {
        let handles = 1;
        to removes_its_directory { equal(vec![Found::Nothing]) }
        when clones_of_it_were_made {
            let handles = 3;
            to keeps_its_directory_until_the_last_clone_drops {
                equal(vec![Found::DirectoryWithEntries, Found::DirectoryWithEntries, Found::Nothing])
            }
        }
    }

    expect(after_a_panic()) as a_panicking_leaf {
        to still_removes_its_root {
            equal(AfterPanic { the_leaf_panicked: true, found: Found::Nothing })
        }
    }

    expect(beside_leftovers(leftovers, leftover)) as a_root_whose_first_path_is_taken {
        let leftovers = 1;
        let leftover = Leftover::DirectoryWithAFile;
        to is_created_at_the_next_path_and_leaves_the_leftover {
            equal(Ended::Returned(BesideLeftovers {
                new_root: Found::EmptyDirectory,
                next_value_of_the_counter: 2,
                leftovers_after_it_drops: vec![Found::DirectoryWithEntries],
            }))
        }
        when several_paths_in_a_row_are_taken {
            let leftovers = 3;
            to is_created_at_the_first_free_path_and_leaves_the_leftovers {
                equal(Ended::Returned(BesideLeftovers {
                    new_root: Found::EmptyDirectory,
                    next_value_of_the_counter: 4,
                    leftovers_after_it_drops: vec![
                        Found::DirectoryWithEntries,
                        Found::DirectoryWithEntries,
                        Found::DirectoryWithEntries,
                    ],
                }))
            }
        }
        when the_entry_at_the_path_is_a_file {
            let leftover = Leftover::File;
            to is_created_at_the_next_path_and_leaves_the_file {
                equal(Ended::Returned(BesideLeftovers {
                    new_root: Found::EmptyDirectory,
                    next_value_of_the_counter: 2,
                    leftovers_after_it_drops: vec![Found::OtherEntry],
                }))
            }
        }
    }

    expect(takes_the_path_of_a_removed_root()) as a_root_created_after_another_was_removed {
        to takes_a_path_of_its_own { equal(false) }
    }

    expect(distinct_directories_created_together()) as roots_created_together_on_several_threads {
        to get_a_directory_each { equal(32) }
    }

    expect(a_run_of(subject)) as a_run {
        let subject = Subject::ReturningAValue;
        to returns_the_value_of_its_subject { equal(Ended::Returned(7)) }
        when its_subject_panics {
            let subject = Subject::Panicking;
            to fails_the_leaf_with_the_message_of_the_subject {
                equal(Ended::Failed("the subject fails".to_owned()))
            }
        }
        when its_subject_is_never_woken {
            let subject = Subject::NeverWoken;
            to fails_the_leaf_at_twice_the_step_deadline {
                equal(Ended::Failed("the specification made no progress within 50ms".to_owned()))
            }
        }
        when its_subject_blocks_its_runtime_thread {
            let subject = Subject::BlockingItsRuntimeThread;
            to fails_the_leaf_at_twice_the_step_deadline {
                equal(Ended::Failed("the specification made no progress within 50ms".to_owned()))
            }
        }
    }

    expect(two_runs()) as two_runs_in_one_leaf {
        to both_complete { equal((1, 2)) }
    }

    expect(registering_a_request(runtime)) as a_request_registered_in_a_run {
        let runtime = Runtime::OfRun;
        to is_registered_in_the_request_scope_of_the_run { equal(Ok(())) }
        when it_is_registered_in_a_worker_of_the_run {
            let runtime = Runtime::OfAWorkerOfTheRun;
            to is_registered_in_the_request_scope_of_the_worker { equal(Ok(())) }
        }
        when the_leaf_chooses_a_runtime_without_a_request_scope {
            let runtime = Runtime::ChosenWithoutARequestScope;
            to is_refused_for_the_missing_scope { equal(Err(RequestAccessError::MissingScope)) }
        }
        when the_leaf_chooses_a_runtime_with_a_request_scope {
            let runtime = Runtime::ChosenWithARequestScope;
            to is_registered_in_that_scope { equal(Ok(())) }
        }
    }

    expect(the_thread_of_a_run()) as the_thread_of_a_run {
        to is_another_thread_with_the_name_of_the_leaf_thread {
            equal(ThreadOfARun { named_as_the_leaf_thread: true, the_leaf_thread: false })
        }
    }

    expect(the_thread_of_a_worker()) as the_thread_of_a_worker {
        to is_a_thread_of_its_own_with_the_name_of_the_leaf_thread {
            equal(ThreadOfAWorker {
                named_as_the_leaf_thread: true,
                the_leaf_thread: false,
                the_thread_of_the_run: false,
            })
        }
    }

    expect(limits_for(value)) as the_limits_of_the_waits {
        let value = None;
        to are_a_step_of_30_s_and_a_run_of_twice_that {
            equal(Ended::Returned(Limits { step_ms: 30_000, run_ms: 60_000 }))
        }
        when the_deadline_variable_is_a_number_of_milliseconds {
            let value = Some("5000");
            to are_that_step_and_a_run_of_twice_that {
                equal(Ended::Returned(Limits { step_ms: 5_000, run_ms: 10_000 }))
            }
            when it_has_a_plus_sign {
                let value = Some("+5000");
                to are_that_step_and_a_run_of_twice_that {
                    equal(Ended::Returned(Limits { step_ms: 5_000, run_ms: 10_000 }))
                }
            }
            when it_is_the_least_one {
                let value = Some("1");
                to are_that_step_and_a_run_of_twice_that {
                    equal(Ended::Returned(Limits { step_ms: 1, run_ms: 2 }))
                }
            }
            when it_is_the_greatest_one_whose_double_fits {
                let value = Some("9223372036854775807");
                to are_that_step_and_a_run_of_twice_that {
                    equal(Ended::Returned(Limits {
                        step_ms: 9_223_372_036_854_775_807,
                        run_ms: 18_446_744_073_709_551_614,
                    }))
                }
            }
        }
        when the_deadline_variable_is_zero {
            let value = Some("0");
            to are_refused_with_the_values_the_variable_takes {
                equal(Ended::Failed("LEPTOS_NTEX_TEST_DEADLINE_MS takes a number of milliseconds from 1 to 9223372036854775807, not \"0\"".to_owned()))
            }
        }
        when the_deadline_variable_is_a_number_whose_double_does_not_fit {
            let value = Some("9223372036854775808");
            to are_refused_with_the_values_the_variable_takes {
                equal(Ended::Failed("LEPTOS_NTEX_TEST_DEADLINE_MS takes a number of milliseconds from 1 to 9223372036854775807, not \"9223372036854775808\"".to_owned()))
            }
        }
        when the_deadline_variable_is_not_a_number {
            let value = Some("5s");
            to are_refused_with_the_values_the_variable_takes {
                equal(Ended::Failed("LEPTOS_NTEX_TEST_DEADLINE_MS takes a number of milliseconds from 1 to 9223372036854775807, not \"5s\"".to_owned()))
            }
        }
        when the_deadline_variable_is_empty {
            let value = Some("");
            to are_refused_with_the_values_the_variable_takes {
                equal(Ended::Failed("LEPTOS_NTEX_TEST_DEADLINE_MS takes a number of milliseconds from 1 to 9223372036854775807, not \"\"".to_owned()))
            }
        }
    }

    expect(awaiting(Step::AnEventThatHappens)) as a_step_that_happens {
        to returns_the_output_of_its_event { equal(Ended::Returned(7)) }
    }

    expect(awaiting(step)) as a_step_that_never_happens {
        let step = Step::AnEventThatNeverHappens;
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the awaited event: no progress within 2s".to_owned()))
        }
        when it_is_the_arrival_at_a_gate {
            let step = Step::AnArrivalAtAGate;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the participant arrives: no progress within 2s".to_owned()))
            }
        }
        when it_is_the_arrival_at_a_gate_awaited_by_blocking {
            let step = Step::AnArrivalAtAGateAwaitedByBlocking;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed(
                    "the participant arrives at the blocking gate: no progress within 2s".to_owned(),
                ))
            }
        }
        when it_is_the_end_of_a_worker {
            let step = Step::TheEndOfAWorker;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the worker finishes: no progress within 2s".to_owned()))
            }
        }
    }

    expect(awaiting(Step::AnEventAtTheDeadline)) as a_step_whose_event_comes_with_its_deadline {
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the event at the deadline: no progress within 2s".to_owned()))
        }
    }

    expect(passage(participant, Release::Opened)) as a_participant_at_a_gate {
        let participant = Participant::TaskOfTheRun;
        to passes_only_once_the_gate_opens {
            equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
        }
        when it_is_a_thread {
            let participant = Participant::Thread;
            to passes_when_the_gate_opens {
                equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
            }
        }
        when it_runs_on_a_worker {
            let participant = Participant::Worker;
            to passes_when_the_gate_opens {
                equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
            }
        }
    }

    expect(passage(participant, Release::DroppedByAFailingLeaf)) as a_gate_dropped_by_a_failing_leaf {
        let participant = Participant::TaskOfTheRun;
        to releases_its_participant {
            equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
        }
        when the_participant_is_a_thread {
            let participant = Participant::Thread;
            to releases_its_participant {
                equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
            }
        }
        when the_participant_runs_on_a_worker {
            let participant = Participant::Worker;
            to releases_its_participant {
                equal(Ended::Returned(vec![AtTheGate::Arrived, AtTheGate::Passed]))
            }
        }
    }

    expect(a_worker_doing(work)) as a_worker {
        let work = Work::ReturningAValue;
        to gives_the_output_of_its_future { equal(Ended::Returned(7)) }
        when its_future_panics {
            let work = Work::Panicking;
            to fails_the_leaf_with_the_message_of_the_future {
                equal(Ended::Failed("the subject fails".to_owned()))
            }
        }
    }

    expect(dropping_a_worker()) as a_worker_dropped_before_its_future_finishes {
        to drops_its_future { equal(Ended::Returned(true)) }
    }

    expect(finished_after_settle(spawned)) as a_task_spawned_before_settle {
        let spawned = Spawned::FinishingOnItsFirstPoll;
        to has_finished_when_settle_returns { equal(true) }
        when it_finishes_after_eight_yields {
            let spawned = Spawned::FinishingAfterEightYields;
            to has_finished_when_settle_returns { equal(true) }
        }
        when it_waits_for_an_event_never_sent {
            let spawned = Spawned::WaitingForAnEventNeverSent;
            to has_not_finished_when_settle_returns { equal(false) }
        }
        when it_yields_forever {
            let spawned = Spawned::YieldingForever;
            to has_not_finished_when_settle_returns { equal(false) }
        }
    }
}
