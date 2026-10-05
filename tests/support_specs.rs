//! Specifications of the test support module: the temporary directories of
//! `support::root` and the runs of `support::runtime`.

mod support;

use leptos_ntex_unofficial::{Request, RequestAccessError, RequestRuntime};
use lets_expect::*;
use ntex::{rt::DefaultRuntime, web::test::TestRequest};
use std::{
    any::Any,
    collections::BTreeSet,
    io::ErrorKind,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::Barrier,
};
use support::{
    root::TempRoot,
    runtime::{run, run_with, run_with_limit_ms},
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

/// The number of directories that the leftover fixture creates at the paths
/// that follow a probe root. It is larger than the number of roots that the
/// other specifications of this file create, so that the roots they create
/// while the fixture runs leave a part of these paths to the root under test.
const LEFTOVERS: u64 = 256;

#[derive(Debug, PartialEq)]
struct BesideLeftovers {
    new_root: Found,
    the_new_root_is_a_leftover: bool,
    leftovers_with_their_entries_after_it_drops: usize,
}

/// A root created where directories, each with a file, already exist at
/// the paths that the counter gives out next.
fn beside_leftovers() -> BesideLeftovers {
    let base = TempRoot::new("support_specs_leftovers");
    let probe = TempRoot::new_in(&base, "leftover");
    let prefix = format!("leptos_ntex_leftover_{}_", std::process::id());
    let probed: u64 = probe
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(&prefix))
        .and_then(|counter| counter.parse().ok())
        .expect("the probe root is named by the fixture's pattern");
    let leftovers: Vec<PathBuf> = (probed + 1..=probed + LEFTOVERS)
        .map(|counter| base.join(format!("{prefix}{counter}")))
        .collect();
    for leftover in &leftovers {
        std::fs::create_dir(leftover).unwrap();
        std::fs::write(leftover.join("left.txt"), "left behind").unwrap();
    }
    let root = TempRoot::new_in(&base, "leftover");
    let new_root = found(&root);
    let the_new_root_is_a_leftover = leftovers.iter().any(|leftover| leftover == root.path());
    drop(root);
    BesideLeftovers {
        new_root,
        the_new_root_is_a_leftover,
        leftovers_with_their_entries_after_it_drops: leftovers
            .iter()
            .filter(|leftover| found(leftover) == Found::DirectoryWithEntries)
            .count(),
    }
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
/// runs with a limit of 50 ms and is released once the run has ended, so
/// that the thread it holds ends too.
fn a_run_of(subject: Subject) -> Ended<u8> {
    match subject {
        Subject::ReturningAValue => ended(|| run(|| async { 7 })),
        Subject::Panicking => ended(|| run(panicking_subject)),
        Subject::NeverWoken => {
            let (release, event) = futures::channel::oneshot::channel::<()>();
            let seen = ended(|| {
                run_with_limit_ms(50, move || async move {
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
                run_with_limit_ms(50, move || async move {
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
    ChosenWithoutARequestScope,
    ChosenWithARequestScope,
}

/// The result of registering a request inside a run on `runtime`.
fn registering_a_request(runtime: Runtime) -> Result<(), RequestAccessError> {
    let register =
        || async { Request::try_new(&TestRequest::default().to_http_request()).map(drop) };
    match runtime {
        Runtime::OfRun => run(register),
        Runtime::ChosenWithoutARequestScope => run_with(DefaultRuntime, register),
        Runtime::ChosenWithARequestScope => run_with(RequestRuntime::new(DefaultRuntime), register),
    }
}

/// The thread that a subject runs on, compared with the thread of the leaf.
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

    expect(beside_leftovers()) as a_path_taken_by_a_leftover_directory {
        to is_skipped_and_the_leftover_kept {
            equal(BesideLeftovers {
                new_root: Found::EmptyDirectory,
                the_new_root_is_a_leftover: false,
                leftovers_with_their_entries_after_it_drops: 256,
            })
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
            to fails_the_leaf_with_no_progress {
                equal(Ended::Failed("the specification made no progress within 50ms".to_owned()))
            }
        }
        when its_subject_blocks_its_runtime_thread {
            let subject = Subject::BlockingItsRuntimeThread;
            to fails_the_leaf_with_no_progress {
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
}
