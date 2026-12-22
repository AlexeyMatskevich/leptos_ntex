//! Specifications of the test support module: the runs and named steps of
//! `support::runtime`, the gates of `support::gate`, the requests and
//! snapshots of `support::http`, the assertion over unordered collections of
//! `support::collection`, the peers and the server of `support::wire`, the
//! WebSocket frames of `support::ws`, the bounded blocking work and attempts of
//! `support::blocking`, the child processes of `support::process`, the
//! FIFOs of `support::fifo`, the permission bits of `support::mode`, the
//! sockets of `support::socket`, the roots of `support::root` and the sites
//! that `support::taken` lays out.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{FutureExt, channel::oneshot};
use leptos_ntex_unofficial::{Request, RequestAccessError, RequestRuntime};
use lets_expect::*;
use ntex::{
    SharedCfg,
    codec::BytesCodec,
    http::HttpServiceConfig,
    io::{Io, testing::IoTest},
    rt::DefaultRuntime,
    util::{Bytes, BytesMut},
    web::{App, HttpRequest, HttpResponse, test::TestRequest},
    ws::{OpCode, Parser},
};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    ffi::OsStr,
    fs::File,
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use support::{
    blocking::{
        Attempt, Contention, answered, attempt_while_each_held, attempt_while_held, bounded,
    },
    gate::{Pass, gate},
    http::{self, Call, Head, Snapshot},
    process::{self, Ending, Report},
    root::TempRoot,
    runtime::{
        Limits, a_step_whose_event_comes_with_its_deadline, happened, limits_from, run,
        run_expecting_panics, run_with, run_with_deadline_ms, settle,
        whether_a_step_whose_event_comes_with_its_deadline_happened, with_step_deadline_ms, within,
        worker,
    },
    thread_end::on_a_thread,
    wire::{self, Body, End, Framing, MemoryPeer, TcpPeer, Version},
    ws::{self, Frame},
};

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

/// Where the panics of a subject begin, each caught where it begins.
#[derive(Clone, Copy, Debug)]
enum CaughtPanics {
    /// Nowhere: the subject does not panic.
    None,
    /// Once on the thread of the run.
    OnceOnTheThreadOfTheRun,
    /// Once on a thread that the subject starts and joins.
    OnceOnAnotherThread,
    /// Once on the thread of a worker of the run.
    OnceOnTheThreadOfAWorker,
}

/// Panics, and catches the panic, on this thread.
fn a_caught_panic() {
    let _ = std::panic::catch_unwind(|| panic!("caught by the subject"));
}

/// How a run that declares `declared` panics ends when its subject panics
/// as `caught` says, and then returns 7.
fn a_run_in_which(caught: CaughtPanics, declared: usize) -> Ended<u8> {
    ended(|| {
        run_expecting_panics(declared, move || async move {
            match caught {
                CaughtPanics::None => {}
                CaughtPanics::OnceOnTheThreadOfTheRun => a_caught_panic(),
                CaughtPanics::OnceOnAnotherThread => {
                    std::thread::spawn(a_caught_panic).join().unwrap();
                }
                CaughtPanics::OnceOnTheThreadOfAWorker => {
                    worker(|| async { a_caught_panic() })
                        .finished("the worker returns")
                        .await;
                }
            }
            7
        })
    })
}

/// What each of two runs in one leaf returned.
#[derive(Debug, PartialEq)]
struct TwoRuns {
    /// The value of the first run.
    first: u8,
    /// The value of the second run.
    second: u8,
}

fn two_runs() -> TwoRuns {
    TwoRuns {
        first: run(|| async { 1 }),
        second: run(|| async { 2 }),
    }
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

/// The step deadline of the named steps below, whose root future begins its
/// step. The leaves below expect a step that never happens to fail by its
/// name.
const STEP_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug)]
enum Step {
    AnEventThatHappens,
    AnEventThatNeverHappens,
    AnEventAtTheDeadline,
    AnArrivalAtAGate,
    AnArrivalAtAGateAwaitedByBlocking,
    TheEndOfAWorker,
    BlockingWork,
    TheEndOfAThreadOfTheSpecification,
}

/// Holds a pass and goes through it when it is dropped.
struct WaitsAsItsThreadEnds(Option<Pass>);

impl Drop for WaitsAsItsThreadEnds {
    fn drop(&mut self) {
        if let Some(pass) = self.0.take() {
            pass.through_blocking();
        }
    }
}

thread_local! {
    static LEFT_TO_THE_END_OF_THE_THREAD: RefCell<Option<WaitsAsItsThreadEnds>> =
        const { RefCell::new(None) };
}

/// How a run with a step deadline of [`RUN_STEP_MS`] ends whose root future
/// awaits `step` as a named step, with a step deadline of `STEP_MS`. A
/// participant that never arrives keeps its pass until the run ends.
fn awaiting(step: Step) -> Ended<u8> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || {
            with_step_deadline_ms(STEP_MS, async move {
                match step {
                    Step::AnEventThatHappens => within("the ready event", async { 7 }).await,
                    Step::AnEventThatNeverHappens => {
                        within("the awaited event", futures::future::pending()).await
                    }
                    Step::AnEventAtTheDeadline => {
                        a_step_whose_event_comes_with_its_deadline("the event at the deadline")
                            .await;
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
                    Step::BlockingWork => {
                        let (_gate, pass) = gate();
                        bounded("the blocking work", move || {
                            pass.through_blocking();
                            7
                        })
                    }
                    Step::TheEndOfAThreadOfTheSpecification => {
                        let (_gate, pass) = gate();
                        on_a_thread(Box::new(move || {
                            LEFT_TO_THE_END_OF_THE_THREAD.with(|left| {
                                *left.borrow_mut() = Some(WaitsAsItsThreadEnds(Some(pass)));
                            });
                        }));
                        7
                    }
                }
            })
        })
    })
}

/// When the event of a step whose outcome a leaf reads comes.
#[derive(Clone, Copy, Debug)]
enum AwaitedEvent {
    /// At once, with the output 7.
    Comes,
    /// Never.
    NeverComes,
    /// At the step deadline itself.
    ComesWithTheDeadline,
}

/// How [`happened`] ends for `event`, in a run whose steps have a step
/// deadline of `STEP_MS`.
fn a_happening_of(event: AwaitedEvent) -> Ended<Result<u8, String>> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || {
            with_step_deadline_ms(STEP_MS, async move {
                match event {
                    AwaitedEvent::Comes => happened("the ready event", async { 7 }).await,
                    AwaitedEvent::NeverComes => {
                        happened("the awaited event", futures::future::pending()).await
                    }
                    AwaitedEvent::ComesWithTheDeadline => {
                        whether_a_step_whose_event_comes_with_its_deadline_happened(
                            "the event at the deadline",
                        )
                        .await
                        .map(|()| 7)
                    }
                }
            })
        })
    })
}

/// What blocking work of a leaf does.
#[derive(Clone, Copy, Debug)]
enum BlockingWork {
    /// Returns 7.
    Returns,
    /// Panics with the message `the work fails`.
    Panics,
}

/// How [`bounded`] ends for `work`.
fn blocking_work(work: BlockingWork) -> Ended<u8> {
    ended(|| {
        bounded("the work", move || match work {
            BlockingWork::Returns => 7,
            BlockingWork::Panics => std::panic::resume_unwind(Box::new("the work fails")),
        })
    })
}

/// What work whose answer a leaf reads does.
#[derive(Clone, Copy, Debug)]
enum AnsweredWork {
    /// Returns 7.
    Returns,
    /// Does not return.
    DoesNotReturn,
    /// Panics with the message `the work fails`.
    Panics,
}

/// How [`answered`] ends for `work`, in a run whose steps have a step
/// deadline of `STEP_MS`. Work that does not return keeps its pass until
/// the run ends.
fn an_answer_of(work: AnsweredWork) -> Ended<Result<u8, String>> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || {
            with_step_deadline_ms(STEP_MS, async move {
                let (_gate, pass) = gate();
                answered("the answered work", move || match work {
                    AnsweredWork::Returns => 7,
                    AnsweredWork::DoesNotReturn => {
                        pass.through_blocking();
                        7
                    }
                    AnsweredWork::Panics => std::panic::resume_unwind(Box::new("the work fails")),
                })
            })
        })
    })
}

/// Whether the process of the leaf was marked, as a leaf marks its own
/// process before it plays a case that observes the mark.
static MARKED: AtomicBool = AtomicBool::new(false);

/// A line that a case writes to stderr and whose bytes are not UTF-8.
const NOT_UTF_8: &[u8] = b"caf\xff\n";

/// The role of the children of `support::process` in these
/// specifications: it plays the scenario that its case names.
#[test]
fn process_role() {
    process::play(|case| match case {
        "Observes its case" | "" => process::observed(case),
        "Observes the mark of its process" => process::observed(MARKED.load(Ordering::SeqCst)),
        "Observes a value whose Debug form is empty" => process::observed(Unwritten),
        "Writes three lines" => {
            eprintln!("beta");
            eprintln!("gamma");
            process::observed(7);
            eprintln!("alpha");
        }
        "Writes a line that reads as an observation" => {
            eprintln!("OBSERVED 8");
            process::observed(7);
        }
        "Writes a line that is not UTF-8" => {
            std::io::stderr()
                .write_all(NOT_UTF_8)
                .expect("write to stderr");
            process::observed(7);
        }
        "Ends without an observation" => {}
        "Observes twice" => {
            process::observed(1);
            process::observed(2);
        }
        "Fails" => {
            eprintln!("the case fails");
            std::process::exit(3)
        }
        "Fails after it observed" => {
            process::observed(7);
            exit_in_failure()
        }
        "Fails after it observed twice" => {
            process::observed(1);
            process::observed(2);
            exit_in_failure()
        }
        "Sends three lines" => {
            process::sent("alpha");
            process::sent("beta gamma");
            process::observed(7);
            process::sent("delta");
        }
        "Sends a line with a line break" => process::sent("a\nb"),
        "Writes to stderr and observes whether the write failed" => {
            process::observed(writeln!(std::io::stderr(), "a line").is_err());
        }
        "Aborts after it observed" => {
            process::observed(7);
            std::process::abort()
        }
        "Sends ready and answers what it is told" => {
            process::sent("ready");
            while let Some(line) = process::told() {
                if let Some(code) = line.strip_prefix("exit ") {
                    std::process::exit(code.parse().expect("an exit code"));
                }
                process::sent(format!("told {line}"));
            }
        }
        "Sends nothing until it is told" => {
            let _ = process::told();
        }
        WRITES_PAST_A_PIPE => {
            let other = format!("{}\n", "o".repeat(63)).repeat(100_000);
            std::io::stdout()
                .write_all(other.as_bytes())
                .expect("write the other lines");
            process::sent("a");
        }
        WRITES_PAST_THE_DEADLINE => {
            writes_other_lines_for(Duration::from_secs(3));
            process::sent("late");
        }
        "Sends its place" => process::sent(format!("{:?}", process::place())),
        "Drops a holder of a process that does not end while its leaf panics" => {
            let seen: Ended<()> = ended(|| {
                let _holder = a_held_stand_in(
                    HeldEnd::Never,
                    SPENT_STEP,
                    &[Duration::ZERO],
                    Rc::default(),
                    std::io::empty(),
                );
                std::panic::resume_unwind(Box::new("the leaf fails"))
            });
            process::observed(seen);
        }
        _ => match case.strip_prefix(WRITES) {
            Some(stdout) => print!("{stdout}"),
            None => play_with_a_path(case),
        },
    });
}

/// The prefix of a case of [`process_role`] that writes the rest of the
/// case to its stdout as it is.
const WRITES: &str = "Writes to its stdout: ";
/// The case of [`process_role`] that writes 100 000 other lines of 64 bytes,
/// more than a pipe holds, and then sends `a`.
const WRITES_PAST_A_PIPE: &str = "Writes 100000 other lines and then sends a";
/// The case of [`process_role`] that writes other lines for 3 s and then
/// sends `late`.
const WRITES_PAST_THE_DEADLINE: &str = "Writes other lines for 3s and then sends late";

/// Writes the line `other` to the stdout again and again for `duration`.
#[allow(
    clippy::disallowed_methods,
    reason = "a child that writes for a time; the duration is a value of the leaf whose subject is the deadline of the support"
)]
fn writes_other_lines_for(duration: Duration) {
    let started = Instant::now();
    while started.elapsed() < duration {
        println!("other");
    }
}

/// The scenarios of [`process_role`] whose case names a path.
fn play_with_a_path(case: &str) {
    if let Some(dir) = case.strip_prefix("Holds a lock in ") {
        let dir = Path::new(dir);
        let held = File::create(dir.join("held")).expect("create the held file");
        held.lock().expect("lock the held file");
        eprintln!("holding");
        process::sent("holding");
        // Thirty times the limit of its leaf.
        #[allow(
            clippy::disallowed_methods,
            reason = "a holder that outlives the limit of its leaf; the duration is a value of the leaves whose subject is the deadline of the support"
        )]
        std::thread::sleep(Duration::from_secs(60));
        std::fs::write(dir.join("outlived"), "").expect("write the trace of its end");
    } else if let Some(path) = case.strip_prefix("Starts a child that marks ") {
        process::observed(ended(|| {
            process::fresh("process_role", &format!("Marks {path}"))
        }));
    } else if let Some(path) = case.strip_prefix("Starts a holder that marks ") {
        process::observed(ended(|| {
            drop(process::held("process_role", &format!("Marks {path}")));
        }));
    } else if let Some(path) = case.strip_prefix("Marks ") {
        std::fs::write(path, "").expect("write the marker");
        process::observed(());
    } else {
        panic!("process_role has no scenario for the case {case:?}");
    }
}

/// Ends the child with status 3 once its stdout is flushed.
fn exit_in_failure() -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(3)
}

/// A value whose `Debug` form is empty.
struct Unwritten;

impl std::fmt::Debug for Unwritten {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

/// The role of a child of `support::process` that reads its case itself
/// and observes it beside a mark of this role.
#[test]
fn process_role_reading_its_case() {
    if let Some(case) = process::case() {
        process::observed(("read by the role itself", &case));
        process::exit();
    }
}

/// The thread from which a leaf calls `support::process::fresh`.
#[derive(Clone, Copy, Debug)]
enum CalledOn {
    TheThreadOfTheLeaf,
    AThreadOfARun,
}

/// How a child that plays `case` in the test `role` ends for a leaf that
/// starts it on `called_on`, within `limit` when it is named and within the
/// run limit otherwise.
fn a_case(
    called_on: CalledOn,
    limit: Option<Duration>,
    role: &'static str,
    case: &str,
) -> Ended<Report> {
    let case = case.to_owned();
    let play = move || match limit {
        Some(limit) => process::fresh_within(limit, role, &case),
        None => process::fresh(role, &case),
    };
    match called_on {
        CalledOn::TheThreadOfTheLeaf => ended(play),
        CalledOn::AThreadOfARun => ended(|| run(move || async move { play() })),
    }
}

/// Each of `paths` whose child that plays `case` within `limit` ends
/// otherwise than as a child of a role that no test has as its name, with
/// how it ended.
fn paths_played_otherwise(
    limit: Option<Duration>,
    paths: &[&'static str],
    case: &str,
) -> Vec<String> {
    paths
        .iter()
        .filter_map(|&path| {
            let ended = a_case(CalledOn::TheThreadOfTheLeaf, limit, path, case);
            let no_test = Ended::Failed(format!("the child that plays {case:?} in {path} exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: []"));
            (ended != no_test).then(|| format!("{path:?}: {ended:?}"))
        })
        .collect()
}

/// How a child that plays `case` in [`process_role`], with `stderr` as its
/// stderr, ends for a leaf that waits for its end on `called_on`, within
/// `limit` when it is named and within the run limit otherwise.
fn an_ending(
    called_on: CalledOn,
    limit: Option<Duration>,
    case: &str,
    stderr: process::Stderr,
) -> Ended<Ending> {
    let case = case.to_owned();
    let play = move || match limit {
        Some(limit) => process::fresh_to_its_end_within(limit, "process_role", &case, stderr),
        None => process::fresh_to_its_end("process_role", &case, stderr),
    };
    match called_on {
        CalledOn::TheThreadOfTheLeaf => ended(play),
        CalledOn::AThreadOfARun => ended(|| run(move || async move { play() })),
    }
}

/// The child ended with `code` and sent no line.
fn end_with_the_code_without_a_sent_line(code: i32) -> impl Fn(&Ended<Ending>) -> AssertionResult {
    move |ended| match ended {
        Ended::Returned(ending) if ending.exit_code == Some(code) && ending.sent.is_empty() => {
            Ok(())
        }
        other => Err(AssertionError::new(vec![format!(
            "expected an end with the code {code} without a sent line, got {other:?}"
        )])),
    }
}

/// The case of `process_role` that sends `ready` and then `told <line>`
/// for each line it is told, and exits with the code of a line `exit
/// <code>`.
const ANSWERING: &str = "Sends ready and answers what it is told";

/// A holder of a child that plays `case` in [`process_role`], with the
/// step deadline `step` when it is named.
fn a_holder(step: Option<Duration>, case: &str) -> process::Holder {
    match step {
        Some(step) => process::held_within(step, "process_role", case),
        None => process::held("process_role", case),
    }
}

/// The first line that a held child that plays `case` sends, read by a
/// leaf that holds it from `called_on`.
fn the_first_line(
    called_on: CalledOn,
    step: Option<Duration>,
    case: &str,
) -> Ended<Result<String, String>> {
    let case = case.to_owned();
    let read = move || a_holder(step, &case).received("the first line");
    match called_on {
        CalledOn::TheThreadOfTheLeaf => ended(read),
        CalledOn::AThreadOfARun => ended(|| run(move || async move { read() })),
    }
}

/// The answer of the child of [`ANSWERING`], once it sent `ready`, to the
/// last of `lines`, told one after another, each once the child answered the
/// one before.
fn an_answer_to(lines: Vec<String>) -> Ended<Result<String, String>> {
    ended(|| {
        let mut holder = a_holder(None, ANSWERING);
        holder.reach("ready");
        lines.iter().try_fold(String::new(), |_, line| {
            holder.tell(line);
            holder.received("the answer")
        })
    })
}

/// How a leaf goes on once it reached `line` of a held child that plays
/// `case`.
fn reached(case: &str, line: &str) -> Ended<()> {
    ended(|| a_holder(None, case).reach(line))
}

/// The exit code of a held child that plays `case`, which the leaf awaits
/// with [`process::Holder::end`] once it told it `told`.
fn the_end_of_a_holder(
    step: Option<Duration>,
    case: &str,
    told: Option<&str>,
) -> Ended<Option<i32>> {
    ended(|| {
        let mut holder = a_holder(step, case);
        if let Some(line) = told {
            holder.tell(line);
        }
        holder.end()
    })
}

/// How the leaf ends that holds a child that plays `case` and has sent
/// `holding`, and drops its holder as `dropped` says.
fn a_holder_dropped(case: &str, dropped: Dropped) -> Ended<()> {
    ended(|| {
        let mut holder = a_holder(None, case);
        holder.reach("holding");
        if let Dropped::WhileTheLeafPanics = dropped {
            std::panic::resume_unwind(Box::new("the leaf fails"));
        }
    })
}

/// When a leaf drops its holder.
#[derive(Clone, Copy, Debug)]
enum Dropped {
    AtItsEnd,
    WhileTheLeafPanics,
}

/// The case that a holder of a [`HeldStandIn`] that never ends names.
const ENDLESS: &str = "Does not end after its kill";
/// The case that a holder of a [`HeldStandIn`] that ends names.
const ENDING: &str = "Ends as its stand-in says";

/// When a [`HeldStandIn`] ends.
#[derive(Clone, Copy, Debug)]
enum HeldEnd {
    /// Each look sees its end, with status 0.
    ByItself,
    /// Each look once it has been killed sees its end, with status 0.
    AfterItsKill,
    /// No look sees its end, even once it is killed.
    Never,
    /// The look of that number, from 1, and each later look see its end,
    /// with status 0.
    AtItsLook(usize),
}

/// A stand-in for a held child that ends as `end` says, counts the times
/// it is killed in `kills` and the looks for its end in `looks`, and gives
/// each wait for it, one after another, an [`Advancing`] clock that grows at
/// each read by the entry of `passes` for that wait, its last entry for each
/// further wait; `waits` counts those waits.
struct HeldStandIn {
    end: HeldEnd,
    kills: Rc<Cell<usize>>,
    looks: usize,
    passes: Vec<Duration>,
    waits: Cell<usize>,
}

impl process::Awaited for HeldStandIn {
    type End = std::process::ExitStatus;
    type Clock = Advancing;

    fn ended(&mut self) -> Option<std::process::ExitStatus> {
        self.looks += 1;
        let ended = match self.end {
            HeldEnd::ByItself => true,
            HeldEnd::AfterItsKill => self.kills.get() > 0,
            HeldEnd::Never => false,
            HeldEnd::AtItsLook(look) => self.looks >= look,
        };
        ended.then(std::process::ExitStatus::default)
    }

    fn kill(&mut self) {
        self.kills.set(self.kills.get() + 1);
    }

    fn clock(&self) -> Advancing {
        let wait = self.waits.get();
        self.waits.set(wait + 1);
        Advancing {
            now: Duration::ZERO,
            by: self.passes[wait.min(self.passes.len() - 1)],
        }
    }
}

/// The step deadline of a holder that no wait takes in real time: it is
/// ample for the thread that reads the stdout however loaded the machine
/// is, and a wait runs out of it only where the clock of that wait passes
/// it.
const UNSPENT_STEP: Duration = Duration::from_secs(10);

/// The step deadline of a holder one of whose waits runs out: a wait for
/// the end of a stand-in after 50 pauses of its clock, a wait for a stdout
/// that stays open in real time.
const SPENT_STEP: Duration = Duration::from_millis(50);

/// A holder of a [`HeldStandIn`] that ends as `end` says and whose waits
/// have clocks that grow as `passes` says, with `step` as its step deadline
/// and `stdout` as its stdout.
fn a_held_stand_in(
    end: HeldEnd,
    step: Duration,
    passes: &[Duration],
    kills: Rc<Cell<usize>>,
    stdout: impl Read + Send + 'static,
) -> process::Holder<HeldStandIn> {
    let case = match end {
        HeldEnd::Never => ENDLESS,
        HeldEnd::ByItself | HeldEnd::AfterItsKill | HeldEnd::AtItsLook(_) => ENDING,
    };
    process::holder_of(
        HeldStandIn {
            end,
            kills,
            looks: 0,
            passes: passes.to_vec(),
            waits: Cell::new(0),
        },
        step,
        stdout,
        "process_role",
        case,
    )
}

/// What a leaf does last with its holder: drops it, or calls
/// [`process::Holder::kill`] or [`process::Holder::end`].
#[derive(Clone, Copy, Debug)]
enum LastUse {
    Drop,
    Kill,
    End,
}

/// How a leaf ends that does `last` with a holder of a [`HeldStandIn`],
/// and how many times the holder killed the stand-in.
#[derive(Debug, PartialEq)]
struct Outlived {
    ended: Ended<Option<i32>>,
    kills: usize,
}

/// How a leaf ends that does `last` with [`a_held_stand_in`] of `end`,
/// `step` and `passes`.
fn a_stand_in_held(last: LastUse, end: HeldEnd, step: Duration, passes: &[Duration]) -> Outlived {
    let kills = Rc::new(Cell::new(0));
    let holder = a_held_stand_in(end, step, passes, kills.clone(), std::io::empty());
    let ended = ended(|| match last {
        LastUse::Drop => {
            drop(holder);
            None
        }
        LastUse::Kill => holder.kill(),
        LastUse::End => holder.end(),
    });
    Outlived {
        ended,
        kills: kills.get(),
    }
}

/// How a leaf ends that ends a holder of a [`HeldStandIn`] that ends by
/// itself while the leaf keeps the stdout of the stand-in open.
fn a_stand_in_ended_with_its_stdout_open() -> Outlived {
    let kills = Rc::new(Cell::new(0));
    let (reading, writing) = std::io::pipe().expect("create the pipe of a stdout");
    let holder = a_held_stand_in(
        HeldEnd::ByItself,
        SPENT_STEP,
        &[Duration::ZERO],
        kills.clone(),
        reading,
    );
    let ended = ended(|| holder.end());
    drop(writing);
    Outlived {
        ended,
        kills: kills.get(),
    }
}

/// When the step deadline of a read passes on its clock.
#[derive(Clone, Copy, Debug)]
enum Deadline {
    /// Each read of the time gives zero.
    NotPassed,
    /// Each read of the time comes a step deadline after the one before, from
    /// zero.
    PassesBetweenTwoReadsOfTheTime,
    /// Each read of the time comes half a step deadline after the one before,
    /// from zero, so the third, the first after a read counts the end of the
    /// stdout without a line, gives the deadline.
    PassesAtTheFirstLookForTheEndOfTheChild,
}

/// A clock whose time grows by `by` at each read of it, from zero, and by
/// 1 ms at each pause.
struct Advancing {
    now: Duration,
    by: Duration,
}

impl process::Clock for Advancing {
    fn now(&mut self) -> Duration {
        let now = self.now;
        self.now += self.by;
        now
    }

    fn pause(&mut self) {
        self.now += Duration::from_millis(1);
    }
}

/// The first line that a holder of a [`HeldStandIn`] that ends as `end`
/// says receives from `stdout` when `deadline` passes on the clock of that
/// read as it says.
fn the_first_line_on(
    deadline: Deadline,
    end: HeldEnd,
    stdout: &'static [u8],
) -> Ended<Result<String, String>> {
    let by = match deadline {
        Deadline::NotPassed => Duration::ZERO,
        Deadline::PassesBetweenTwoReadsOfTheTime => UNSPENT_STEP,
        Deadline::PassesAtTheFirstLookForTheEndOfTheChild => UNSPENT_STEP / 2,
    };
    ended(|| {
        a_held_stand_in(
            end,
            UNSPENT_STEP,
            &[by, Duration::ZERO],
            Rc::default(),
            stdout,
        )
        .received("the first line")
    })
}

/// The thread that calls `support::process::this_test`.
#[derive(Clone, Copy, Debug)]
enum CallingThread {
    TheThreadOfTheLeaf,
    AThreadWithoutAName,
}

/// What `support::process::this_test` gives on `thread`.
fn the_test_of(thread: CallingThread) -> Ended<String> {
    match thread {
        CallingThread::TheThreadOfTheLeaf => ended(process::this_test),
        CallingThread::AThreadWithoutAName => std::thread::spawn(|| ended(process::this_test))
            .join()
            .expect("the thread returns what it saw"),
    }
}

/// A clock whose time passes only as a stand-in takes it, from zero.
#[derive(Clone, Default)]
struct Scheduled(Rc<Cell<Duration>>);

impl Scheduled {
    /// Lets `ms` milliseconds pass.
    fn take(&self, ms: u64) {
        self.0.set(self.0.get() + Duration::from_millis(ms));
    }
}

impl process::Clock for Scheduled {
    fn now(&mut self) -> Duration {
        self.0.get()
    }

    fn pause(&mut self) {
        self.take(1);
    }
}

/// One look of `support::process::seen_by`: the milliseconds of the
/// scheduled clock that it takes, and what it sees.
#[derive(Clone, Copy, Debug)]
enum Look {
    Nothing(u64),
    Sees(u64, u8),
}

/// What `support::process::seen_by` gave, and how many looks it took.
#[derive(Debug, PartialEq)]
struct Looked {
    gave: Option<u8>,
    looks: usize,
}

/// What `support::process::seen_by` gives, with a deadline 50 ms away on
/// a scheduled clock, for looks that take and see, one after another, what
/// `looks` says, its last entry for each further look.
fn looked_for(looks: &[Look]) -> Looked {
    let clock = Scheduled::default();
    let mut taken = 0;
    let gave = process::seen_by(&mut clock.clone(), Duration::from_millis(50), || {
        let look = looks[taken.min(looks.len() - 1)];
        taken += 1;
        match look {
            Look::Nothing(ms) => {
                clock.take(ms);
                None
            }
            Look::Sees(ms, value) => {
                clock.take(ms);
                Some(value)
            }
        }
    });
    Looked { gave, looks: taken }
}

/// When a stand-in for a child process ends.
#[derive(Clone, Copy, Debug)]
enum Ends {
    /// Its first look sees its end, 7.
    AtTheFirstLook,
    /// A look sees its end, 7, once that many milliseconds have passed since
    /// the start of its kill; no look sees it before its kill.
    AfterItsKill(u64),
}

/// A stand-in for a child process on a scheduled clock: each look takes
/// 20 ms and its kill takes `kill_takes` ms.
struct StandIn {
    clock: Scheduled,
    ends: Ends,
    kill_takes: u64,
    killed_at: Option<Duration>,
    kills: usize,
    looks: usize,
}

impl process::Awaited for StandIn {
    type End = u8;
    type Clock = Scheduled;

    fn ended(&mut self) -> Option<u8> {
        self.looks += 1;
        self.clock.take(20);
        match self.ends {
            Ends::AtTheFirstLook => Some(7),
            Ends::AfterItsKill(ms) => {
                let seen = self.killed_at? + Duration::from_millis(ms);
                (self.clock.0.get() >= seen).then_some(7)
            }
        }
    }

    fn kill(&mut self) {
        self.kills += 1;
        self.killed_at = Some(self.clock.0.get());
        self.clock.take(self.kill_takes);
    }

    fn clock(&self) -> Scheduled {
        self.clock.clone()
    }
}

/// What `support::process::awaited_within` gave for a stand-in, how many
/// times it killed it and how many looks it took.
#[derive(Debug, PartialEq)]
struct AwaitedStandIn {
    gave: Result<u8, String>,
    kills: usize,
    looks: usize,
}

/// How `support::process::awaited_within` awaits, within 50 ms of a
/// scheduled clock, a stand-in that ends as `ends` says and whose kill
/// takes `kill_takes` ms.
fn awaited(ends: Ends, kill_takes: u64) -> AwaitedStandIn {
    let mut stand_in = StandIn {
        clock: Scheduled::default(),
        ends,
        kill_takes,
        killed_at: None,
        kills: 0,
        looks: 0,
    };
    let gave = process::awaited_within(Duration::from_millis(50), &mut stand_in);
    AwaitedStandIn {
        gave,
        kills: stand_in.kills,
        looks: stand_in.looks,
    }
}

/// What `support::process::killed_within` gave for a stand-in that ends as
/// `ends` says and whose kill takes `kill_takes` ms, within 50 ms of a
/// scheduled clock.
fn killed(ends: Ends, kill_takes: u64) -> AwaitedStandIn {
    let mut stand_in = StandIn {
        clock: Scheduled::default(),
        ends,
        kill_takes,
        killed_at: None,
        kills: 0,
        looks: 0,
    };
    let gave = process::killed_within(Duration::from_millis(50), &mut stand_in);
    AwaitedStandIn {
        gave,
        kills: stand_in.kills,
        looks: stand_in.looks,
    }
}

/// The limit of each wait of [`the_sent_lines_of`].
const LINES_LIMIT: Duration = Duration::from_secs(10);

/// The sent lines of a child.
#[derive(Debug, PartialEq)]
struct SentLines {
    /// As `support::process::fresh_to_its_end` gives them.
    at_its_end: Vec<String>,
    /// As the reads of a holder of the child, one line each until the first
    /// error, give them.
    one_at_a_time: Vec<String>,
}

/// The [`SentLines`] of a child that plays `case` in [`process_role`].
fn the_sent_lines_of(case: &str) -> Ended<SentLines> {
    ended(|| {
        let ending = process::fresh_to_its_end_within(
            LINES_LIMIT,
            "process_role",
            case,
            process::Stderr::Read,
        );
        let mut holder = process::held_within(LINES_LIMIT, "process_role", case);
        let one_at_a_time = std::iter::from_fn(|| holder.received("a line").ok()).collect();
        SentLines {
            at_its_end: ending.sent,
            one_at_a_time,
        }
    })
}

/// The path that a child held in `place` sends as the `Debug` form of what
/// `support::process::place` gave it.
fn the_place_sent_by_a_child_held_in(place: &Path) -> Ended<Result<String, String>> {
    ended(|| process::held_in(place, "process_role", "Sends its place").received("its place"))
}

/// How the answer of a child that plays `case` in [`process_role`] ends
/// for a leaf that reads it with `support::process::answered`, within
/// `limit` when it is named and within the run limit otherwise.
fn an_answer(limit: Option<Duration>, case: &str) -> Ended<Result<Report, String>> {
    ended(|| match limit {
        Some(limit) => process::answered_within(limit, "process_role", case),
        None => process::answered("process_role", case),
    })
}

/// Whether this process can lock the file at `path`, that is whether no
/// other process holds its lock.
fn lockable(path: &Path) -> bool {
    File::open(path)
        .expect("open the held file")
        .try_lock()
        .is_ok()
}

/// The call failed with a message that begins with `prefix`.
fn fail_with_a_message_beginning_with<T: std::fmt::Debug>(
    prefix: &'static str,
) -> impl Fn(&Ended<T>) -> AssertionResult {
    move |ended| match ended {
        Ended::Failed(message) if message.starts_with(prefix) => Ok(()),
        other => Err(AssertionError::new(vec![format!(
            "expected a failure whose message begins with {prefix:?}, got {other:?}"
        )])),
    }
}

/// What an attempt does while its holder is alive.
#[derive(Clone, Copy, Debug)]
enum WhileHeld {
    /// Returns.
    Returns,
    /// Announces that it found its lock held.
    FindsItsLockHeld,
    /// Neither returns nor announces.
    NeitherReturnsNorFinds,
    /// Panics with the message `the attempt fails`.
    Panics,
}

/// What an attempt that found its lock held does once it goes on.
#[derive(Clone, Copy, Debug)]
enum AfterTheRelease {
    /// Returns.
    Returns,
    /// Does not return.
    DoesNotReturn,
    /// Panics with the message `the attempt fails`.
    Panics,
}

/// What a leaf sees of an attempt: how it ended, and whether the holder was
/// alive when the attempt returned.
#[derive(Debug, PartialEq)]
struct Observed {
    attempt: Attempt,
    holder_alive: bool,
}

/// A holder whose drop marks it as gone.
struct Holder(Arc<AtomicBool>);

impl Drop for Holder {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// How [`attempt_while_held`] ends for an attempt that does `while_held`
/// and then `after_the_release`, in a run whose steps have a step deadline
/// of `STEP_MS`. An attempt that does not return keeps its pass until the
/// run ends.
fn an_attempt(while_held: WhileHeld, after_the_release: AfterTheRelease) -> Ended<Observed> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || {
            with_step_deadline_ms(STEP_MS, async move {
                let alive = Arc::new(AtomicBool::new(true));
                let (_gate, pass) = gate();
                let seen = Arc::clone(&alive);
                let (attempt, holder_alive) =
                    attempt_while_held(Holder(alive), move |contention: Contention| {
                        match while_held {
                            WhileHeld::Returns => {}
                            WhileHeld::FindsItsLockHeld => {
                                contention.found();
                                match after_the_release {
                                    AfterTheRelease::Returns => {}
                                    AfterTheRelease::DoesNotReturn => pass.through_blocking(),
                                    AfterTheRelease::Panics => {
                                        std::panic::resume_unwind(Box::new("the attempt fails"))
                                    }
                                }
                            }
                            WhileHeld::NeitherReturnsNorFinds => pass.through_blocking(),
                            WhileHeld::Panics => {
                                std::panic::resume_unwind(Box::new("the attempt fails"))
                            }
                        }
                        seen.load(Ordering::SeqCst)
                    });
                Observed {
                    attempt,
                    holder_alive,
                }
            })
        })
    })
}

/// The holders, of two, whose locks an attempt finds held, in its order.
#[derive(Clone, Copy, Debug)]
enum Announces {
    TheFirstThenTheSecond,
    TheSecondThenTheFirst,
    OnlyTheSecond,
    Neither,
}

/// What a leaf sees of an attempt over two holders: the positions that
/// [`attempt_while_each_held`] returns, and which holders were alive when
/// the attempt started and each time it went on after an announcement.
#[derive(Debug, PartialEq)]
struct OverTwoHolders {
    announced: Vec<usize>,
    alive: Vec<[bool; 2]>,
}

/// How [`attempt_while_each_held`] ends for an attempt over two holders
/// that announces the holders that `announces` names.
fn an_attempt_over_two_holders(announces: Announces) -> OverTwoHolders {
    let first = Arc::new(AtomicBool::new(true));
    let second = Arc::new(AtomicBool::new(true));
    let seen = [Arc::clone(&first), Arc::clone(&second)];
    let order: &'static [usize] = match announces {
        Announces::TheFirstThenTheSecond => &[0, 1],
        Announces::TheSecondThenTheFirst => &[1, 0],
        Announces::OnlyTheSecond => &[1],
        Announces::Neither => &[],
    };
    let (announced, alive) = attempt_while_each_held(
        [Holder(first), Holder(second)],
        move |contentions: [Contention; 2]| {
            let now = || seen.each_ref().map(|holder| holder.load(Ordering::SeqCst));
            let mut contentions = contentions.map(Some);
            let mut alive = vec![now()];
            for &holder in order {
                contentions[holder]
                    .take()
                    .expect("one announcement per holder")
                    .found();
                alive.push(now());
            }
            alive
        },
    );
    OverTwoHolders { announced, alive }
}

/// The step deadline of the runs whose root future sets a deadline of its
/// own for its steps with `with_step_deadline_ms`, in milliseconds; their
/// run limit is twice that.
const RUN_STEP_MS: u64 = 10_000;

/// What polls a future that sets the deadline of its steps with
/// `with_step_deadline_ms`.
#[derive(Clone, Copy, Debug)]
enum PolledIn {
    /// The thread of the leaf, whose limits the environment gives.
    TheThreadOfTheLeaf,
    /// The root future of a run whose step deadline the leaf names, in
    /// milliseconds, and whose run limit is twice that.
    ANamedRun(u64),
}

/// How a future ends that sets a step deadline of `step_ms` for its steps
/// with `with_step_deadline_ms` and is polled as `polled_in` says: in a
/// named run it awaits a step that never happens; on the thread of the
/// leaf, where no ntex runtime runs, it returns at once.
fn steps_with_a_deadline_of(step_ms: u64, polled_in: PolledIn) -> Ended<u8> {
    match polled_in {
        PolledIn::TheThreadOfTheLeaf => {
            ended(|| futures::executor::block_on(with_step_deadline_ms(step_ms, async { 7 })))
        }
        PolledIn::ANamedRun(run_step_ms) => ended(|| {
            run_with_deadline_ms(run_step_ms, move || {
                with_step_deadline_ms(
                    step_ms,
                    within("the awaited event", futures::future::pending()),
                )
            })
        }),
    }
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
    /// On a runtime that counts no turns, on its first poll.
    FinishingAfterEightTurnsOfTheRuntime,
    FinishingAfterFourExchangesInMemory,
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

/// Yields until the runtime has ended `turns` turns; at once on a runtime
/// that does not count them.
async fn turns_of_the_runtime(turns: u64) {
    let runtime = ntex::rt::Handle::current();
    let begun = runtime.poll_count();
    while runtime
        .poll_count()
        .zip(begun)
        .is_some_and(|(now, begun)| now - begun < turns)
    {
        yield_once().await;
    }
}

/// Sends a byte over a transport in memory and reads it back from a task
/// that echoes it, `exchanges` times, one after the other.
async fn exchanges_in_memory(exchanges: usize) {
    let (here, there) = IoTest::create();
    here.remote_buffer_cap(usize::MAX);
    there.remote_buffer_cap(usize::MAX);
    let here = Io::new(here, SharedCfg::default());
    let there = Io::new(there, SharedCfg::default());
    ntex::rt::spawn(async move {
        while let Ok(Some(bytes)) = there.recv(&BytesCodec).await {
            there.encode(bytes, &BytesCodec).expect("the echo");
        }
    });
    for _ in 0..exchanges {
        here.encode(Bytes::from_static(b"x"), &BytesCodec)
            .expect("the byte is written");
        let echoed = here.recv(&BytesCodec).await.expect("the transport is open");
        assert_eq!(echoed.as_deref(), Some(&b"x"[..]));
    }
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
                Spawned::FinishingAfterEightTurnsOfTheRuntime => turns_of_the_runtime(8).await,
                Spawned::FinishingAfterFourExchangesInMemory => exchanges_in_memory(4).await,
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

/// How the future of a run ends.
#[derive(Clone, Copy, Debug)]
enum FutureEnd {
    Returning,
    Panicking,
}

/// What detached blocking work of the future of a run does once that
/// future has let go of the root it made.
#[derive(Clone, Copy, Debug)]
enum LateWork {
    /// Creates a directory below the root as soon as the root is gone from
    /// disk, or once a quarter of the step deadline has passed.
    WritesBelowTheRoot,
    /// Waits until the run has returned, past the step deadline of the run,
    /// and writes nothing.
    OutlastsTheStepDeadline,
}

/// The step deadline of the runs of [`after_late_work`], in milliseconds.
const LATE_STEP_MS: u64 = 200;

/// How a run ended, and whether the root that its future made was on disk
/// once the run had returned and the blocking work had ended.
#[derive(Debug, PartialEq)]
struct AfterTheRun {
    run: Ended<u8>,
    root_on_disk: bool,
}

/// A run with a step deadline of [`LATE_STEP_MS`] whose future makes a
/// root, starts blocking work that does `work` and detaches it, and ends as
/// `end` says.
fn after_late_work(end: FutureEnd, work: LateWork) -> AfterTheRun {
    let (path, made) = mpsc::channel();
    let (go, gone) = mpsc::channel::<()>();
    let (work_alive, work_ended) = mpsc::channel::<()>();
    let (held_by_the_leaf, held_by_the_future) = match work {
        LateWork::WritesBelowTheRoot => (None, Some(go)),
        LateWork::OutlastsTheStepDeadline => (Some(go), None),
    };
    let run = ended(move || {
        run_with_deadline_ms(LATE_STEP_MS, move || async move {
            // Declared before the root, so it drops after the root.
            let _go_once_the_root_is_dropped = held_by_the_future;
            let root = TempRoot::new("late_work");
            path.send(root.to_path_buf()).unwrap();
            let on_disk = root.to_path_buf();
            let below = root.join("late");
            let (started, has_started) = oneshot::channel();
            ntex::rt::spawn_blocking(move || {
                let _alive = work_alive;
                let _ = started.send(());
                let _ = gone.recv();
                #[allow(
                    clippy::disallowed_methods,
                    reason = "late work that waits for the root to vanish for a quarter of the step at most; the duration is a value of the leaves whose subject is the deadline of the support"
                )]
                if matches!(work, LateWork::WritesBelowTheRoot) {
                    let until = Instant::now() + Duration::from_millis(LATE_STEP_MS / 4);
                    while on_disk.exists() && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    std::fs::create_dir_all(below).unwrap();
                }
            })
            .detach();
            within("the blocking work starts", has_started)
                .await
                .unwrap();
            match end {
                FutureEnd::Returning => 7,
                FutureEnd::Panicking => std::panic::resume_unwind(Box::new("the subject fails")),
            }
        })
    });
    drop(held_by_the_leaf);
    let _ = work_ended.recv();
    let path = made.recv().expect("the future sends the path of its root");
    let root_on_disk = path.exists();
    // What a failing leaf left behind.
    let _ = std::fs::remove_dir_all(&path);
    AfterTheRun { run, root_on_disk }
}

lets_expect! {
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

    expect(a_run_in_which(caught, declared)) as a_run_counting_the_panics_of_its_thread {
        let caught = CaughtPanics::None;
        let declared = 0;
        to returns_the_value_of_its_subject { equal(Ended::Returned(7)) }
        when a_panic_begins_on_its_thread {
            let caught = CaughtPanics::OnceOnTheThreadOfTheRun;
            to fails_the_leaf_with_the_count_and_the_declared_number {
                equal(Ended::Failed("unexpected panic under the runtime: 1 panics began on the thread of the run, and the leaf expects 0".to_owned()))
            }
            when the_leaf_declares_it {
                let declared = 1;
                to returns_the_value_of_its_subject { equal(Ended::Returned(7)) }
            }
        }
        when the_leaf_declares_a_panic_that_does_not_begin {
            let declared = 1;
            to fails_the_leaf_with_the_count_and_the_declared_number {
                equal(Ended::Failed("unexpected panic under the runtime: 0 panics began on the thread of the run, and the leaf expects 1".to_owned()))
            }
        }
        when a_panic_begins_on_another_thread {
            let caught = CaughtPanics::OnceOnAnotherThread;
            to returns_the_value_of_its_subject { equal(Ended::Returned(7)) }
        }
        when a_panic_begins_on_the_thread_of_a_worker {
            let caught = CaughtPanics::OnceOnTheThreadOfAWorker;
            to fails_the_leaf_with_the_count_of_the_worker {
                equal(Ended::Failed("unexpected panic under the runtime: 1 panics began on the thread of the run, and the leaf expects 0".to_owned()))
            }
        }
    }

    expect(two_runs()) as two_runs_in_one_leaf {
        to both_complete { equal(TwoRuns { first: 1, second: 2 }) }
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
        when it_is_blocking_work {
            let step = Step::BlockingWork;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the blocking work: no progress within 2s".to_owned()))
            }
        }
        when it_is_the_end_of_a_thread_of_the_specification {
            let step = Step::TheEndOfAThreadOfTheSpecification;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed(
                    "the thread of the specification ends: no progress within 2s".to_owned(),
                ))
            }
        }
    }

    expect(a_happening_of(event)) as the_outcome_of_a_step {
        let event = AwaitedEvent::Comes;
        to is_the_output_of_its_event { equal(Ended::Returned(Ok(7))) }
        when its_event_never_comes {
            let event = AwaitedEvent::NeverComes;
            to is_an_error_with_the_name_of_the_step {
                equal(Ended::Returned(Err("the awaited event: no progress within 2s".to_owned())))
            }
        }
        when its_event_comes_with_its_deadline {
            let event = AwaitedEvent::ComesWithTheDeadline;
            to is_an_error_with_the_name_of_the_step {
                equal(Ended::Returned(Err("the event at the deadline: no progress within 2s".to_owned())))
            }
        }
    }

    expect(blocking_work(work)) as blocking_work_of_a_leaf {
        let work = BlockingWork::Returns;
        to returns_its_value { equal(Ended::Returned(7)) }
        when it_panics {
            let work = BlockingWork::Panics;
            to fails_with_its_own_message { equal(Ended::Failed("the work fails".to_owned())) }
        }
    }

    expect(an_answer_of(work)) as the_answer_of_blocking_work {
        let work = AnsweredWork::Returns;
        to is_its_value { equal(Ended::Returned(Ok(7))) }
        when it_does_not_return_within_the_step_deadline {
            let work = AnsweredWork::DoesNotReturn;
            to is_an_error_with_the_name_of_the_step {
                equal(Ended::Returned(Err("the answered work: no progress within 2s".to_owned())))
            }
        }
        when it_panics {
            let work = AnsweredWork::Panics;
            to fails_with_its_own_message { equal(Ended::Failed("the work fails".to_owned())) }
        }
    }

    expect(a_case(called_on, limit, role, &case)) as a_case_played_in_a_fresh_process {
        let called_on = CalledOn::TheThreadOfTheLeaf;
        let limit: Option<Duration> = None;
        let role = "process_role";
        let case = "Observes its case".to_owned();
        to reports_what_the_case_observed {
            equal(Ended::Returned(Report { observation: "\"Observes its case\"".to_owned(), stderr_lines: vec![] }))
        }
        when its_observation_has_an_empty_form {
            let case = "Observes a value whose Debug form is empty".to_owned();
            to reports_an_empty_observation {
                equal(Ended::Returned(Report { observation: String::new(), stderr_lines: vec![] }))
            }
        }
        when the_leaf_changed_the_state_of_its_own_process {
            let case = "Observes the mark of its process".to_owned();
            before {
                MARKED.store(true, Ordering::SeqCst);
            }
            to starts_from_the_state_of_a_new_process {
                equal(Ended::Returned(Report { observation: "false".to_owned(), stderr_lines: vec![] }))
            }
        }
        when the_case_is_empty {
            let case = String::new();
            to reports_what_the_case_observed {
                equal(Ended::Returned(Report { observation: "\"\"".to_owned(), stderr_lines: vec![] }))
            }
        }
        when the_role_reads_its_case_itself {
            let role = "process_role_reading_its_case";
            let case = "Reads its case itself".to_owned();
            to reports_what_the_case_observed {
                equal(Ended::Returned(Report { observation: "(\"read by the role itself\", \"Reads its case itself\")".to_owned(), stderr_lines: vec![] }))
            }
        }
        when it_writes_lines_to_stderr {
            let case = "Writes three lines".to_owned();
            to reports_the_lines_in_their_order {
                equal(Ended::Returned(Report { observation: "7".to_owned(), stderr_lines: vec!["beta".to_owned(), "gamma".to_owned(), "alpha".to_owned()] }))
            }
            when a_line_reads_as_an_observation {
                let case = "Writes a line that reads as an observation".to_owned();
                to reports_it_as_a_line_of_its_stderr {
                    equal(Ended::Returned(Report { observation: "7".to_owned(), stderr_lines: vec!["OBSERVED 8".to_owned()] }))
                }
            }
            when a_line_is_not_utf_8 {
                let case = "Writes a line that is not UTF-8".to_owned();
                to reports_the_line_with_the_replacement_character {
                    equal(Ended::Returned(Report { observation: "7".to_owned(), stderr_lines: vec!["caf\u{fffd}".to_owned()] }))
                }
            }
        }
        when it_ends_without_an_observation {
            let case = "Ends without an observation".to_owned();
            to fails_the_leaf_with_the_role_the_case_and_its_stderr {
                equal(Ended::Failed("the child that plays \"Ends without an observation\" in process_role exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: []".to_owned()))
            }
            when no_test_has_the_name_of_its_role {
                let role = "no_such_role";
                to fails_the_leaf_with_the_role_the_case_and_its_stderr {
                    equal(Ended::Failed("the child that plays \"Ends without an observation\" in no_such_role exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: []".to_owned()))
                }
            }
        }
        when the_path_of_its_role_reads_as_an_option_of_the_test_harness {
            let limit = Some(Duration::from_secs(10));
            let paths = ["--quiet", "-q", "--list", "--ignored", "--include-ignored", "--exact", "--nocapture", "--test-threads=2", "--skip=no_such_role", "--help", "--no-such-option", "--", ""];
            expect(paths_played_otherwise(limit, &paths, &case)) as each_such_path {
                to plays_no_role { equal(Vec::<String>::new()) }
            }
        }
        when it_observes_twice {
            let case = "Observes twice".to_owned();
            to fails_the_leaf_with_the_number_of_its_observations {
                equal(Ended::Failed("the child that plays \"Observes twice\" in process_role reported 2 observations; a case reports one".to_owned()))
            }
        }
        when it_ends_in_failure {
            let case = "Fails".to_owned();
            to fails_the_leaf_with_its_status_and_its_stderr {
                equal(Ended::Failed("the child that plays \"Fails\" in process_role failed with status 3; it reported the observations []; its stderr: [\"the case fails\"]".to_owned()))
            }
            when it_observed_before_it_failed {
                let case = "Fails after it observed".to_owned();
                to fails_the_leaf_with_that_observation {
                    equal(Ended::Failed("the child that plays \"Fails after it observed\" in process_role failed with status 3; it reported the observations [\"7\"]; its stderr: []".to_owned()))
                }
            }
            when it_observed_twice_before_it_failed {
                let case = "Fails after it observed twice".to_owned();
                to fails_the_leaf_with_its_status_and_those_observations {
                    equal(Ended::Failed("the child that plays \"Fails after it observed twice\" in process_role failed with status 3; it reported the observations [\"1\", \"2\"]; its stderr: []".to_owned()))
                }
            }
            // A child that a signal ends is opened in on_unix.
        }
        when it_does_not_end_within_the_limit {
            let limit = Some(Duration::from_secs(2));
            let root = TempRoot::new("process");
            let held = root.path().join("held");
            let outlived = root.path().join("outlived");
            let case = format!("Holds a lock in {}", root.path().display());
            to is_killed_and_fails_the_leaf_with_its_stderr {
                equal(Ended::Failed(format!("the child that plays {:?} in process_role exits: no progress within 2s; its stderr: [\"holding\"]", case))),
                make(lockable(&held)) be_true,
                make(outlived.exists()) be_false
            }
            // The observations of a killed child are not opened: its stdout
            // is not complete.
        }
        when the_child_cannot_be_started {
            let case = "a\0b".to_owned();
            to fails_the_leaf_with_the_role_and_the_case {
                fail_with_a_message_beginning_with("the child that plays \"a\\0b\" in process_role did not start: ")
            }
            // Its end, its observations and its stderr are not opened: no
            // child runs.
        }
        when it_is_started_by_a_child {
            let root = TempRoot::new("process");
            let marker = root.path().join("marker");
            let case = format!("Starts a child that marks {}", marker.display());
            let refusal = format!("fresh is called in the child that plays {:?}; a child starts no children", case);
            let failed_in_the_child: Ended<Report> = Ended::Failed(refusal.clone());
            let observation = format!("{:?}", failed_in_the_child);
            to fails_in_that_child_without_starting_a_child {
                equal(Ended::Returned(Report { observation: observation.clone(), stderr_lines: vec![refusal.clone()] })),
                make(marker.exists()) be_false
            }
        }
        when it_is_called_inside_a_run {
            let called_on = CalledOn::AThreadOfARun;
            let root = TempRoot::new("process");
            let marker = root.path().join("marker");
            let case = format!("Marks {}", marker.display());
            to is_refused_by_the_stand_without_starting_a_child {
                equal(Ended::Failed("fresh is called on a thread of a run, a worker or a bounded step of support::runtime; a child is started from the thread of the leaf".to_owned())),
                make(marker.exists()) be_false
            }
        }
        // Under the two refusals of the place of the call no child starts,
        // so the other levels are not opened there.
    }

    expect(an_ending(called_on, limit, &case, stderr)) as a_child_awaited_to_its_end {
        let called_on = CalledOn::TheThreadOfTheLeaf;
        let limit: Option<Duration> = None;
        let case = "Observes its case".to_owned();
        let stderr = process::Stderr::Read;
        to gives_its_exit_code_and_what_it_observed {
            equal(Ended::Returned(Ending { exit_code: Some(0), observation: Some("\"Observes its case\"".to_owned()), sent: vec![], stderr_lines: vec![] }))
        }
        when it_ends_without_an_observation {
            let case = "Ends without an observation".to_owned();
            to gives_no_observation { equal(Ended::Returned(Ending { exit_code: Some(0), observation: None, sent: vec![], stderr_lines: vec![] })) }
        }
        when it_ends_in_failure {
            let case = "Fails".to_owned();
            to gives_its_exit_code_and_its_stderr {
                equal(Ended::Returned(Ending { exit_code: Some(3), observation: None, sent: vec![], stderr_lines: vec!["the case fails".to_owned()] }))
            }
            when it_observed_before_it_failed {
                let case = "Fails after it observed".to_owned();
                to gives_its_exit_code_and_that_observation {
                    equal(Ended::Returned(Ending { exit_code: Some(3), observation: Some("7".to_owned()), sent: vec![], stderr_lines: vec![] }))
                }
            }
            // A child that a signal ends is opened in on_unix.
        }
        when it_observes_twice {
            let case = "Observes twice".to_owned();
            to fails_the_leaf_with_the_number_of_its_observations {
                equal(Ended::Failed("the child that plays \"Observes twice\" in process_role reported 2 observations; a case reports one".to_owned()))
            }
        }
        when it_sends_lines {
            let case = "Sends three lines".to_owned();
            to gives_them_in_their_order {
                equal(Ended::Returned(Ending { exit_code: Some(0), observation: Some("7".to_owned()), sent: vec!["alpha".to_owned(), "beta gamma".to_owned(), "delta".to_owned()], stderr_lines: vec![] }))
            }
            when a_line_holds_a_line_break {
                let case = "Sends a line with a line break".to_owned();
                to fails_in_the_child_before_it_sends_it { end_with_the_code_without_a_sent_line(101) }
            }
        }
        when it_writes_to_its_stderr {
            let case = "Writes to stderr and observes whether the write failed".to_owned();
            to reads_the_line_that_the_write_left {
                equal(Ended::Returned(Ending { exit_code: Some(0), observation: Some("false".to_owned()), sent: vec![], stderr_lines: vec!["a line".to_owned()] }))
            }
            when its_stderr_is_refused {
                let stderr = process::Stderr::Refused;
                to fails_the_write_of_the_child_and_reads_no_line {
                    equal(Ended::Returned(Ending { exit_code: Some(0), observation: Some("true".to_owned()), sent: vec![], stderr_lines: vec![] }))
                }
            }
        }
        when it_does_not_end_within_the_limit {
            let limit = Some(Duration::from_secs(2));
            let root = TempRoot::new("process");
            let held = root.path().join("held");
            let outlived = root.path().join("outlived");
            let case = format!("Holds a lock in {}", root.path().display());
            to is_killed_and_fails_the_leaf_with_its_stderr {
                equal(Ended::Failed(format!("the child that plays {:?} in process_role exits: no progress within 2s; its stderr: [\"holding\"]", case))),
                make(lockable(&held)) be_true,
                make(outlived.exists()) be_false
            }
        }
        when it_is_awaited_inside_a_run {
            let called_on = CalledOn::AThreadOfARun;
            let root = TempRoot::new("process");
            let marker = root.path().join("marker");
            let case = format!("Marks {}", marker.display());
            to is_refused_by_the_stand_without_starting_a_child {
                equal(Ended::Failed("fresh_to_its_end is called on a thread of a run, a worker or a bounded step of support::runtime; a child is started from the thread of the leaf".to_owned())),
                make(marker.exists()) be_false
            }
        }
        // The child that cannot be started and the call in a child are
        // opened for fresh, which starts its child at the same place.
    }

    expect(the_first_line(called_on, step, &case)) as the_first_line_of_a_held_child {
        let called_on = CalledOn::TheThreadOfTheLeaf;
        let step: Option<Duration> = None;
        let case = ANSWERING.to_owned();
        to is_what_it_sent { equal(Ended::Returned(Ok("ready".to_owned()))) }
        when it_sends_nothing {
            let step = Some(Duration::from_secs(2));
            let case = "Sends nothing until it is told".to_owned();
            to is_an_error_with_the_step_once_the_deadline_passed {
                equal(Ended::Returned(Err("the child that plays \"Sends nothing until it is told\" in process_role the first line: no line within 2s; its stderr: []".to_owned())))
            }
        }
        when it_writes_other_lines_past_the_deadline {
            let step = Some(Duration::from_millis(200));
            let case = WRITES_PAST_THE_DEADLINE.to_owned();
            to is_an_error_with_the_step_once_the_deadline_passed {
                equal(Ended::Returned(Err(format!("the child that plays {WRITES_PAST_THE_DEADLINE:?} in process_role the first line: no line within 200ms; its stderr: []"))))
            }
        }
        when it_ends_without_a_line {
            let step = Some(Duration::from_secs(2));
            let case = "Ends without an observation".to_owned();
            to is_an_error_with_the_step_and_the_end_of_the_child {
                equal(Ended::Returned(Err("the child that plays \"Ends without an observation\" in process_role the first line: the child ended with status 0 without that line; its stderr: []".to_owned())))
            }
        }
        when it_is_held_inside_a_run {
            let called_on = CalledOn::AThreadOfARun;
            let root = TempRoot::new("process");
            let marker = root.path().join("marker");
            let case = format!("Marks {}", marker.display());
            to is_refused_by_the_stand_without_starting_a_child {
                equal(Ended::Failed("held is called on a thread of a run, a worker or a bounded step of support::runtime; a child is started from the thread of the leaf".to_owned())),
                make(marker.exists()) be_false
            }
        }
    }

    // A stdout that stays open without a line is it_sends_nothing above.
    expect(the_first_line_on(deadline, end, stdout)) as the_first_line_of_a_held_stand_in {
        let deadline = Deadline::NotPassed;
        let end = HeldEnd::ByItself;
        let stdout: &'static [u8] = b"SENT a\n";
        to is_what_it_sent { equal(Ended::Returned(Ok("a".to_owned()))) }
        when another_line_comes_first {
            let stdout: &'static [u8] = b"other\nSENT a\n";
            to is_the_sent_line_after_it { equal(Ended::Returned(Ok("a".to_owned()))) }
        }
        when its_stdout_ends_without_a_line {
            let stdout: &'static [u8] = b"";
            to is_an_error_with_the_step_and_the_end_of_the_child {
                equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: the child ended with status 0 without that line; its stderr: []"))))
            }
            when the_child_ends_at_a_later_look {
                let end = HeldEnd::AtItsLook(3);
                to is_an_error_with_the_step_and_the_end_of_the_child {
                    equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: the child ended with status 0 without that line; its stderr: []"))))
                }
            }
            when the_child_does_not_end {
                let end = HeldEnd::AfterItsKill;
                to is_an_error_with_the_step_without_the_end_of_the_child {
                    equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: no line within 10s; its stderr: []"))))
                }
            }
        }
        // Once the deadline passes, no look counts: a child that ends at a
        // later look or does not end gives the same refusal, and a line that
        // came is counted by the second read of the time, as when the
        // deadline has not passed; those are not opened here.
        when the_deadline_passes_at_the_first_look_for_the_end_of_the_child {
            let deadline = Deadline::PassesAtTheFirstLookForTheEndOfTheChild;
            let stdout: &'static [u8] = b"";
            to is_an_error_with_the_step_without_the_end_of_the_child {
                equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: no line within 10s; its stderr: []"))))
            }
        }
        when the_deadline_passes_between_two_reads_of_the_time {
            let deadline = Deadline::PassesBetweenTwoReadsOfTheTime;
            to is_an_error_with_the_step_although_the_line_came {
                equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: no line within 10s; its stderr: []"))))
            }
            when another_line_comes_first {
                let stdout: &'static [u8] = b"other\nSENT a\n";
                to is_an_error_with_the_step {
                    equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: no line within 10s; its stderr: []"))))
                }
            }
            when its_stdout_ends_without_a_line {
                let stdout: &'static [u8] = b"";
                to is_an_error_with_the_step_without_the_end_of_the_child {
                    equal(Ended::Returned(Err(format!("the child that plays {ENDING:?} in process_role the first line: no line within 10s; its stderr: []"))))
                }
            }
        }
    }

    expect(a_case(CalledOn::TheThreadOfTheLeaf, None, "process_role", &case)) as a_holder_started_by_a_child {
        let root = TempRoot::new("process");
        let marker = root.path().join("marker");
        let case = format!("Starts a holder that marks {}", marker.display());
        let refusal = format!("held is called in the child that plays {:?}; a child starts no children", case);
        let failed_in_the_child: Ended<()> = Ended::Failed(refusal.clone());
        let observation = format!("{:?}", failed_in_the_child);
        to fails_in_that_child_without_starting_a_child {
            equal(Ended::Returned(Report { observation: observation.clone(), stderr_lines: vec![refusal.clone()] })),
            make(marker.exists()) be_false
        }
    }

    expect(an_answer_to(lines)) as the_answer_of_a_held_child_to_a_told_line {
        let lines = vec!["the command".to_owned()];
        to is_read_after_the_line_reached_it { equal(Ended::Returned(Ok("told the command".to_owned()))) }
        when the_lines_told_fill_the_bytes_a_holder_is_told {
            let lines = vec!["a".repeat(4095)];
            to is_read_after_the_line_reached_it { equal(Ended::Returned(Ok(format!("told {}", "a".repeat(4095))))) }
            when they_are_two_lines {
                let lines = vec!["a".repeat(2047), "b".repeat(2047)];
                to is_read_after_the_last_line_reached_it { equal(Ended::Returned(Ok(format!("told {}", "b".repeat(2047))))) }
            }
        }
        when the_lines_told_would_pass_those_bytes {
            let lines = vec!["a".repeat(4096)];
            to fails_the_leaf_before_the_line_is_told {
                equal(Ended::Failed(format!("the child that plays {ANSWERING:?} in process_role is told 4097 bytes; a holder is told at most 4096; its stderr: []")))
            }
            when they_are_two_lines_each_within_those_bytes {
                let lines = vec!["a".repeat(2047), "b".repeat(2048)];
                to fails_the_leaf_before_the_last_line_is_told {
                    equal(Ended::Failed(format!("the child that plays {ANSWERING:?} in process_role is told 4097 bytes; a holder is told at most 4096; its stderr: []")))
                }
            }
        }
        when the_line_holds_a_line_break {
            let lines = vec!["a\nb".to_owned()];
            to fails_the_leaf_before_the_line_is_told {
                equal(Ended::Failed(format!("the child that plays {ANSWERING:?} in process_role is told \"a\\nb\", which holds a line break; its stderr: []")))
            }
        }
    }

    expect(reached(case, line)) as a_line_reached_as_a_step_of_preparation {
        let case = ANSWERING;
        let line = "ready";
        to lets_the_leaf_go_on { equal(Ended::Returned(())) }
        when the_child_sent_another_line {
            let line = "done";
            to fails_the_leaf_with_both_lines_and_the_stderr {
                equal(Ended::Failed(format!("the child that plays {ANSWERING:?} in process_role sends \"done\": it sent \"ready\"; its stderr: []")))
            }
        }
        when the_child_ends_without_a_line {
            let case = "Ends without an observation";
            to fails_the_leaf_with_the_step_and_the_end_of_the_child {
                equal(Ended::Failed("the child that plays \"Ends without an observation\" in process_role sends \"ready\": the child ended with status 0 without that line; its stderr: []".to_owned()))
            }
        }
    }

    expect(the_end_of_a_holder(step, &case, told)) as the_end_of_a_held_child {
        let step: Option<Duration> = None;
        let case = ANSWERING.to_owned();
        let told: Option<&str> = None;
        to is_its_exit_code_once_its_stdin_is_closed { equal(Ended::Returned(Some(0))) }
        when it_exits_with_another_code {
            let told = Some("exit 3");
            to is_that_code { equal(Ended::Returned(Some(3))) }
        }
        when it_does_not_end_within_the_deadline {
            let step = Some(Duration::from_secs(2));
            let root = TempRoot::new("process");
            let held = root.path().join("held");
            let outlived = root.path().join("outlived");
            let case = format!("Holds a lock in {}", root.path().display());
            let told = Some("stop");
            to is_killed_and_fails_the_leaf_with_its_stderr {
                equal(Ended::Failed(format!("the child that plays {:?} in process_role exits: no progress within 2s; its stderr: [\"holding\"]", case))),
                make(lockable(&held)) be_true,
                make(outlived.exists()) be_false
            }
        }
        // A killed child is opened in on_unix; one that does not end after
        // its kill, in a_held_process_that_does_not_end_after_its_kill.
    }

    expect(a_holder_dropped(&case, dropped)) as a_held_child_whose_holder_drops {
        let root = TempRoot::new("process");
        let held = root.path().join("held");
        let outlived = root.path().join("outlived");
        let case = format!("Holds a lock in {}", root.path().display());
        let dropped = Dropped::AtItsEnd;
        to is_killed_before_the_leaf_goes_on {
            equal(Ended::Returned(())),
            make(lockable(&held)) be_true,
            make(outlived.exists()) be_false
        }
        when the_leaf_panics {
            let dropped = Dropped::WhileTheLeafPanics;
            to is_killed_and_lets_the_panic_of_the_leaf_go_on {
                equal(Ended::Failed("the leaf fails".to_owned())),
                make(lockable(&held)) be_true,
                make(outlived.exists()) be_false
            }
        }
    }

    expect(a_stand_in_held(last, end, step, passes)) as a_held_process_that_does_not_end_after_its_kill {
        let end = HeldEnd::Never;
        let last = LastUse::Drop;
        let step = SPENT_STEP;
        let passes: &[Duration] = &[Duration::ZERO];
        to fails_the_leaf_as_its_holder_drops {
            equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDLESS:?} in process_role ends after its kill: no progress within 50ms; its stderr: []")), kills: 1 })
        }
        when the_leaf_kills_it {
            let last = LastUse::Kill;
            to fails_the_leaf {
                equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDLESS:?} in process_role ends after its kill: no progress within 50ms; its stderr: []")), kills: 1 })
            }
        }
        when the_leaf_ends_it {
            let last = LastUse::End;
            to fails_the_leaf {
                equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDLESS:?} in process_role exits: no progress within 50ms, and its end is not seen within 50ms of the attempt to kill it; its stderr: []")), kills: 1 })
            }
        }
    }

    // The end of the process and the last use of its holder share the kill
    // of the drop, so they are crossed in full.
    expect(a_stand_in_held(last, end, step, passes)) as a_held_process_that_ends {
        let end = HeldEnd::ByItself;
        let last = LastUse::Drop;
        let step = UNSPENT_STEP;
        let passes: &[Duration] = &[Duration::ZERO];
        to is_killed_once_as_its_holder_drops {
            equal(Outlived { ended: Ended::Returned(None), kills: 1 })
        }
        when the_leaf_kills_it {
            let last = LastUse::Kill;
            to is_killed_once_and_gives_its_exit_code {
                equal(Outlived { ended: Ended::Returned(Some(0)), kills: 1 })
            }
        }
        when the_leaf_ends_it {
            let last = LastUse::End;
            to gives_its_exit_code_without_a_kill {
                equal(Outlived { ended: Ended::Returned(Some(0)), kills: 0 })
            }
        }
        when it_ends_only_after_its_kill {
            let end = HeldEnd::AfterItsKill;
            to is_killed_once_as_its_holder_drops {
                equal(Outlived { ended: Ended::Returned(None), kills: 1 })
            }
            when the_leaf_kills_it {
                let last = LastUse::Kill;
                to is_killed_once_and_gives_its_exit_code {
                    equal(Outlived { ended: Ended::Returned(Some(0)), kills: 1 })
                }
            }
            when the_leaf_ends_it {
                let last = LastUse::End;
                let step = SPENT_STEP;
                to is_killed_once_and_fails_the_leaf {
                    equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role exits: no progress within 50ms; its stderr: []")), kills: 1 })
                }
            }
        }
        // Once the deadline passes, no look counts, so a process that ends
        // only after its kill gives the same refusals; it is not opened here.
        when the_deadline_passes_between_two_reads_of_the_time {
            let passes: &[Duration] = &[UNSPENT_STEP];
            to fails_the_leaf_as_its_holder_drops {
                equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role ends after its kill: no progress within 10s; its stderr: []")), kills: 1 })
            }
            when the_leaf_kills_it {
                let last = LastUse::Kill;
                to fails_the_leaf {
                    equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role ends after its kill: no progress within 10s; its stderr: []")), kills: 1 })
                }
            }
            when the_leaf_ends_it {
                let last = LastUse::End;
                to is_killed_once_and_fails_the_leaf {
                    equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role exits: no progress within 10s, and its end is not seen within 10s of the attempt to kill it; its stderr: []")), kills: 1 })
                }
                when it_passes_only_in_the_wait_for_the_end_of_its_stdout {
                    let passes: &[Duration] = &[Duration::ZERO, UNSPENT_STEP];
                    to fails_the_leaf_without_a_kill {
                        equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role closes its stdout: no progress within 10s; its stderr: []")), kills: 0 })
                    }
                }
            }
        }
    }

    // A stdout that ends with its process is a_held_process_that_ends.
    expect(a_stand_in_ended_with_its_stdout_open()) as a_held_process_whose_stdout_stays_open_after_its_end {
        to fails_the_leaf_as_the_leaf_ends_it_without_a_kill {
            equal(Outlived { ended: Ended::Failed(format!("the child that plays {ENDING:?} in process_role closes its stdout: no progress within 50ms; its stderr: []")), kills: 0 })
        }
    }

    expect(an_ending(CalledOn::TheThreadOfTheLeaf, None, "Drops a holder of a process that does not end while its leaf panics", process::Stderr::Read)) as a_holder_of_a_process_that_does_not_end_dropped_while_the_leaf_panics {
        to lets_the_panic_of_the_leaf_go_on {
            equal(Ended::Returned(Ending { exit_code: Some(0), observation: Some("Failed(\"the leaf fails\")".to_owned()), sent: vec![], stderr_lines: vec![] }))
        }
    }

    expect(the_test_of(thread)) as the_test_of_the_calling_thread {
        let thread = CallingThread::TheThreadOfTheLeaf;
        to is_the_path_of_the_leaf {
            equal(Ended::Returned("expect_the_test_of_the_calling_thread::to_is_the_path_of_the_leaf".to_owned()))
        }
        when it_is_a_thread_without_a_name {
            let thread = CallingThread::AThreadWithoutAName;
            to fails_the_leaf { equal(Ended::Failed("this_test is called on a thread without a name".to_owned())) }
        }
    }

    expect(looked_for(looks)) as a_look_until_a_deadline {
        let looks: &[Look] = &[Look::Sees(0, 7)];
        to gives_what_the_first_look_saw { equal(Looked { gave: Some(7), looks: 1 }) }
        when the_looks_before_the_deadline_see_nothing_at_first {
            let looks: &[Look] = &[Look::Nothing(0), Look::Nothing(0), Look::Sees(0, 7), Look::Sees(0, 8)];
            to gives_the_first_value_seen_and_looks_no_more { equal(Looked { gave: Some(7), looks: 3 }) }
        }
        when the_first_look_sees_only_at_the_deadline {
            let looks: &[Look] = &[Look::Sees(50, 7)];
            to gives_nothing { equal(Looked { gave: None, looks: 1 }) }
        }
        when a_later_look_sees_only_after_the_deadline {
            let looks: &[Look] = &[Look::Nothing(0), Look::Sees(50, 7)];
            to gives_nothing { equal(Looked { gave: None, looks: 2 }) }
        }
        when the_looks_see_nothing_until_the_deadline {
            let looks: &[Look] = &[Look::Nothing(20), Look::Nothing(20), Look::Nothing(20), Look::Nothing(20), Look::Nothing(20), Look::Sees(20, 7)];
            to gives_nothing_and_looks_no_more_after_it { equal(Looked { gave: None, looks: 3 }) }
        }
    }

    expect(awaited(ends, kill_takes)) as a_process_awaited_within_a_limit {
        let ends = Ends::AtTheFirstLook;
        let kill_takes = 0;
        to gives_its_end_without_killing_it {
            equal(AwaitedStandIn { gave: Ok(7), kills: 0, looks: 1 })
        }
        when it_ends_only_after_its_kill {
            let ends = Ends::AfterItsKill(10);
            to is_killed_once_and_fails_with_no_progress {
                equal(AwaitedStandIn { gave: Err("exits: no progress within 50ms".to_owned()), kills: 1, looks: 4 })
            }
            when its_kill_takes_most_of_the_limit {
                let ends = Ends::AfterItsKill(60);
                let kill_takes = 40;
                to fails_with_its_end_not_seen_within_the_limit_of_the_attempt {
                    equal(AwaitedStandIn { gave: Err("exits: no progress within 50ms, and its end is not seen within 50ms of the attempt to kill it".to_owned()), kills: 1, looks: 4 })
                }
            }
            when it_ends_long_after_the_limit_of_its_kill {
                let ends = Ends::AfterItsKill(500);
                to looks_no_more_after_the_limit_and_fails_with_its_end_not_seen {
                    equal(AwaitedStandIn { gave: Err("exits: no progress within 50ms, and its end is not seen within 50ms of the attempt to kill it".to_owned()), kills: 1, looks: 6 })
                }
            }
        }
    }

    expect(killed(ends, kill_takes)) as a_process_killed_within_a_limit {
        let ends = Ends::AfterItsKill(10);
        let kill_takes = 0;
        to is_killed_once_and_gives_its_end {
            equal(AwaitedStandIn { gave: Ok(7), kills: 1, looks: 1 })
        }
        when its_kill_takes_most_of_the_limit {
            let kill_takes = 40;
            to fails_with_its_end_not_seen_within_the_limit {
                equal(AwaitedStandIn { gave: Err("ends after its kill: no progress within 50ms".to_owned()), kills: 1, looks: 1 })
            }
        }
        when it_ends_long_after_the_limit {
            let ends = Ends::AfterItsKill(500);
            to looks_no_more_after_the_limit_and_fails_with_its_end_not_seen {
                equal(AwaitedStandIn { gave: Err("ends after its kill: no progress within 50ms".to_owned()), kills: 1, looks: 3 })
            }
        }
    }

    expect(the_sent_lines_of(&format!("{}{}", WRITES, stdout))) as the_sent_lines_of_a_stdout {
        let stdout = "\nSENT a\n";
        to are_the_same_for_an_ending_and_for_reads_of_one_line { equal(Ended::Returned(SentLines { at_its_end: vec!["a".to_owned()], one_at_a_time: vec!["a".to_owned()] })) }
        when a_carriage_return_ends_a_line {
            let stdout = "\nSENT a\r\n";
            to keep_it_in_the_line_for_both {
                equal(Ended::Returned(SentLines { at_its_end: vec!["a\r".to_owned()], one_at_a_time: vec!["a\r".to_owned()] }))
            }
        }
        when a_carriage_return_is_inside_a_line {
            let stdout = "\nSENT a\rb\n";
            to keep_it_in_the_line_for_both {
                equal(Ended::Returned(SentLines { at_its_end: vec!["a\rb".to_owned()], one_at_a_time: vec!["a\rb".to_owned()] }))
            }
        }
        when the_last_line_has_no_line_break {
            let stdout = "\nSENT a\nSENT b";
            to take_no_line_from_its_bytes_for_both {
                equal(Ended::Returned(SentLines { at_its_end: vec!["a".to_owned()], one_at_a_time: vec!["a".to_owned()] }))
            }
        }
    }

    expect(the_sent_lines_of(WRITES_PAST_A_PIPE)) as a_line_sent_after_more_lines_than_a_pipe_holds {
        to is_the_same_for_an_ending_and_for_reads_of_one_line { equal(Ended::Returned(SentLines { at_its_end: vec!["a".to_owned()], one_at_a_time: vec!["a".to_owned()] })) }
    }

    expect(an_answer(None, &format!("{}{}", WRITES, stdout))) as the_observation_in_the_stdout_of_a_child_that_exited_with_status_0 {
        let stdout = "\nOBSERVED 7\n";
        to is_the_rest_of_its_line {
            equal(Ended::Returned(Ok(Report { observation: "7".to_owned(), stderr_lines: vec![] })))
        }
        when a_carriage_return_ends_its_line {
            let stdout = "\nOBSERVED 7\r\n";
            to keeps_the_carriage_return {
                equal(Ended::Returned(Ok(Report { observation: "7\r".to_owned(), stderr_lines: vec![] })))
            }
        }
        when its_line_has_no_line_break {
            let stdout = "\nOBSERVED 7";
            to is_missing {
                equal(Ended::Returned(Err(format!("the child that plays {:?} in process_role exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: []", format!("{}{}", WRITES, stdout)))))
            }
        }
    }

    expect(the_place_sent_by_a_child_held_in(&place)) as the_place_of_a_held_child {
        let place = PathBuf::from("/a place/of the child");
        to is_the_path_it_was_given { equal(Ended::Returned(Ok(format!("{:?}", place)))) }
        // A path that is not UTF-8 is opened in on_unix.
    }

    expect(ended(process::place)) as the_place_of_a_process_that_was_given_none {
        to fails_the_leaf { equal(Ended::Failed("place is called in a process that was given no place".to_owned())) }
    }

    expect(an_answer(limit, &case)) as the_answer_of_a_fresh_process {
        let limit: Option<Duration> = None;
        let case = "Observes its case".to_owned();
        to is_the_report_of_the_case {
            equal(Ended::Returned(Ok(Report { observation: "\"Observes its case\"".to_owned(), stderr_lines: vec![] })))
        }
        when it_ends_in_failure {
            let case = "Fails".to_owned();
            to is_an_error_with_its_status_and_its_stderr {
                equal(Ended::Returned(Err("the child that plays \"Fails\" in process_role failed with status 3; it reported the observations []; its stderr: [\"the case fails\"]".to_owned())))
            }
        }
        when it_ends_without_an_observation {
            let case = "Ends without an observation".to_owned();
            to is_an_error_with_the_role_the_case_and_its_stderr {
                equal(Ended::Returned(Err("the child that plays \"Ends without an observation\" in process_role exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: []".to_owned())))
            }
        }
        when it_does_not_end_within_the_limit {
            let limit = Some(Duration::from_secs(2));
            let root = TempRoot::new("process");
            let held = root.path().join("held");
            let outlived = root.path().join("outlived");
            let case = format!("Holds a lock in {}", root.path().display());
            to is_killed_and_is_an_error_with_its_stderr {
                equal(Ended::Returned(Err(format!("the child that plays {:?} in process_role exits: no progress within 2s; its stderr: [\"holding\"]", case)))),
                make(lockable(&held)) be_true,
                make(outlived.exists()) be_false
            }
        }
        // The refusals before a child starts are those of fresh, at the same
        // place, opened in a_case_played_in_a_fresh_process.
    }

    expect(an_attempt(while_held, after_the_release)) as an_attempt_made_while_a_holder_is_alive {
        let while_held = WhileHeld::Returns;
        let after_the_release = AfterTheRelease::Returns;
        to reports_that_it_completed_under_the_hold {
            equal(Ended::Returned(Observed { attempt: Attempt::Completed, holder_alive: true }))
        }
        when it_finds_its_lock_held {
            let while_held = WhileHeld::FindsItsLockHeld;
            to reports_that_it_waited_and_went_on_after_the_release {
                equal(Ended::Returned(Observed { attempt: Attempt::WaitedForRelease, holder_alive: false }))
            }
            when it_does_not_return_after_the_release {
                let after_the_release = AfterTheRelease::DoesNotReturn;
                to fails_with_the_name_of_the_step {
                    equal(Ended::Failed("the attempt returns after the release: no progress within 2s".to_owned()))
                }
            }
            when it_panics_after_the_release {
                let after_the_release = AfterTheRelease::Panics;
                to fails_with_its_own_message { equal(Ended::Failed("the attempt fails".to_owned())) }
            }
        }
        // What the attempt does after the release applies only to an attempt
        // that found its lock held.
        when it_neither_returns_nor_finds_its_lock_held {
            let while_held = WhileHeld::NeitherReturnsNorFinds;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the attempt returns or finds its lock held: no progress within 2s".to_owned()))
            }
        }
        when it_panics {
            let while_held = WhileHeld::Panics;
            to fails_with_its_own_message { equal(Ended::Failed("the attempt fails".to_owned())) }
        }
    }

    expect(an_attempt_over_two_holders(announces)) as an_attempt_made_while_two_holders_are_alive {
        let announces = Announces::TheFirstThenTheSecond;
        to releases_each_holder_it_announces_and_keeps_the_other_alive {
            equal(OverTwoHolders { announced: vec![0, 1], alive: vec![[true, true], [false, true], [false, false]] })
        }
        when it_announces_the_second_holder_first {
            let announces = Announces::TheSecondThenTheFirst;
            to releases_each_holder_it_announces_and_keeps_the_other_alive {
                equal(OverTwoHolders { announced: vec![1, 0], alive: vec![[true, true], [true, false], [false, false]] })
            }
        }
        when it_announces_only_the_second_holder {
            let announces = Announces::OnlyTheSecond;
            to releases_the_second_holder_alone {
                equal(OverTwoHolders { announced: vec![1], alive: vec![[true, true], [true, false]] })
            }
        }
        when it_announces_neither_holder {
            let announces = Announces::Neither;
            to returns_with_both_holders_alive {
                equal(OverTwoHolders { announced: vec![], alive: vec![[true, true]] })
            }
        }
    }

    expect(awaiting(Step::AnEventAtTheDeadline)) as a_step_whose_event_comes_with_its_deadline {
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the event at the deadline: no progress within 2s".to_owned()))
        }
    }

    expect(steps_with_a_deadline_of(step_ms, polled_in)) as a_future_with_a_step_deadline_of_its_own {
        let step_ms = 25;
        let polled_in = PolledIn::ANamedRun(RUN_STEP_MS);
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the awaited event: no progress within 25ms".to_owned()))
        }
        when the_named_run_limit_is_twice_its_deadline {
            let step_ms = 2_000;
            let polled_in = PolledIn::ANamedRun(2_000);
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the awaited event: no progress within 2s".to_owned()))
            }
        }
        when the_named_run_limit_is_less_than_twice_its_deadline {
            let step_ms = 2_001;
            let polled_in = PolledIn::ANamedRun(2_000);
            to is_refused_by_the_stand {
                equal(Ended::Failed("with_step_deadline_ms sets a deadline for steps in a run whose limits the leaf names with run_with_deadline_ms and whose run limit is at least twice that deadline; revisit it for a step deadline of 2.001s in a run limited to 4s".to_owned()))
            }
        }
        when the_limits_come_from_the_environment {
            let polled_in = PolledIn::TheThreadOfTheLeaf;
            to is_refused_by_the_stand {
                equal(Ended::Failed("with_step_deadline_ms sets a deadline for steps in a run whose limits the leaf names with run_with_deadline_ms and whose run limit is at least twice that deadline; revisit it for a step deadline of 25ms under the limits of the environment".to_owned()))
            }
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
        when it_finishes_after_eight_turns_of_the_runtime {
            let spawned = Spawned::FinishingAfterEightTurnsOfTheRuntime;
            to has_finished_when_settle_returns { equal(true) }
        }
        when it_finishes_after_four_exchanges_in_memory {
            let spawned = Spawned::FinishingAfterFourExchangesInMemory;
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

    expect(after_late_work(end, work)) as a_root_made_by_the_future_of_a_run {
        let work = LateWork::WritesBelowTheRoot;
        let end = FutureEnd::Returning;
        to is_removed_after_the_blocking_work_that_writes_below_it {
            equal(AfterTheRun { run: Ended::Returned(7), root_on_disk: false })
        }
        when the_future_panics {
            let end = FutureEnd::Panicking;
            to is_removed_after_the_blocking_work_that_writes_below_it {
                equal(AfterTheRun {
                    run: Ended::Failed("the subject fails".to_owned()),
                    root_on_disk: false,
                })
            }
        }
        when its_blocking_work_outlasts_the_step_deadline {
            let work = LateWork::OutlastsTheStepDeadline;
            to is_removed_once_the_step_deadline_has_passed {
                equal(AfterTheRun { run: Ended::Returned(7), root_on_disk: false })
            }
            when the_future_panics {
                let end = FutureEnd::Panicking;
                to is_removed_once_the_step_deadline_has_passed {
                    equal(AfterTheRun {
                        run: Ended::Failed("the subject fails".to_owned()),
                        root_on_disk: false,
                    })
                }
            }
        }
    }
}

/// The children of `support::process` that a signal ends.
#[cfg(unix)]
mod on_unix {
    use super::*;
    use std::os::unix::{ffi::OsStrExt, process::ExitStatusExt};

    lets_expect! {
        expect(process::reported(std::process::ExitStatus::from_raw(6), &["".to_owned(), "OBSERVED 7".to_owned()], vec!["a line".to_owned()])) as the_report_of_a_child {
            when a_signal_ended_it_after_it_observed {
                to is_a_failure_with_the_signal_its_observations_and_its_stderr {
                    equal(Err::<Report, String>("failed with signal: 6 (SIGABRT); it reported the observations [\"7\"]; its stderr: [\"a line\"]".to_owned()))
                }
            }
        }

        expect(process::ending(std::process::ExitStatus::from_raw(6), &["".to_owned(), "OBSERVED 7".to_owned(), "".to_owned(), "SENT x".to_owned()], vec!["a line".to_owned()])) as the_ending_of_a_child {
            when a_signal_ended_it_after_it_observed_and_sent {
                to has_no_exit_code_and_what_it_reported {
                    equal(Ok::<Ending, String>(Ending { exit_code: None, observation: Some("7".to_owned()), sent: vec!["x".to_owned()], stderr_lines: vec!["a line".to_owned()] }))
                }
            }
        }

        expect(an_ending(CalledOn::TheThreadOfTheLeaf, None, "Aborts after it observed", process::Stderr::Read)) as a_child_that_aborts {
            to gives_no_exit_code_and_what_it_observed {
                equal(Ended::Returned(Ending { exit_code: None, observation: Some("7".to_owned()), sent: vec![], stderr_lines: vec![] }))
            }
        }

        expect(ended(|| { let mut holder = process::held("process_role", ANSWERING); holder.reach("ready"); holder.kill() })) as a_held_child_killed_by_its_leaf {
            to gives_no_exit_code { equal(Ended::Returned(None)) }
        }

        expect(the_place_sent_by_a_child_held_in(&place)) as the_place_of_a_held_child {
            when it_is_not_utf_8 {
                let place = PathBuf::from(OsStr::from_bytes(b"/caf\xff"));
                to is_the_path_it_was_given { equal(Ended::Returned(Ok(format!("{:?}", place)))) }
            }
        }
    }
}

/// How a leaf whose site [`support::taken::Taken::prepare`] laid out ends.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum LeafEnd {
    Returns,
    Unwinds,
}

/// Each value of `Taken` whose leaf, which lays a site out with
/// `Taken::prepare`, takes the name with `Taken::take` and ends as `leaf`
/// says, ends otherwise or leaves a directory below its root without a
/// permission of its owner, with how the leaf ended and those directories.
///
/// The site holds the directories `folder` and `other`, each with the files
/// `entry` and `target`, and lies next to `outside`, which holds `entry`.
#[cfg(unix)]
fn sites_left_without_the_permissions_of_their_owner(leaf: LeafEnd) -> Vec<String> {
    use support::taken::Taken;
    Taken::ALL
        .into_iter()
        .filter_map(|taken| {
            let root = TempRoot::new("support_taken");
            let (site, outside) = (root.join("site"), root.join("outside"));
            for directory in [site.join("folder"), site.join("other"), outside.clone()] {
                std::fs::create_dir_all(&directory).expect("a directory of the site");
                for name in ["entry", "target"] {
                    std::fs::write(directory.join(name), name).expect("a file of the site");
                }
            }
            let ended = ended(|| {
                let _laid = taken.prepare(&site).expect("the site is laid out");
                taken
                    .take(&site, &outside, "entry", "target")
                    .expect("the name is taken");
                if let LeafEnd::Unwinds = leaf {
                    std::panic::resume_unwind(Box::new("the leaf fails"));
                }
            });
            let due = match leaf {
                LeafEnd::Returns => Ended::Returned(()),
                LeafEnd::Unwinds => Ended::Failed("the leaf fails".to_owned()),
            };
            let closed = closed_below(&root, &root);
            (ended != due || !closed.is_empty())
                .then(|| format!("{taken:?}: {ended:?}, {closed:?}"))
        })
        .collect()
}

/// The paths, relative to `root`, of `directory` and the directories below
/// it, but one behind a symlink, that lack a permission of their owner; each
/// gets them once it is seen, so that the root can be removed.
#[cfg(unix)]
fn closed_below(root: &Path, directory: &Path) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::symlink_metadata(directory)
        .expect("the mode of a directory")
        .permissions()
        .mode();
    let mut closed = Vec::new();
    if mode & 0o700 != 0o700 {
        let path = directory
            .strip_prefix(root)
            .expect("a directory below the root");
        closed.push(path.display().to_string());
        support::mode::set(directory, 0o700).expect("the permissions of the owner");
    }
    for entry in std::fs::read_dir(directory).expect("the entries of a directory") {
        let entry = entry.expect("an entry of a directory");
        if entry.file_type().expect("the type of an entry").is_dir() {
            closed.extend(closed_below(root, &entry.path()));
        }
    }
    closed
}

/// Whether `support::socket::socket` makes a socket at `<name>/socket`
/// below a new root, or the error it gives.
#[cfg(unix)]
fn a_socket_made_in(name: &str) -> Result<bool, String> {
    use std::os::unix::fs::FileTypeExt;
    let root = TempRoot::new("support_socket");
    let directory = root.join(name);
    std::fs::create_dir(&directory).expect("the directory of the socket");
    let at = directory.join("socket");
    drop(support::socket::socket(&root, &at).map_err(|error| error.to_string())?);
    let status = std::fs::symlink_metadata(&at).map_err(|error| error.to_string())?;
    Ok(status.file_type().is_socket())
}

#[cfg(unix)]
lets_expect! {
    expect(sites_left_without_the_permissions_of_their_owner(leaf)) as a_site_laid_out_for_a_taken_name {
        let leaf = LeafEnd::Returns;
        to gives_each_directory_the_permissions_of_its_owner_as_the_leaf_returns { equal(Vec::<String>::new()) }
        when the_leaf_unwinds {
            let leaf = LeafEnd::Unwinds;
            to gives_each_directory_the_permissions_of_its_owner_as_the_leaf_unwinds { equal(Vec::<String>::new()) }
        }
    }

    expect(a_socket_made_in(&name)) as a_socket_of_a_fixture {
        let name = "short".to_owned();
        to is_a_socket_at_its_path { equal(Ok(true)) }
        when its_path_is_longer_than_a_socket_address_holds {
            let name = "d".repeat(120);
            to is_a_socket_at_its_path { equal(Ok(true)) }
        }
    }
}

/// A name of a directory that is UTF-8.
#[cfg(target_os = "linux")]
const UTF_8_NAME: &[u8] = b"named_";
/// A name of a directory that is not UTF-8.
#[cfg(target_os = "linux")]
const NOT_UTF_8_NAME: &[u8] = b"caf\xff_";

/// How `support::root::TempRoot::of` ends for a new directory below a root
/// whose name begins with `prefix`, with its path in `Debug` form replaced
/// by `<path>`.
#[cfg(target_os = "linux")]
fn a_root_of_a_directory_named(prefix: &[u8]) -> Ended<()> {
    use std::os::unix::ffi::OsStrExt;
    let parent = TempRoot::new("support_root");
    let directory = tempfile::Builder::new()
        .prefix(OsStr::from_bytes(prefix))
        .tempdir_in(parent.path())
        .expect("a directory with that name");
    let path = format!("{:?}", directory.path());
    match ended(move || drop(TempRoot::of(directory))) {
        Ended::Failed(message) => Ended::Failed(message.replace(&path, "<path>")),
        returned => returned,
    }
}

#[cfg(target_os = "linux")]
lets_expect! {
    expect(a_root_of_a_directory_named(prefix)) as a_root_of_a_temporary_directory {
        let prefix = UTF_8_NAME;
        to is_made { equal(Ended::Returned(())) }
        when its_path_is_not_utf_8 {
            let prefix = NOT_UTF_8_NAME;
            to fails_with_its_path {
                equal(Ended::Failed("the temporary directory <path> has a path that is not UTF-8; a specification writes the path of its root as text".to_owned()))
            }
        }
    }
}

/// What a scripted peer does with the one connection it accepts.
#[derive(Clone, Copy, Debug)]
enum Script {
    /// Reads until the client has finished writing, writes the bytes, and
    /// closes the connection in order.
    Answers(&'static [u8]),
    /// Reads until the client has finished writing and resets the
    /// connection.
    ReadsAndResets,
    /// Stops reading after a read that takes at most one byte of the request,
    /// or finds its end, and resets the connection.
    StopsReading,
    /// Reads until the client has finished writing and holds the connection
    /// without writing until the leaf ends.
    NeverAnswers,
    /// Holds the connection without reading more of the request or writing
    /// until the leaf ends.
    NeverReads,
}

/// A peer that plays `script` on a new listener, from a thread that is
/// never joined, and the sender whose drop, when the leaf ends, lets a peer
/// that holds its connection end.
///
/// The peer plays no script before the first byte of the request or the end of
/// the writing of the client has arrived on the accepted connection.
fn scripted(script: Script) -> (SocketAddr, mpsc::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (hold, held) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut first = [0; 1];
        loop {
            match socket.read(&mut first) {
                Ok(_) => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => panic!("the scripted peer cannot read the request: {error}"),
            }
        }
        let read_to_the_end = |socket: &mut TcpStream| {
            let mut request = Vec::new();
            socket.read_to_end(&mut request).unwrap();
        };
        match script {
            Script::Answers(bytes) => {
                read_to_the_end(&mut socket);
                socket.write_all(bytes).unwrap();
            }
            Script::ReadsAndResets => {
                read_to_the_end(&mut socket);
                socket2::SockRef::from(&socket)
                    .set_linger(Some(Duration::ZERO))
                    .unwrap();
            }
            Script::StopsReading => {
                socket2::SockRef::from(&socket)
                    .set_linger(Some(Duration::ZERO))
                    .unwrap();
            }
            Script::NeverAnswers => {
                read_to_the_end(&mut socket);
                let _ = held.recv();
            }
            Script::NeverReads => {
                let _ = held.recv();
            }
        }
    });
    (address, hold)
}

/// A response head and body as text.
#[derive(Debug, PartialEq)]
struct Seen {
    status: u16,
    headers: Vec<(String, String)>,
    body: Option<String>,
}

fn seen(framed: wire::Framed) -> Seen {
    Seen {
        status: framed.head.status,
        headers: lines_of(framed.head.headers),
        body: match framed.body {
            Body::Forbidden => None,
            Body::Complete(bytes) => Some(String::from_utf8(bytes).unwrap()),
        },
    }
}

fn lines_of(headers: Vec<(String, Vec<u8>)>) -> Vec<(String, String)> {
    headers
        .into_iter()
        .map(|(name, value)| (name, String::from_utf8(value).unwrap()))
        .collect()
}

/// What a connection carried, as text.
#[derive(Debug, PartialEq)]
struct Carried {
    head: Option<(u16, Vec<(String, String)>)>,
    after_head: String,
    status_lines: usize,
    end: End,
}

const GET: &[u8] = b"GET / HTTP/1.1\r\nhost: example.test\r\n\r\n";
const HEAD: &[u8] = b"HEAD / HTTP/1.1\r\nhost: example.test\r\n\r\n";

/// What a connection to a peer that plays `script` carries after the client
/// sent `request` and finished writing.
fn carried(script: Script, request: &'static [u8]) -> Ended<Carried> {
    let (address, _hold) = scripted(script);
    ended(|| {
        let mut peer = TcpPeer::connect(address);
        let sent = peer.send(request);
        peer.finish_writing();
        let ended = peer.read_to_end(sent);
        assert_eq!(
            ended.write_stopped_at, None,
            "the request was written whole"
        );
        Carried {
            head: ended.head.map(|head| (head.status, lines_of(head.headers))),
            after_head: String::from_utf8(ended.after_head).unwrap(),
            status_lines: ended.status_lines,
            end: ended.end,
        }
    })
}

/// How much of a request the socket took.
#[derive(Debug, PartialEq)]
enum Written {
    All,
    StoppedBeforeTheEnd,
}

/// The size of the request written to a peer that may stop reading.
const LARGE_REQUEST: usize = 16 * 1024 * 1024;

/// How much of a large request the socket of a client takes when the peer
/// plays `script`.
fn written(script: Script) -> Written {
    let (address, _hold) = scripted(script);
    let mut peer = TcpPeer::connect(address);
    let sent = peer.send(&vec![b'x'; LARGE_REQUEST]);
    peer.finish_writing();
    match peer.read_to_end(sent).write_stopped_at {
        None => Written::All,
        Some(at) if at < LARGE_REQUEST => Written::StoppedBeforeTheEnd,
        Some(at) => panic!("the socket took {at} bytes of {LARGE_REQUEST}"),
    }
}

/// The responses that a client reads for `calls`, sent in one write before
/// it finished writing, from a peer that plays `script`.
fn responses(script: Script, calls: &[Call]) -> Ended<Vec<Seen>> {
    let (address, _hold) = scripted(script);
    ended(|| {
        let mut peer = TcpPeer::connect(address);
        let request: Vec<u8> = calls
            .iter()
            .map(|call| call.clone().header("host", "example.test"))
            .flat_map(|call| wire::request(&call, Version::Http11, Framing::ContentLength))
            .collect();
        peer.send(&request).expect("the peer takes the requests");
        peer.finish_writing();
        calls.iter().map(|call| seen(peer.response(call))).collect()
    })
}

/// What a client reads from a peer that plays `Script::Answers(answer)`
/// after it sent `GET /` and finished writing: the data of the first chunk
/// of the response, then the connection read to its end.
fn the_first_chunk_of(answer: &'static [u8]) -> Ended<(String, Carried)> {
    let (address, _hold) = scripted(Script::Answers(answer));
    ended(|| {
        let mut peer = TcpPeer::connect(address);
        let call = get_on("/");
        let sent = peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        peer.finish_writing();
        let data = String::from_utf8(peer.first_chunk(&call)).unwrap();
        let ended = peer.read_to_end(sent);
        (
            data,
            Carried {
                head: ended.head.map(|head| (head.status, lines_of(head.headers))),
                after_head: String::from_utf8(ended.after_head).unwrap(),
                status_lines: ended.status_lines,
                end: ended.end,
            },
        )
    })
}

/// What the root future of a run does before it sets up its peer.
#[derive(Clone, Copy, Debug)]
enum Setup {
    /// Nothing.
    Prompt,
    /// Blocks the thread of the run for [`SLOW_SETUP`].
    Slow,
}

/// Four times the step deadline of 25 ms of the leaves that take
/// [`Setup::Slow`]: a setup that outlasts twice that deadline.
const SLOW_SETUP: Duration = Duration::from_millis(100);

impl Setup {
    #[allow(
        clippy::disallowed_methods,
        reason = "a setup that blocks the thread of the run for SLOW_SETUP; the duration is a value of the leaves whose subject is the deadline of the support"
    )]
    fn perform(self) {
        match self {
            Self::Prompt => {}
            Self::Slow => std::thread::sleep(SLOW_SETUP),
        }
    }
}

/// How a run with a step deadline of [`RUN_STEP_MS`] ends whose root future
/// performs `setup` and reads a response from a peer that never answers,
/// with a step deadline of 25 ms.
fn the_response_of_a_silent_peer(setup: Setup) -> Ended<Seen> {
    let (address, _hold) = scripted(Script::NeverAnswers);
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            setup.perform();
            let mut peer = TcpPeer::connect(address);
            let call = get_on("/");
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ))
            .expect("the peer takes the request");
            peer.finish_writing();
            with_step_deadline_ms(25, async { seen(peer.response(&call)) }).await
        })
    })
}

/// The head of a response with the status `status` and the header lines
/// `lines`.
fn head_with(status: u16, lines: &[(&str, &str)]) -> Head {
    Head {
        status,
        reason: String::new(),
        headers: lines
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec()))
            .collect(),
    }
}

/// The size of the request of [`the_write_to_a_peer_that_never_reads`]:
/// 64 MiB, more than the socket buffers of a connection over the loopback
/// interface take while the peer reads nothing.
const UNREAD_REQUEST: usize = 64 * 1024 * 1024;

/// How a run with a step deadline of [`RUN_STEP_MS`] ends whose root future
/// connects to a peer that never reads, and writes [`UNREAD_REQUEST`] bytes
/// to it with a step deadline of 25 ms.
fn the_write_to_a_peer_that_never_reads() -> Ended<Result<(), usize>> {
    let (address, _hold) = scripted(Script::NeverReads);
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            let mut peer = TcpPeer::connect(address);
            let request = vec![0; UNREAD_REQUEST];
            with_step_deadline_ms(25, async { peer.send(&request) }).await
        })
    })
}

/// Whether a client finishes writing after its request.
#[derive(Clone, Copy, Debug)]
enum Writing {
    Finished,
    Open,
}

/// What a client does once it has read the end of a connection.
#[derive(Clone, Copy, Debug)]
enum Then {
    ReadsAgain,
    Writes,
}

/// The step deadline of what a client does after the end of a connection.
#[derive(Clone, Copy, Debug)]
enum DeadlineAfterTheEnd {
    /// The one of the run, which the connect took.
    OfTheConnect,
    /// Another one, set with `with_step_deadline_ms`.
    Changed,
}

/// The step deadline of [`DeadlineAfterTheEnd::Changed`], in milliseconds.
const CHANGED_STEP_MS: u64 = 5_000;

/// What a client on TCP saw: the end that its read to the end saw, and
/// what it did next.
#[derive(Debug, PartialEq)]
struct AfterTheEnd {
    end: End,
    then: Done,
}

#[derive(Debug, PartialEq)]
enum Done {
    /// The end that a second read to the end saw.
    Read(End),
    /// What a second write of the request returned.
    Written(Result<(), usize>),
}

/// What a client on TCP sees in a run with a step deadline of
/// [`RUN_STEP_MS`]: it connects to a peer that plays `script`, sends a
/// `GET`, finishes writing as `writing` says, reads to the end of the
/// connection, and then does `then` with the step deadline that `deadline`
/// names. A peer that ends the connection while the writing of the client
/// is open is one that resets it: [`Script::Answers`] answers once the
/// client has finished writing.
fn after_the_end(
    script: Script,
    writing: Writing,
    then: Then,
    deadline: DeadlineAfterTheEnd,
) -> Ended<AfterTheEnd> {
    let (address, _hold) = scripted(script);
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            let mut peer = TcpPeer::connect(address);
            let sent = peer.send(GET);
            if let Writing::Finished = writing {
                peer.finish_writing();
            }
            let end = peer.read_to_end(sent).end;
            let next = async {
                match then {
                    Then::ReadsAgain => Done::Read(peer.read_to_end(Ok(())).end),
                    Then::Writes => Done::Written(peer.send(GET)),
                }
            };
            let then = match deadline {
                DeadlineAfterTheEnd::OfTheConnect => next.await,
                DeadlineAfterTheEnd::Changed => with_step_deadline_ms(CHANGED_STEP_MS, next).await,
            };
            AfterTheEnd { end, then }
        })
    })
}

/// The bytes of `call` on the wire, as text.
fn on_the_wire(call: Call, version: Version, framing: Framing) -> Ended<String> {
    ended(|| String::from_utf8_lossy(&wire::request(&call, version, framing)).into_owned())
}

/// The bytes of `call` in HTTP/1.1, written with its host lines as given, as
/// text.
fn on_the_wire_with_host_lines_as_given(call: Call) -> Ended<String> {
    ended(|| {
        String::from_utf8_lossy(&wire::request_with_host_lines_as_given(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .into_owned()
    })
}

fn get_on(path: &str) -> Call {
    Call::get(path).header("host", "example.test")
}

/// The responses that a peer in memory reads for `calls`, sent in one
/// write, from an application that answers `/text` with a body of a length,
/// `/streamed` with a streamed body and `/silent` never, after `setup`, in a
/// run with a step deadline of [`RUN_STEP_MS`], with a step deadline of
/// `step_ms` for the reads of the responses.
fn served(calls: Vec<Call>, step_ms: u64, setup: Setup) -> Ended<Vec<Seen>> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            setup.perform();
            let mut peer = MemoryPeer::serve(
                App::new()
                    .route(
                        "/text",
                        ntex::web::route().to(async || HttpResponse::Ok().body("hello")),
                    )
                    .route(
                        "/streamed",
                        ntex::web::get().to(async || {
                            HttpResponse::Ok().streaming(futures::stream::iter([
                                Ok::<_, std::convert::Infallible>(Bytes::from_static(b"hel")),
                                Ok(Bytes::from_static(b"lo")),
                            ]))
                        }),
                    )
                    .route(
                        "/silent",
                        ntex::web::get().to(async || {
                            futures::future::pending::<()>().await;
                            HttpResponse::Ok().build()
                        }),
                    ),
            )
            .await;
            let request: Vec<u8> = calls
                .iter()
                .flat_map(|call| wire::request(call, Version::Http11, Framing::ContentLength))
                .collect();
            peer.send(&request);
            with_step_deadline_ms(step_ms, async {
                let mut seen_responses = Vec::new();
                for call in &calls {
                    let framed = peer.response(call).await;
                    seen_responses.push(Seen {
                        status: framed.head.status,
                        headers: lines_of(
                            framed
                                .head
                                .headers
                                .into_iter()
                                .filter(|(name, _)| name != "date")
                                .collect(),
                        ),
                        body: match framed.body {
                            Body::Forbidden => None,
                            Body::Complete(bytes) => Some(String::from_utf8(bytes).unwrap()),
                        },
                    });
                }
                seen_responses
            })
            .await
        })
    })
}

/// What a peer in memory finds with `written_while_settling` after it sent
/// one call: the status line of the bytes written, and the status of the
/// response that the peer reads afterwards.
#[derive(Debug, PartialEq)]
struct SettledWrite {
    status_line: Option<String>,
    read_after: Option<u16>,
}

/// What `written_while_settling` of a peer in memory finds after it sent
/// `call` to an application that answers `/text` with a body of a length and
/// `/silent` never; the response is read afterwards only when bytes were
/// written.
fn settled_write(call: Call) -> Ended<SettledWrite> {
    ended(|| {
        run(move || async move {
            let mut peer = MemoryPeer::serve(
                App::new()
                    .route(
                        "/text",
                        ntex::web::get().to(async || HttpResponse::Ok().body("hello")),
                    )
                    .route(
                        "/silent",
                        ntex::web::get().to(async || {
                            futures::future::pending::<()>().await;
                            HttpResponse::Ok().build()
                        }),
                    ),
            )
            .await;
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ));
            let written = peer.written_while_settling().await;
            if written.is_empty() {
                return SettledWrite {
                    status_line: None,
                    read_after: None,
                };
            }
            let status_line = String::from_utf8_lossy(&written)
                .lines()
                .next()
                .map(str::to_owned);
            SettledWrite {
                status_line,
                read_after: Some(peer.response(&call).await.head.status),
            }
        })
    })
}

/// The body of the answer to `GET /%61` that a peer of `MemoryPeer::connector`
/// with `shared` reads from an application that answers with the path of
/// the request.
fn path_served_with(shared: SharedCfg) -> Ended<String> {
    ended(|| {
        run(move || async move {
            let connect = MemoryPeer::connector(
                shared,
                App::new().default_service(ntex::web::to(async |request: HttpRequest| {
                    HttpResponse::Ok().body(request.path().to_owned())
                })),
            );
            let mut peer = connect();
            let call = get_on("/%61");
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ));
            match peer.response(&call).await.body {
                Body::Complete(bytes) => String::from_utf8(bytes).unwrap(),
                Body::Forbidden => panic!("a GET response with status 200 has a body"),
            }
        })
    })
}

/// The host of its app that a handler of a server of `wire::server` reads,
/// and the address that the server listens on.
#[derive(Debug)]
struct AppHost {
    read: String,
    listened_on: String,
}

/// The [`AppHost`] of a server of `wire::server` whose app answers with the
/// host of its app, read by a [`TcpPeer`].
fn the_host_of_the_app_of_a_server() -> Ended<AppHost> {
    ended(|| {
        run(|| async {
            let server = wire::server(async |_: &()| {
                App::new().default_service(ntex::web::to(async |request: HttpRequest| {
                    HttpResponse::Ok().body(request.app_config().host().to_owned())
                }))
            });
            let call = get_on("/");
            let mut peer = TcpPeer::connect(server.addr());
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ))
            .expect("the server takes the request");
            let read = match peer.response(&call).body {
                Body::Complete(bytes) => String::from_utf8(bytes).unwrap(),
                Body::Forbidden => panic!("a GET response with status 200 has a body"),
            };
            AppHost {
                read,
                listened_on: server.addr().to_string(),
            }
        })
    })
}

/// The host that the app read is the address that its server listens on.
fn be_the_address_that_the_server_listens_on() -> impl Fn(&Ended<AppHost>) -> AssertionResult {
    |ended| match ended {
        Ended::Returned(host) if host.read == host.listened_on => Ok(()),
        other => Err(AssertionError::new(vec![format!(
            "expected the address that the server listens on, got {other:?}"
        )])),
    }
}

/// What a service in process received.
#[derive(Clone, Debug, Default, PartialEq)]
struct Delivered {
    method: String,
    target: String,
    /// The header lines whose names begin with `x-`, in order.
    headers: Vec<(String, Vec<u8>)>,
    chunks: Vec<Vec<u8>>,
}

/// What a service in process receives for `call`.
fn delivered(call: Call) -> Ended<Delivered> {
    ended(|| {
        run(move || async move {
            let received = Rc::new(RefCell::new(None));
            let record = Rc::clone(&received);
            let service = ntex::web::test::init_service(App::new().default_service(ntex::web::to(
                move |request: HttpRequest, mut payload: ntex::web::types::Payload| {
                    let record = Rc::clone(&record);
                    async move {
                        let mut chunks = Vec::new();
                        while let Some(chunk) = payload.recv().await {
                            chunks.push(chunk.unwrap().to_vec());
                        }
                        *record.borrow_mut() = Some(Delivered {
                            method: request.method().as_str().to_owned(),
                            target: request.uri().to_string(),
                            headers: request
                                .headers()
                                .iter()
                                .filter(|(name, _)| name.as_str().starts_with("x-"))
                                .map(|(name, value)| {
                                    (name.as_str().to_owned(), value.as_bytes().to_vec())
                                })
                                .collect(),
                            chunks,
                        });
                        HttpResponse::Ok().build()
                    }
                },
            )))
            .await;
            http::call(&service, call).await;
            received
                .borrow_mut()
                .take()
                .expect("the service received the call")
        })
    })
}

/// A snapshot of a response in process, as text.
#[derive(Debug, PartialEq)]
struct SnapshotInProcess {
    /// The status of the response.
    status: u16,
    /// Its header lines, each a name and its value.
    header_lines: Vec<(String, String)>,
    /// Its body.
    body: String,
}

/// The snapshot of a response in process whose header lines were added in
/// the order `x-b: 1`, `x-a: 2`, `x-a: 3`.
fn snapshot_in_process() -> SnapshotInProcess {
    run(|| async {
        let service =
            ntex::web::test::init_service(App::new().default_service(ntex::web::to(async || {
                HttpResponse::Created()
                    .header("x-b", "1")
                    .header("x-a", "2")
                    .header("x-a", "3")
                    .body("made")
            })))
            .await;
        let snapshot = http::call(&service, Call::post("/")).await;
        SnapshotInProcess {
            status: snapshot.head.status,
            header_lines: lines_of(snapshot.head.headers),
            body: String::from_utf8(snapshot.body).unwrap(),
        }
    })
}

/// What a service in process does with the body of a call before and after
/// it answers.
#[derive(Clone, Copy, Debug)]
enum Reader {
    /// It reads the body to its end, then answers.
    ToItsEnd,
    /// It answers without reading the body.
    Never,
    /// It takes three chunks, then answers.
    ThreeChunks,
    /// It answers at once, and the body of its response reads the body of
    /// the call to its end.
    InItsResponseBody,
    /// It answers at once and keeps the body of the call unread.
    KeepsIt,
}

/// A body of five chunks that the service took none of before it answered:
/// its five chunks and its end are six polls after the answer.
const TAKEN_ONLY_AFTER_THE_ANSWER: http::Taken = http::Taken {
    chunks: 0,
    end: false,
    after_the_answer: 6,
    kept: false,
};

/// A body of five chunks that the service took none of and still holds once
/// its response is read.
const KEPT_UNREAD: http::Taken = http::Taken {
    chunks: 0,
    end: false,
    after_the_answer: 0,
    kept: true,
};

/// What [`http::answered_to_a_body`] reports that a service of `reader` took
/// of a body of five chunks.
fn taken_by(reader: Reader) -> http::Taken {
    run(move || async move {
        let held = Rc::new(RefCell::new(None::<ntex::web::types::Payload>));
        let keeper = Rc::clone(&held);
        let service = ntex::web::test::init_service(App::new().default_service(ntex::web::to(
            move |mut payload: ntex::web::types::Payload| {
                let keeper = Rc::clone(&keeper);
                async move {
                    let mut left = match reader {
                        Reader::ToItsEnd => usize::MAX,
                        Reader::ThreeChunks => 3,
                        Reader::Never | Reader::InItsResponseBody | Reader::KeepsIt => 0,
                    };
                    while left > 0 && payload.recv().await.is_some() {
                        left -= 1;
                    }
                    match reader {
                        Reader::InItsResponseBody => HttpResponse::Ok().streaming(Box::pin(
                            futures::stream::once(async move {
                                while payload.recv().await.is_some() {}
                                Ok::<_, std::io::Error>(Bytes::new())
                            }),
                        )),
                        Reader::KeepsIt => {
                            *keeper.borrow_mut() = Some(payload);
                            HttpResponse::Ok().build()
                        }
                        Reader::ToItsEnd | Reader::Never | Reader::ThreeChunks => {
                            HttpResponse::Ok().build()
                        }
                    }
                }
            },
        )))
        .await;
        let request = TestRequest::default()
            .method(ntex::http::Method::POST)
            .to_request();
        let taken = http::answered_to_a_body(&service, request, 5).await.1;
        drop(held);
        taken
    })
}

/// Where a reason phrase is read: from a peer that answers with the bytes,
/// or from a `400` response of a service in process, with its own reason
/// phrase or without one.
#[derive(Clone, Copy, Debug)]
enum ReasonSource {
    Peer(&'static [u8]),
    InProcess(Option<&'static str>),
}

/// The reason phrase of the head that the stand reads from `source`.
fn the_reason_phrase(source: ReasonSource) -> String {
    match source {
        ReasonSource::Peer(answer) => {
            let (address, _hold) = scripted(Script::Answers(answer));
            let mut peer = TcpPeer::connect(address);
            let call = get_on("/");
            peer.send(&wire::request(
                &call,
                Version::Http11,
                Framing::ContentLength,
            ))
            .expect("the peer takes the request");
            peer.finish_writing();
            peer.response(&call).head.reason
        }
        ReasonSource::InProcess(reason) => run(move || async move {
            let service = ntex::web::test::init_service(App::new().default_service(ntex::web::to(
                move || async move {
                    let mut response = HttpResponse::BadRequest();
                    if let Some(reason) = reason {
                        response.reason(reason);
                    }
                    response.build()
                },
            )))
            .await;
            http::call(&service, Call::get("/")).await.head.reason
        }),
    }
}

/// A named assertion of `support::http` with its expected values.
#[derive(Clone, Copy, Debug)]
enum Assertion {
    Status(u16),
    Header(&'static str, Option<&'static str>),
    HeaderLines(&'static str, &'static [&'static str]),
    HeaderMembers(&'static str, &'static [&'static str]),
    FieldNames(&'static str, &'static [&'static str]),
    Body(&'static str),
    Contains(&'static str),
    Omits(&'static str),
}

/// Header lines in order: a name and the bytes of its value.
type Lines = &'static [(&'static str, &'static [u8])];

/// A header map with `lines`, appended in order.
fn map_of(lines: Lines) -> ntex::http::HeaderMap {
    let mut map = ntex::http::HeaderMap::new();
    for &(name, value) in lines {
        map.append(
            ntex::http::header::HeaderName::from_static(name),
            ntex::http::header::HeaderValue::from_bytes(value).unwrap(),
        );
    }
    map
}

/// The head of a response with the status 200 and `lines`.
fn head_of(lines: Lines) -> Head {
    Head {
        status: 200,
        reason: "OK".to_owned(),
        headers: lines
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.to_vec()))
            .collect(),
    }
}

/// `texts` as owned strings.
fn owned(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}

/// The verdict of `assertion` over a response with the status 200, the
/// header lines `vary: accept`, `vary: accept-encoding, origin`,
/// `x-one: 1`, `cache-control: no-cache="a, b", private`, `x-empty` without
/// a value and `x-list: a,, b`, and the body `hello world`.
fn verdict(assertion: Assertion) -> Result<(), Vec<String>> {
    let snapshot = Snapshot {
        head: Head {
            status: 200,
            reason: "OK".to_owned(),
            headers: vec![
                ("vary".to_owned(), b"accept".to_vec()),
                ("vary".to_owned(), b"accept-encoding, origin".to_vec()),
                ("x-one".to_owned(), b"1".to_vec()),
                (
                    "cache-control".to_owned(),
                    b"no-cache=\"a, b\", private".to_vec(),
                ),
                ("x-empty".to_owned(), Vec::new()),
                ("x-list".to_owned(), b"a,, b".to_vec()),
            ],
        },
        body: b"hello world".to_vec(),
    };
    match assertion {
        Assertion::Status(expected) => http::have_status(expected)(&snapshot),
        Assertion::Header(name, expected) => http::have_header(name, expected)(&snapshot),
        Assertion::HeaderLines(name, expected) => {
            http::have_header_lines(name, expected)(&snapshot)
        }
        Assertion::HeaderMembers(name, expected) => {
            http::have_header_members(name, expected)(&snapshot)
        }
        Assertion::FieldNames(name, expected) => http::have_field_names(name, expected)(&snapshot),
        Assertion::Body(expected) => http::have_body(expected)(&snapshot),
        Assertion::Contains(expected) => http::contain(expected)(&snapshot),
        Assertion::Omits(unexpected) => http::omit(unexpected)(&snapshot),
    }
    .map_err(|error| error.message)
}

/// The error of the code `EPROTOTYPE` of the operating system.
#[cfg(unix)]
fn eprototype() -> std::io::Error {
    std::io::Error::from_raw_os_error(rustix::io::Errno::PROTOTYPE.raw_os_error())
}

/// What the setting of a timeout of a socket returns in
/// [`a_timeout_after`]: success, an error with the code `EINVAL` or
/// `ENOBUFS` of the operating system, or an error without such a code.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum Setting {
    Succeeds,
    FailsWithEinval,
    FailsWithEnobufs,
    FailsWithoutACode,
}

/// The timeout of an operation of a socket after `wire::timeout_after`
/// from a timeout of 30 s to `deadline`, with a setting that returns as
/// `setting` says, and the deadlines that the setting was called with.
#[cfg(unix)]
fn a_timeout_after(deadline: Duration, setting: Setting) -> Ended<(Duration, Vec<Duration>)> {
    ended(|| {
        let mut calls = Vec::new();
        let timeout = wire::timeout_after(Duration::from_secs(30), deadline, |deadline| {
            calls.push(deadline);
            let code =
                |errno: rustix::io::Errno| std::io::Error::from_raw_os_error(errno.raw_os_error());
            match setting {
                Setting::Succeeds => Ok(()),
                Setting::FailsWithEinval => Err(code(rustix::io::Errno::INVAL)),
                Setting::FailsWithEnobufs => Err(code(rustix::io::Errno::NOBUFS)),
                Setting::FailsWithoutACode => Err(std::io::Error::from(ErrorKind::InvalidInput)),
            }
        });
        (timeout, calls)
    })
}

#[cfg(unix)]
lets_expect! {
    expect(a_timeout_after(deadline, setting)) as the_timeout_of_an_operation_of_a_peer_on_tcp {
        let deadline = Duration::from_millis(25);
        let setting = Setting::Succeeds;
        to is_the_deadline_that_the_socket_took {
            equal(Ended::Returned((Duration::from_millis(25), vec![Duration::from_millis(25)])))
        }
        when the_deadline_is_the_timeout_already {
            let deadline = Duration::from_secs(30);
            to stays_without_a_setting {
                equal(Ended::Returned((Duration::from_secs(30), vec![])))
            }
        }
        when the_socket_refuses_the_deadline_with_einval {
            let setting = Setting::FailsWithEinval;
            to stays_as_it_was {
                equal(Ended::Returned((Duration::from_secs(30), vec![Duration::from_millis(25)])))
            }
        }
        when the_socket_refuses_the_deadline_with_enobufs {
            let setting = Setting::FailsWithEnobufs;
            to stays_as_it_was {
                equal(Ended::Returned((Duration::from_secs(30), vec![Duration::from_millis(25)])))
            }
        }
        when the_setting_fails_without_a_code_of_the_operating_system {
            let setting = Setting::FailsWithoutACode;
            to stays_as_it_was {
                equal(Ended::Returned((Duration::from_secs(30), vec![Duration::from_millis(25)])))
            }
        }
    }

    expect(wire::is_reset(&error)) as an_error_of_the_socket_of_a_peer {
        let error = std::io::Error::from(ErrorKind::ConnectionReset);
        to says_that_the_connection_was_reset { be_true }
        when it_is_an_aborted_connection {
            let error = std::io::Error::from(ErrorKind::ConnectionAborted);
            to says_that_the_connection_was_reset { be_true }
        }
        when its_code_is_eprototype {
            let error = eprototype();
            to says_that_the_connection_was_reset { be_true }
        }
        when it_is_a_broken_pipe {
            let error = std::io::Error::from(ErrorKind::BrokenPipe);
            to does_not_say_that_the_connection_was_reset { be_false }
        }
        when it_is_a_timeout {
            let error = std::io::Error::from(ErrorKind::TimedOut);
            to does_not_say_that_the_connection_was_reset { be_false }
        }
    }
}

lets_expect! {
    expect(carried(script, request)) as a_connection_read_to_its_end {
        let script = Script::Answers(b"HTTP/1.1 204 No Content\r\n\r\n");
        let request = GET;
        when a_peer_that_closes_in_order {
            to reports_its_head_and_eof {
                equal(Ended::Returned(Carried {
                    head: Some((204, vec![])),
                    after_head: String::new(),
                    status_lines: 1,
                    end: End::Eof,
                }))
            }
        }
        when a_head_response_followed_by_bytes {
            let script = Script::Answers(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nbody");
            let request = HEAD;
            to reports_them_after_the_head {
                equal(Ended::Returned(Carried {
                    head: Some((200, vec![("content-length".to_owned(), "4".to_owned())])),
                    after_head: "body".to_owned(),
                    status_lines: 1,
                    end: End::Eof,
                }))
            }
        }
        when a_second_status_line {
            let script = Script::Answers(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\nHTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n");
            to counts_it {
                equal(Ended::Returned(Carried {
                    head: Some((200, vec![("content-length".to_owned(), "0".to_owned())])),
                    after_head: "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n".to_owned(),
                    status_lines: 2,
                    end: End::Eof,
                }))
            }
            when it_follows_a_body_without_a_line_feed {
                let script = Script::Answers(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nbodyHTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n");
                to counts_it {
                    equal(Ended::Returned(Carried {
                        head: Some((200, vec![("content-length".to_owned(), "4".to_owned())])),
                        after_head: "bodyHTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n".to_owned(),
                        status_lines: 2,
                        end: End::Eof,
                    }))
                }
            }
        }
        when a_peer_that_closes_without_an_answer {
            let script = Script::Answers(b"");
            to reports_no_head_and_eof {
                equal(Ended::Returned(Carried {
                    head: None,
                    after_head: String::new(),
                    status_lines: 0,
                    end: End::Eof,
                }))
            }
        }
        when a_peer_that_resets {
            let script = Script::ReadsAndResets;
            to reports_reset {
                equal(Ended::Returned(Carried {
                    head: None,
                    after_head: String::new(),
                    status_lines: 0,
                    end: End::Reset,
                }))
            }
        }
        when a_peer_whose_bytes_end_inside_a_response_head {
            let script = Script::Answers(b"HTTP/1.1 200 OK\r\ncontent-");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads connections whose bytes are empty or begin with a response head that httparse reads; revisit it for bytes that end inside a response head: \"HTTP/1.1 200 OK\\r\\ncontent-\"".to_owned()))
            }
        }
        when a_peer_whose_bytes_do_not_begin_with_a_response_head {
            let script = Script::Answers(b"hello\r\n");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads connections whose bytes are empty or begin with a response head that httparse reads; revisit it for bytes that do not begin with a response head (invalid HTTP version): \"hello\\r\\n\"".to_owned()))
            }
        }
    }

    expect(written(script)) as a_large_request_written_to_a_peer {
        let script = Script::Answers(b"HTTP/1.1 204 No Content\r\n\r\n");
        to is_taken_whole { equal(Written::All) }
        when a_peer_that_stops_reading {
            let script = Script::StopsReading;
            to reports_where_the_write_stopped { equal(Written::StoppedBeforeTheEnd) }
        }
    }

    expect(responses(Script::Answers(answer), &calls)) as a_response_read_from_a_peer {
        let calls = vec![Call::get("/")];
        let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";
        to returns_its_head_and_its_body_up_to_its_length {
            equal(Ended::Returned(vec![Seen {
                status: 200,
                headers: vec![("content-length".to_owned(), "5".to_owned())],
                body: Some("hello".to_owned()),
            }]))
        }
        when a_chunked_response {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n";
            to returns_its_complete_body {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("transfer-encoding".to_owned(), "chunked".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
            when it_has_trailer_fields {
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\nx-trailer: 1\r\n\r\n";
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for trailer fields: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\n5\\r\\nhello\\r\\n0\\r\\nx-trailer: 1\\r\\n\\r\\n\"".to_owned()))
                }
            }
            when a_chunk_size_is_not_hexadecimal {
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nzz\r\nhello\r\n0\r\n\r\n";
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for an invalid chunk size: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\nzz\\r\\nhello\\r\\n0\\r\\n\\r\\n\"".to_owned()))
                }
            }
            when a_chunk_size_exceeds_the_address_space {
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nffffffffffffffff\r\nhello\r\n0\r\n\r\n";
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a chunk this large: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\nffffffffffffffff\\r\\nhello\\r\\n0\\r\\n\\r\\n\"".to_owned()))
                }
            }
            when a_chunk_is_longer_than_its_size {
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhello\r\n0\r\n\r\n";
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a chunk longer than its size: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\n3\\r\\nhello\\r\\n0\\r\\n\\r\\n\"".to_owned()))
                }
            }
        }
        when the_request_is_head {
            let calls = vec![Call::head("/")];
            to reads_nothing_past_the_head {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: None,
                }]))
            }
            when a_second_response_follows_on_the_connection {
                let calls = vec![Call::head("/"), Call::get("/")];
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nnext";
                to reads_the_second_response_whole {
                    equal(Ended::Returned(vec![
                        Seen {
                            status: 200,
                            headers: vec![("content-length".to_owned(), "5".to_owned())],
                            body: None,
                        },
                        Seen {
                            status: 200,
                            headers: vec![("content-length".to_owned(), "4".to_owned())],
                            body: Some("next".to_owned()),
                        },
                    ]))
                }
            }
            when the_bytes_of_a_body_follow_the_head {
                let calls = vec![Call::head("/"), Call::get("/")];
                let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhelloHTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\nnext";
                to refuses_the_second_response {
                    equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for bytes that are not a response head (invalid HTTP version): \"helloHTTP/1.1 200 OK\\r\\ncontent-length: 4\\r\\n\\r\\nnext\"".to_owned()))
                }
            }
        }
        when the_method_is_head_in_another_case {
            let calls = vec![Call { method: "head", ..Call::get("/") }];
            to reads_the_body_up_to_its_length {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
            when it_is_capitalised {
                let calls = vec![Call { method: "Head", ..Call::get("/") }];
                to reads_the_body_up_to_its_length {
                    equal(Ended::Returned(vec![Seen {
                        status: 200,
                        headers: vec![("content-length".to_owned(), "5".to_owned())],
                        body: Some("hello".to_owned()),
                    }]))
                }
            }
        }
        when the_method_is_not_a_token {
            let calls = vec![Call { method: "G T", ..Call::get("/") }];
            to reads_the_body_up_to_its_length {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
        }
        when the_content_length_has_leading_zeros {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 05\r\n\r\nhello";
            to reads_the_body_up_to_its_length {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "05".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
        }
        when the_content_length_has_a_sign {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: +5\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a content-length that is not decimal digits within the range of usize: \"HTTP/1.1 200 OK\\r\\ncontent-length: +5\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_content_length_is_empty {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: \r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a content-length that is not decimal digits within the range of usize: \"HTTP/1.1 200 OK\\r\\ncontent-length: \\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_content_length_is_a_list {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5, 5\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a content-length that is not decimal digits within the range of usize: \"HTTP/1.1 200 OK\\r\\ncontent-length: 5, 5\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_content_length_exceeds_the_range_of_usize {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 99999999999999999999999\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a content-length that is not decimal digits within the range of usize: \"HTTP/1.1 200 OK\\r\\ncontent-length: 99999999999999999999999\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_status_is_no_content {
            let answer: &'static [u8] = b"HTTP/1.1 204 No Content\r\n\r\n";
            to reads_nothing_past_the_head {
                equal(Ended::Returned(vec![Seen { status: 204, headers: vec![], body: None }]))
            }
        }
        when the_status_is_not_modified {
            let answer: &'static [u8] = b"HTTP/1.1 304 Not Modified\r\ncontent-length: 5\r\n\r\n";
            to reads_nothing_past_the_head {
                equal(Ended::Returned(vec![Seen {
                    status: 304,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: None,
                }]))
            }
        }
        when the_status_is_informational {
            let answer: &'static [u8] = b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n";
            to reads_nothing_past_the_head {
                equal(Ended::Returned(vec![Seen {
                    status: 101,
                    headers: vec![("upgrade".to_owned(), "websocket".to_owned())],
                    body: None,
                }]))
            }
        }
        when the_end_of_the_connection_delimits_the_body {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for a body delimited by the end of the connection: \"HTTP/1.1 200 OK\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_transfer_coding_is_not_chunked {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: gzip\r\n\r\n";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for this combination of content-length and transfer-encoding: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: gzip\\r\\n\\r\\n\"".to_owned()))
            }
        }
        when the_connection_ends_before_the_response_is_complete {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhel";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the connection ended before the response was complete: \"HTTP/1.1 200 OK\\r\\ncontent-length: 10\\r\\n\\r\\nhel\"".to_owned()))
            }
        }
    }

    expect(the_first_chunk_of(answer)) as the_first_chunk_read_from_a_peer {
        let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n";
        to returns_its_data_and_leaves_the_response_to_the_next_read {
            equal(Ended::Returned((
                "hel".to_owned(),
                Carried {
                    head: Some((200, vec![("transfer-encoding".to_owned(), "chunked".to_owned())])),
                    after_head: "3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n".to_owned(),
                    status_lines: 1,
                    end: End::Eof,
                },
            )))
        }
        when the_connection_ends_inside_the_head {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-enc";
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the connection ended before the first chunk of the response was complete: \"HTTP/1.1 200 OK\\r\\ntransfer-enc\"".to_owned()))
            }
        }
        when the_connection_ends_inside_the_size_line_of_the_chunk {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3";
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the connection ended before the first chunk of the response was complete: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\n3\"".to_owned()))
            }
        }
        when the_connection_ends_inside_the_data_of_the_chunk {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhe";
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the connection ended before the first chunk of the response was complete: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\n3\\r\\nhe\"".to_owned()))
            }
        }
        when the_first_chunk_is_the_last_chunk {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n0\r\n\r\n";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads the first chunk of responses whose body chunked coding delimits; revisit it for a chunked body without a chunk of data: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: chunked\\r\\n\\r\\n0\\r\\n\\r\\n\"".to_owned()))
            }
        }
        when a_content_length_delimits_the_body {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads the first chunk of responses whose body chunked coding delimits; revisit it for a body that a content-length delimits: \"HTTP/1.1 200 OK\\r\\ncontent-length: 5\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_status_forbids_a_body {
            let answer: &'static [u8] = b"HTTP/1.1 204 No Content\r\n\r\n";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads the first chunk of responses whose body chunked coding delimits; revisit it for a response without a body: \"HTTP/1.1 204 No Content\\r\\n\\r\\n\"".to_owned()))
            }
        }
        when the_end_of_the_connection_delimits_the_body {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\n\r\nhello";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads the first chunk of responses whose body chunked coding delimits; revisit it for a body delimited by the end of the connection: \"HTTP/1.1 200 OK\\r\\n\\r\\nhello\"".to_owned()))
            }
        }
        when the_transfer_coding_is_not_chunked {
            let answer: &'static [u8] = b"HTTP/1.1 200 OK\r\ntransfer-encoding: gzip\r\n\r\n";
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand reads responses whose head httparse reads and whose body the request or the status forbids, one content-length delimits or chunked coding without trailer fields delimits; revisit it for this combination of content-length and transfer-encoding: \"HTTP/1.1 200 OK\\r\\ntransfer-encoding: gzip\\r\\n\\r\\n\"".to_owned()))
            }
        }
    }

    expect(the_response_of_a_silent_peer(setup)) as a_response_from_a_peer_that_never_answers {
        let setup = Setup::Prompt;
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the response: no progress within 25ms".to_owned()))
        }
        when the_setup_of_the_run_outlasts_twice_the_step_deadline {
            let setup = Setup::Slow;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the response: no progress within 25ms".to_owned()))
            }
        }
    }

    expect(wire::delimiter(&head_with(status, lines), method)) as the_delimiter_of_the_body_of_a_response {
        let status = 200;
        let method = "GET";
        let lines: &[(&str, &str)] = &[("content-length", "5")];

        to is_its_length { equal(Ok(wire::Delimiter::Length(5))) }
        when the_length_is_not_decimal_digits {
            let lines: &[(&str, &str)] = &[("content-length", "+5")];
            to is_outside_the_area {
                equal(Err("a content-length that is not decimal digits within the range of usize"))
            }
        }
        when the_body_is_chunked {
            let lines: &[(&str, &str)] = &[("transfer-encoding", "Chunked")];
            to is_its_chunks { equal(Ok(wire::Delimiter::Chunked)) }
            when the_head_has_a_length_too {
                let lines: &[(&str, &str)] = &[("transfer-encoding", "chunked"), ("content-length", "5")];
                to is_outside_the_area {
                    equal(Err("this combination of content-length and transfer-encoding"))
                }
            }
        }
        when the_head_has_neither_line {
            let lines: &[(&str, &str)] = &[];
            to is_the_end_of_the_connection { equal(Ok(wire::Delimiter::Close)) }
        }
        when the_method_is_head {
            let method = "HEAD";
            to is_forbidden_by_the_method { equal(Ok(wire::Delimiter::ForbiddenByTheMethod)) }
            when it_is_spelled_in_lower_case {
                let method = "head";
                to is_its_length { equal(Ok(wire::Delimiter::Length(5))) }
            }
            when the_status_forbids_a_body {
                let status = 304;
                to is_forbidden_by_the_status { equal(Ok(wire::Delimiter::ForbiddenByTheStatus)) }
            }
        }
        when the_status_is_informational {
            let status = 101;
            to is_forbidden_by_the_status { equal(Ok(wire::Delimiter::ForbiddenByTheStatus)) }
        }
        when the_status_is_204 {
            let status = 204;
            to is_forbidden_by_the_status { equal(Ok(wire::Delimiter::ForbiddenByTheStatus)) }
        }
        when the_status_is_304 {
            let status = 304;
            to is_forbidden_by_the_status { equal(Ok(wire::Delimiter::ForbiddenByTheStatus)) }
        }
    }

    expect(the_write_to_a_peer_that_never_reads()) as a_write_to_a_peer_that_never_reads {
        to fails_with_the_name_of_the_step_at_the_step_deadline_of_the_write {
            equal(Ended::Failed("the write to the peer: no progress within 25ms".to_owned()))
        }
    }

    expect(after_the_end(script, writing, then, deadline)) as a_peer_on_tcp_after_the_end_of_its_connection {
        let script = Script::Answers(b"HTTP/1.1 204 No Content\r\n\r\n");
        let writing = Writing::Finished;
        let then = Then::ReadsAgain;
        let deadline = DeadlineAfterTheEnd::OfTheConnect;
        to reads_eof_again {
            equal(Ended::Returned(AfterTheEnd { end: End::Eof, then: Done::Read(End::Eof) }))
        }
        when it_writes {
            let then = Then::Writes;
            to has_no_byte_taken {
                equal(Ended::Returned(AfterTheEnd { end: End::Eof, then: Done::Written(Err(0)) }))
            }
        }
        when the_peer_reset_the_connection {
            let script = Script::ReadsAndResets;
            to reads_eof_after_the_reset {
                equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Read(End::Eof) }))
            }
            when it_writes {
                let then = Then::Writes;
                to has_no_byte_taken {
                    equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Written(Err(0)) }))
                }
            }
            when it_had_not_finished_writing {
                let script = Script::StopsReading;
                let writing = Writing::Open;
                to reads_eof_after_the_reset {
                    equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Read(End::Eof) }))
                }
                when it_writes {
                    let then = Then::Writes;
                    to has_no_byte_taken {
                        equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Written(Err(0)) }))
                    }
                }
            }
        }
        when the_step_deadline_changed_after_the_connect {
            let deadline = DeadlineAfterTheEnd::Changed;
            to reads_eof_again {
                equal(Ended::Returned(AfterTheEnd { end: End::Eof, then: Done::Read(End::Eof) }))
            }
            when it_writes {
                let then = Then::Writes;
                to has_no_byte_taken {
                    equal(Ended::Returned(AfterTheEnd { end: End::Eof, then: Done::Written(Err(0)) }))
                }
            }
            when the_peer_reset_the_connection {
                let script = Script::ReadsAndResets;
                to reads_eof_after_the_reset {
                    equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Read(End::Eof) }))
                }
                when it_writes {
                    let then = Then::Writes;
                    to has_no_byte_taken {
                        equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Written(Err(0)) }))
                    }
                }
                when it_had_not_finished_writing {
                    let script = Script::StopsReading;
                    let writing = Writing::Open;
                    to reads_eof_after_the_reset {
                        equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Read(End::Eof) }))
                    }
                    when it_writes {
                        let then = Then::Writes;
                        to has_no_byte_taken {
                            equal(Ended::Returned(AfterTheEnd { end: End::Reset, then: Done::Written(Err(0)) }))
                        }
                    }
                }
            }
        }
    }

    expect(on_the_wire(call, version, framing)) as the_bytes_of_a_request {
        let call = Call::get("/page?q=1").header("host", "example.test");
        let version = Version::Http11;
        let framing = Framing::ContentLength;
        to are_its_request_line_and_its_header_lines {
            equal(Ended::Returned("GET /page?q=1 HTTP/1.1\r\nhost: example.test\r\n\r\n".to_owned()))
        }
        when it_repeats_a_header_and_has_a_value_that_is_not_utf8 {
            let call = get_on("/").header("x-a", "1").header("x-a", [0xff]);
            to keep_each_line_and_its_bytes {
                equal(Ended::Returned("GET / HTTP/1.1\r\nhost: example.test\r\nx-a: 1\r\nx-a: \u{fffd}\r\n\r\n".to_owned()))
            }
        }
        when the_version_is_http_1_0 {
            let version = Version::Http10;
            to name_it_in_the_request_line {
                equal(Ended::Returned("GET /page?q=1 HTTP/1.0\r\nhost: example.test\r\n\r\n".to_owned()))
            }
        }
        when it_has_one_body_chunk {
            let call = Call::post("/").header("host", "example.test").body(["name=value"]);
            to carry_it_with_its_length {
                equal(Ended::Returned("POST / HTTP/1.1\r\nhost: example.test\r\ncontent-length: 10\r\n\r\nname=value".to_owned()))
            }
            when the_chunk_is_empty {
                let call = Call::post("/").header("host", "example.test").body([""]);
                to carry_a_length_of_zero {
                    equal(Ended::Returned("POST / HTTP/1.1\r\nhost: example.test\r\ncontent-length: 0\r\n\r\n".to_owned()))
                }
            }
        }
        when several_chunks_with_a_content_length {
            let call = Call::post("/").header("host", "example.test").body(["ab", "c"]);
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand delivers each chunk of a call by its framing; it cannot deliver several chunks with a content-length: their boundaries would not reach the server".to_owned()))
            }
        }
        when the_framing_is_chunked {
            let framing = Framing::Chunked;
            let call = Call::post("/").header("host", "example.test").body(["ab", "c"]);
            to carry_each_chunk_and_the_last_chunk {
                equal(Ended::Returned("POST / HTTP/1.1\r\nhost: example.test\r\ntransfer-encoding: chunked\r\n\r\n2\r\nab\r\n1\r\nc\r\n0\r\n\r\n".to_owned()))
            }
            when a_chunk_is_empty {
                let call = Call::post("/").header("host", "example.test").body(["ab", ""]);
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand delivers each chunk of a call by its framing; it cannot deliver an empty chunk, which would end the body".to_owned()))
                }
            }
            when the_version_is_http_1_0 {
                let version = Version::Http10;
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand delivers each chunk of a call by its framing; it cannot deliver a chunked body in HTTP/1.0".to_owned()))
                }
            }
        }
        when the_call_has_a_framing_header_line {
            let call = Call::post("/").header("host", "example.test").header("Content-Length", "3").body(["abc"]);
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand delivers each chunk of a call by its framing; it cannot deliver a framing header line of the call, which the framing writes".to_owned()))
            }
        }
        when it_has_no_host_line {
            let call = Call::get("/");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand writes one valid host line; the call has no host line, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
            }
            when the_version_is_http_1_0 {
                let version = Version::Http10;
                to are_its_request_line {
                    equal(Ended::Returned("GET / HTTP/1.0\r\n\r\n".to_owned()))
                }
            }
        }
        when it_has_two_host_lines {
            let call = get_on("/").header("Host", "example.test");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the wire stand writes one valid host line; the call has several host lines, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
            }
            when the_version_is_http_1_0 {
                let version = Version::Http10;
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has several host lines, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
            }
        }
        when its_host_line_has_a_port {
            let call = Call::get("/").header("Host", "example.test:8080");
            to carry_the_line_as_it_is {
                equal(Ended::Returned("GET / HTTP/1.1\r\nHost: example.test:8080\r\n\r\n".to_owned()))
            }
        }
        when its_host_line_is_not_valid {
            when it_holds_user_information {
                let call = Call::get("/").header("host", "user@example.test");
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
                when the_version_is_http_1_0 {
                    let version = Version::Http10;
                    to is_refused_by_the_stand {
                        equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                    }
                }
            }
            when it_is_empty {
                let call = Call::get("/").header("host", "");
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
            }
            when it_has_a_port_without_a_host {
                let call = Call::get("/").header("host", ":8080");
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
            }
            when it_holds_a_space {
                let call = Call::get("/").header("host", "example test");
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
            }
            when it_is_not_utf8 {
                let call = Call::get("/").header("host", [0xff]);
                to is_refused_by_the_stand {
                    equal(Ended::Failed("the wire stand writes one valid host line; the call has a host line whose value is not a host with an optional port, which only wire::request_with_host_lines_as_given writes, for a leaf about that line".to_owned()))
                }
            }
        }
    }

    expect(on_the_wire_with_host_lines_as_given(call)) as the_bytes_of_a_request_with_its_host_lines_as_given {
        when it_has_no_host_line {
            let call = Call::get("/");
            to have_none {
                equal(Ended::Returned("GET / HTTP/1.1\r\n\r\n".to_owned()))
            }
        }
        when it_has_two_host_lines {
            let call = get_on("/").header("host", "other.test");
            to keep_each_line {
                equal(Ended::Returned("GET / HTTP/1.1\r\nhost: example.test\r\nhost: other.test\r\n\r\n".to_owned()))
            }
        }
        when its_host_line_is_not_valid {
            let call = Call::get("/").header("host", "user@example.test");
            to keep_its_value {
                equal(Ended::Returned("GET / HTTP/1.1\r\nhost: user@example.test\r\n\r\n".to_owned()))
            }
        }
    }

    expect(served(calls, RUN_STEP_MS, Setup::Prompt)) as a_response_served_in_memory {
        let calls = vec![get_on("/text")];
        to has_its_head_and_its_body {
            equal(Ended::Returned(vec![Seen {
                status: 200,
                headers: vec![("content-length".to_owned(), "5".to_owned())],
                body: Some("hello".to_owned()),
            }]))
        }
        when its_body_is_streamed {
            let calls = vec![get_on("/streamed")];
            to has_its_complete_body {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("transfer-encoding".to_owned(), "chunked".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
        }
        when the_request_is_head {
            let calls = vec![Call::head("/text").header("host", "example.test")];
            to has_no_body {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: None,
                }]))
            }
            when a_request_follows_on_the_connection {
                let calls = vec![Call::head("/text").header("host", "example.test"), get_on("/text")];
                to is_followed_by_the_whole_second_response {
                    equal(Ended::Returned(vec![
                        Seen {
                            status: 200,
                            headers: vec![("content-length".to_owned(), "5".to_owned())],
                            body: None,
                        },
                        Seen {
                            status: 200,
                            headers: vec![("content-length".to_owned(), "5".to_owned())],
                            body: Some("hello".to_owned()),
                        },
                    ]))
                }
            }
        }
        when the_method_is_head_in_another_case {
            let calls = vec![Call { method: "head", ..get_on("/text") }];
            to has_its_body {
                equal(Ended::Returned(vec![Seen {
                    status: 200,
                    headers: vec![("content-length".to_owned(), "5".to_owned())],
                    body: Some("hello".to_owned()),
                }]))
            }
        }
    }

    expect(served(vec![get_on("/silent")], 25, setup)) as a_response_in_memory_that_never_comes {
        let setup = Setup::Prompt;
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the response: no progress within 25ms".to_owned()))
        }
        when the_setup_of_the_run_outlasts_twice_the_step_deadline {
            let setup = Setup::Slow;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the response: no progress within 25ms".to_owned()))
            }
        }
    }

    expect(settled_write(call)) as the_bytes_written_while_a_peer_in_memory_settles {
        let call = get_on("/text");
        to are_the_answer_and_stay_for_the_next_read {
            equal(Ended::Returned(SettledWrite {
                status_line: Some("HTTP/1.1 200 OK".to_owned()),
                read_after: Some(200),
            }))
        }
        when the_application_does_not_answer {
            let call = get_on("/silent");
            to are_none {
                equal(Ended::Returned(SettledWrite { status_line: None, read_after: None }))
            }
        }
    }

    expect(path_served_with(shared)) as the_path_of_a_request_served_in_memory {
        let shared = SharedCfg::default();
        to is_the_target_as_sent { equal(Ended::Returned("/%61".to_owned())) }
        when the_configuration_of_the_transport_normalizes_targets {
            let shared = SharedCfg::from(HttpServiceConfig::new().set_request_target_normalization(true));
            to is_the_normalized_target { equal(Ended::Returned("/a".to_owned())) }
        }
    }

    expect(the_host_of_the_app_of_a_server()) as the_host_of_the_app_behind_a_server_of_the_stand {
        to is_the_address_that_the_server_listens_on { be_the_address_that_the_server_listens_on() }
    }

    expect(delivered(call)) as a_call_in_process {
        let call = Call::get("/page?q=1");
        to delivers_its_method_and_its_target {
            equal(Ended::Returned(Delivered {
                method: "GET".to_owned(),
                target: "/page?q=1".to_owned(),
                ..Delivered::default()
            }))
        }
        when it_repeats_a_header_and_has_a_value_that_is_not_utf8 {
            let call = Call::get("/").header("x-a", "1").header("x-a", [0xff]);
            to delivers_each_line_and_its_bytes_in_order {
                equal(Ended::Returned(Delivered {
                    method: "GET".to_owned(),
                    target: "/".to_owned(),
                    headers: vec![("x-a".to_owned(), b"1".to_vec()), ("x-a".to_owned(), vec![0xff])],
                    ..Delivered::default()
                }))
            }
        }
        when it_has_a_body_of_several_chunks {
            let call = Call::post("/").body(["ab", "c"]);
            to delivers_each_chunk_as_a_chunk {
                equal(Ended::Returned(Delivered {
                    method: "POST".to_owned(),
                    target: "/".to_owned(),
                    chunks: vec![b"ab".to_vec(), b"c".to_vec()],
                    ..Delivered::default()
                }))
            }
        }
        when its_target_does_not_parse_as_a_request_target {
            let call = Call::get("");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the in-process stand delivers a method, a target that parses as a request target, valid header lines and body chunks; it cannot deliver the target \"\"".to_owned()))
            }
        }
        when its_method_is_not_a_token {
            let call = Call { method: "G T", ..Call::get("/") };
            to is_refused_by_the_stand {
                equal(Ended::Failed("the in-process stand delivers a method, a target that parses as a request target, valid header lines and body chunks; it cannot deliver the method \"G T\"".to_owned()))
            }
        }
        when a_header_line_has_a_line_break {
            let call = Call::get("/").header("x-a", "1\r\nx-b: 2");
            to is_refused_by_the_stand {
                equal(Ended::Failed("the in-process stand delivers a method, a target that parses as a request target, valid header lines and body chunks; it cannot deliver the header line \"x-a\": \"1\\r\\nx-b: 2\"".to_owned()))
            }
        }
    }

    expect(snapshot_in_process()) as the_snapshot_of_a_response_in_process {
        to has_its_status_its_header_lines_by_name_and_its_body {
            equal(SnapshotInProcess {
                status: 201,
                header_lines: vec![
                    ("x-a".to_owned(), "2".to_owned()),
                    ("x-a".to_owned(), "3".to_owned()),
                    ("x-b".to_owned(), "1".to_owned()),
                ],
                body: "made".to_owned(),
            })
        }
    }

    expect(taken_by(reader)) as the_body_of_a_call_answered_in_process {
        let reader = Reader::ToItsEnd;
        to is_taken_whole_with_its_end { equal(http::Taken::whole(5)) }
        when the_service_answers_without_reading_it {
            let reader = Reader::Never;
            to is_not_taken { equal(http::Taken::NOTHING) }
        }
        when the_service_takes_three_chunks_before_it_answers {
            let reader = Reader::ThreeChunks;
            to is_taken_up_to_its_third_chunk { equal(http::Taken::left_after(3)) }
        }
        when the_service_reads_it_in_the_body_of_its_response {
            let reader = Reader::InItsResponseBody;
            to is_taken_only_after_the_answer { equal(TAKEN_ONLY_AFTER_THE_ANSWER) }
        }
        when the_service_keeps_it_after_its_answer {
            let reader = Reader::KeepsIt;
            to is_kept_unread { equal(KEPT_UNREAD) }
        }
    }

    expect(the_reason_phrase(source)) as the_reason_phrase_of_a_response {
        when read_from_a_peer {
            let source = ReasonSource::Peer(b"HTTP/1.1 400 No CONNECTION upgrade\r\ncontent-length: 0\r\n\r\n");
            to is_the_text_after_the_status_code { equal("No CONNECTION upgrade".to_owned()) }
            when the_status_line_has_an_empty_reason {
                let source = ReasonSource::Peer(b"HTTP/1.1 400 \r\ncontent-length: 0\r\n\r\n");
                to is_empty { equal(String::new()) }
            }
        }
        when read_in_process {
            let source = ReasonSource::InProcess(Some("No CONNECTION upgrade"));
            to is_the_reason_of_the_response { equal("No CONNECTION upgrade".to_owned()) }
            when the_response_has_no_reason_of_its_own {
                let source = ReasonSource::InProcess(None);
                to is_the_canonical_reason_of_its_status { equal("Bad Request".to_owned()) }
            }
        }
    }

    // The readers of a header field give a leaf the lines of the field it
    // observes: the bytes of each line, read as text, and their number and
    // order. A header value holds no byte below 32 but the tab, and no 127.
    expect(http::field(&map_of(lines), "x-a")) as the_field_read_from_a_header_map {
        let lines: Lines = &[("x-b", b"z"), ("x-a", b"a")];
        to is_the_value_of_its_one_line { equal(Some("a".to_owned())) }
        when the_field_has_no_line {
            let lines: Lines = &[("x-b", b"z")];
            to is_none { equal(None) }
        }
        when the_field_has_two_lines {
            let lines: Lines = &[("x-a", b"a"), ("x-b", b"z"), ("x-a", b"b")];
            to joins_their_values_by_a_line_feed_in_their_order { equal(Some("a\nb".to_owned())) }
            when they_come_in_the_other_order {
                let lines: Lines = &[("x-a", b"b"), ("x-a", b"a")];
                to joins_them_in_that_order { equal(Some("b\na".to_owned())) }
            }
            when the_second_has_a_byte_outside_ascii {
                let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
                to joins_it_as_a_replacement_character { equal(Some("a\n\u{fffd}".to_owned())) }
            }
        }
        when its_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to is_the_empty_value { equal(Some(String::new())) }
        }
        when its_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a\x80")];
            to reads_it_as_a_replacement_character { equal(Some("a\u{fffd}".to_owned())) }
        }
        when its_line_has_a_tab {
            let lines: Lines = &[("x-a", b"a\tb")];
            to keeps_the_tab { equal(Some("a\tb".to_owned())) }
        }
    }

    expect(http::field_lines(&map_of(lines), "x-a")) as the_lines_of_a_field_read_from_a_header_map {
        let lines: Lines = &[("x-b", b"z"), ("x-a", b"a")];
        to are_its_one_line { equal(owned(&["a"])) }
        when the_field_has_no_line {
            let lines: Lines = &[("x-b", b"z")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_field_has_two_lines {
            let lines: Lines = &[("x-a", b"a"), ("x-b", b"z"), ("x-a", b"b")];
            to are_both_in_their_order { equal(owned(&["a", "b"])) }
            when they_come_in_the_other_order {
                let lines: Lines = &[("x-a", b"b"), ("x-a", b"a")];
                to are_both_in_that_order { equal(owned(&["b", "a"])) }
            }
            when the_second_has_a_byte_outside_ascii {
                let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
                to keep_it_as_a_replacement_character { equal(owned(&["a", "\u{fffd}"])) }
            }
        }
        when its_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to are_the_empty_line { equal(owned(&[""])) }
        }
        when its_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a\x80")];
            to read_it_as_a_replacement_character { equal(owned(&["a\u{fffd}"])) }
        }
        when its_line_has_a_tab {
            let lines: Lines = &[("x-a", b"a\tb")];
            to keep_the_tab { equal(owned(&["a\tb"])) }
        }
    }

    expect(http::field_members(&map_of(lines), "x-a")) as the_members_of_a_list_field_read_from_a_header_map {
        let lines: Lines = &[("x-b", b"z"), ("x-a", b"a, b")];
        to are_the_elements_of_its_line { equal(owned(&["a", "b"])) }
        when the_field_has_no_line {
            let lines: Lines = &[("x-b", b"z")];
            to are_none { equal(Vec::<String>::new()) }
        }
        when the_field_has_two_lines {
            let lines: Lines = &[("x-a", b"a, b"), ("x-b", b"z"), ("x-a", b"c")];
            to are_the_elements_of_both_in_their_order { equal(owned(&["a", "b", "c"])) }
            when they_come_in_the_other_order {
                let lines: Lines = &[("x-a", b"c"), ("x-a", b"a, b")];
                to are_the_elements_of_both_in_that_order { equal(owned(&["c", "a", "b"])) }
            }
            when the_second_has_a_byte_outside_ascii {
                let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
                to keep_it_as_a_replacement_character { equal(owned(&["a", "\u{fffd}"])) }
            }
        }
        when its_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to are_the_empty_member { equal(owned(&[""])) }
        }
        when its_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a\x80")];
            to read_it_as_a_replacement_character { equal(owned(&["a\u{fffd}"])) }
        }
        when its_line_has_tabs {
            let lines: Lines = &[("x-a", b"a\tb,\tc\t")];
            to keep_a_tab_inside_a_member_and_remove_those_around_it { equal(owned(&["a\tb", "c"])) }
        }
    }

    expect(http::fields(&map_of(lines))) as the_lines_of_a_header_map {
        let lines: Lines = &[("x-b", b"1"), ("x-a", b"2"), ("x-a", b"1")];
        to are_by_name_and_in_their_order_within_a_name {
            equal(vec![
                ("x-a".to_owned(), "2".to_owned()),
                ("x-a".to_owned(), "1".to_owned()),
                ("x-b".to_owned(), "1".to_owned()),
            ])
        }
        when the_map_has_no_line {
            let lines: Lines = &[];
            to are_none { equal(Vec::<(String, String)>::new()) }
        }
        when a_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to have_the_empty_value { equal(vec![("x-a".to_owned(), String::new())]) }
        }
        when a_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
            to read_it_as_a_replacement_character {
                equal(vec![("x-a".to_owned(), "a".to_owned()), ("x-a".to_owned(), "\u{fffd}".to_owned())])
            }
        }
        when a_line_has_a_tab {
            let lines: Lines = &[("x-a", b"a\tb")];
            to keep_the_tab { equal(vec![("x-a".to_owned(), "a\tb".to_owned())]) }
        }
    }

    expect(head_of(lines).fields()) as the_lines_of_a_head {
        let lines: Lines = &[("x-b", b"1"), ("x-a", b"2"), ("x-a", b"1")];
        to are_by_name_and_in_their_order_within_a_name {
            equal(vec![
                ("x-a".to_owned(), "2".to_owned()),
                ("x-a".to_owned(), "1".to_owned()),
                ("x-b".to_owned(), "1".to_owned()),
            ])
        }
        when the_head_has_no_line {
            let lines: Lines = &[];
            to are_none { equal(Vec::<(String, String)>::new()) }
        }
        when a_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to have_the_empty_value { equal(vec![("x-a".to_owned(), String::new())]) }
        }
        when a_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
            to read_it_as_a_replacement_character {
                equal(vec![("x-a".to_owned(), "a".to_owned()), ("x-a".to_owned(), "\u{fffd}".to_owned())])
            }
        }
        when a_line_has_a_tab {
            let lines: Lines = &[("x-a", b"a\tb")];
            to keep_the_tab { equal(vec![("x-a".to_owned(), "a\tb".to_owned())]) }
        }
    }

    expect(head_of(lines).field("x-a")) as the_field_read_from_a_head {
        let lines: Lines = &[("x-b", b"z"), ("x-a", b"a")];
        to is_the_value_of_its_one_line { equal(Some("a".to_owned())) }
        when the_field_has_no_line {
            let lines: Lines = &[("x-b", b"z")];
            to is_none { equal(None) }
        }
        when the_field_has_two_lines {
            let lines: Lines = &[("x-a", b"a"), ("x-b", b"z"), ("x-a", b"b")];
            to joins_their_values_by_a_line_feed_in_their_order { equal(Some("a\nb".to_owned())) }
            when they_come_in_the_other_order {
                let lines: Lines = &[("x-a", b"b"), ("x-a", b"a")];
                to joins_them_in_that_order { equal(Some("b\na".to_owned())) }
            }
            when the_second_has_a_byte_outside_ascii {
                let lines: Lines = &[("x-a", b"a"), ("x-a", b"\x80")];
                to joins_it_as_a_replacement_character { equal(Some("a\n\u{fffd}".to_owned())) }
            }
        }
        when its_line_is_empty {
            let lines: Lines = &[("x-a", b"")];
            to is_the_empty_value { equal(Some(String::new())) }
        }
        when its_line_has_a_byte_outside_ascii {
            let lines: Lines = &[("x-a", b"a\x80")];
            to reads_it_as_a_replacement_character { equal(Some("a\u{fffd}".to_owned())) }
        }
        when its_line_has_a_tab {
            let lines: Lines = &[("x-a", b"a\tb")];
            to keeps_the_tab { equal(Some("a\tb".to_owned())) }
        }
    }

    expect(ended(|| verdict(assertion))) as an_assertion_over_a_response {
        let assertion = Assertion::Status(200);
        to holds_for_the_status { equal(Ended::Returned(Ok(()))) }
        when the_status_differs {
            let assertion = Assertion::Status(404);
            to fails_with_both_statuses {
                equal(Ended::Returned(Err(vec!["expected the status 404, got 200".to_owned()])))
            }
        }
        when it_expects_one_line_of_a_header {
            let assertion = Assertion::Header("x-one", Some("1"));
            to holds_for_that_line { equal(Ended::Returned(Ok(()))) }
            when the_header_has_two_lines {
                let assertion = Assertion::Header("vary", Some("accept"));
                to fails_with_the_lines {
                    equal(Ended::Returned(Err(vec!["expected vary: Some(\"accept\"), got the lines [\"accept\", \"accept-encoding, origin\"]".to_owned()])))
                }
            }
        }
        when it_expects_no_line_of_a_header {
            let assertion = Assertion::Header("x-two", None);
            to holds_without_that_header { equal(Ended::Returned(Ok(()))) }
            when the_header_is_there {
                let assertion = Assertion::Header("x-one", None);
                to fails_with_the_lines {
                    equal(Ended::Returned(Err(vec!["expected x-one: None, got the lines [\"1\"]".to_owned()])))
                }
            }
        }
        when it_expects_the_lines_of_a_header_in_order {
            let assertion = Assertion::HeaderLines("vary", &["accept", "accept-encoding, origin"]);
            to holds_for_them { equal(Ended::Returned(Ok(()))) }
            when they_are_in_another_order {
                let assertion = Assertion::HeaderLines("vary", &["accept-encoding, origin", "accept"]);
                to fails_with_the_lines {
                    equal(Ended::Returned(Err(vec!["expected the lines of vary [\"accept-encoding, origin\", \"accept\"], got [\"accept\", \"accept-encoding, origin\"]".to_owned()])))
                }
            }
        }
        when it_expects_the_members_of_a_list_field {
            let assertion = Assertion::HeaderMembers("vary", &["origin", "accept", "accept-encoding"]);
            to holds_in_any_order { equal(Ended::Returned(Ok(()))) }
            when a_member_is_missing {
                let assertion = Assertion::HeaderMembers("vary", &["origin", "accept"]);
                to fails_with_the_members {
                    equal(Ended::Returned(Err(vec!["expected the members of vary [\"origin\", \"accept\"] in any order, got [\"accept\", \"accept-encoding\", \"origin\"]".to_owned()])))
                }
            }
            when a_member_is_not_a_token {
                let assertion = Assertion::HeaderMembers("cache-control", &["no-cache=\"a, b\"", "private"]);
                to is_refused_by_the_assertion {
                    equal(Ended::Failed("the assertion of the members of a list field reads lists whose members are tokens; revisit it for the lines of cache-control [\"no-cache=\\\"a, b\\\", private\"]".to_owned()))
                }
            }
            when no_member_is_expected {
                let assertion = Assertion::HeaderMembers("x-two", &[]);
                to holds_for_a_field_without_lines { equal(Ended::Returned(Ok(()))) }
                when the_field_has_a_line_without_a_value {
                    let assertion = Assertion::HeaderMembers("x-empty", &[]);
                    to fails_with_an_empty_member {
                        equal(Ended::Returned(Err(vec!["expected the members of x-empty [] in any order, got [\"\"]".to_owned()])))
                    }
                }
            }
            when a_line_has_an_empty_element_among_its_members {
                let assertion = Assertion::HeaderMembers("x-list", &["a", "b"]);
                to fails_with_the_empty_member {
                    equal(Ended::Returned(Err(vec!["expected the members of x-list [\"a\", \"b\"] in any order, got [\"\", \"a\", \"b\"]".to_owned()])))
                }
            }
        }
        when it_expects_the_field_names_of_a_list_field {
            let assertion = Assertion::FieldNames("vary", &["accept", "accept-encoding", "origin"]);
            to holds_in_this_order { equal(Ended::Returned(Ok(()))) }
            when they_are_written_in_another_case {
                let assertion = Assertion::FieldNames("vary", &["Accept", "Accept-Encoding", "Origin"]);
                to holds_in_any_case { equal(Ended::Returned(Ok(()))) }
            }
            when they_are_in_another_order {
                let assertion = Assertion::FieldNames("vary", &["origin", "accept", "accept-encoding"]);
                to fails_with_the_members {
                    equal(Ended::Returned(Err(vec!["expected the field names of vary [\"origin\", \"accept\", \"accept-encoding\"] in this order, got [\"accept\", \"accept-encoding\", \"origin\"]".to_owned()])))
                }
            }
            when a_name_is_missing {
                let assertion = Assertion::FieldNames("vary", &["accept", "accept-encoding"]);
                to fails_with_the_members {
                    equal(Ended::Returned(Err(vec!["expected the field names of vary [\"accept\", \"accept-encoding\"] in this order, got [\"accept\", \"accept-encoding\", \"origin\"]".to_owned()])))
                }
            }
            when a_name_is_not_there {
                let assertion = Assertion::FieldNames("vary", &["accept", "accept-encoding", "origin", "cookie"]);
                to fails_with_the_members {
                    equal(Ended::Returned(Err(vec!["expected the field names of vary [\"accept\", \"accept-encoding\", \"origin\", \"cookie\"] in this order, got [\"accept\", \"accept-encoding\", \"origin\"]".to_owned()])))
                }
            }
            when a_member_is_not_a_token {
                let assertion = Assertion::FieldNames("cache-control", &["no-cache", "private"]);
                to is_refused_by_the_assertion {
                    equal(Ended::Failed("the assertion of the members of a list field reads lists whose members are tokens; revisit it for the lines of cache-control [\"no-cache=\\\"a, b\\\", private\"]".to_owned()))
                }
            }
        }
        when it_expects_the_body {
            let assertion = Assertion::Body("hello world");
            to holds_for_it { equal(Ended::Returned(Ok(()))) }
            when the_body_differs {
                let assertion = Assertion::Body("hello");
                to fails_with_both_bodies {
                    equal(Ended::Returned(Err(vec!["expected the body \"hello\", got \"hello world\"".to_owned()])))
                }
            }
        }
        when it_expects_a_part_of_the_body {
            let assertion = Assertion::Contains("world");
            to holds_for_it { equal(Ended::Returned(Ok(()))) }
            when the_body_lacks_it {
                let assertion = Assertion::Contains("moon");
                to fails_with_the_body {
                    equal(Ended::Returned(Err(vec!["expected the body to contain \"moon\", got \"hello world\"".to_owned()])))
                }
            }
        }
        when it_expects_the_body_to_omit_a_part {
            let assertion = Assertion::Omits("moon");
            to holds_without_it { equal(Ended::Returned(Ok(()))) }
            when the_body_has_it {
                let assertion = Assertion::Omits("world");
                to fails_with_the_body {
                    equal(Ended::Returned(Err(vec!["expected the body to omit \"world\", got \"hello world\"".to_owned()])))
                }
            }
        }
    }
}

/// The verdict of `support::collection::contain_exactly(expected)` over a
/// subject of the items `actual`, in their order.
fn unordered_verdict(
    actual: &'static [&'static str],
    expected: &'static [&'static str],
) -> Result<(), Vec<String>> {
    let actual: Vec<String> = actual.iter().map(|item| (*item).to_owned()).collect();
    support::collection::contain_exactly(expected)(&actual).map_err(|error| error.message)
}

lets_expect! {
    expect(unordered_verdict(actual, expected)) as an_assertion_over_an_unordered_collection {
        let actual: &'static [&'static str] = &["origin", "accept"];
        let expected: &'static [&'static str] = &["origin", "accept"];
        to holds_for_the_same_items_in_the_same_order { equal(Ok(())) }
        when the_items_are_in_another_order {
            let expected: &'static [&'static str] = &["accept", "origin"];
            to holds_for_them { equal(Ok(())) }
        }
        when the_subject_lacks_an_item {
            let expected: &'static [&'static str] = &["origin", "accept", "vary"];
            to fails_naming_the_missing_item {
                equal(Err(vec!["expected [\"origin\", \"accept\", \"vary\"] in any order, got [\"origin\", \"accept\"]: missing [\"vary\"], extra []".to_owned()]))
            }
        }
        when the_subject_has_an_item_more {
            let expected: &'static [&'static str] = &["origin"];
            to fails_naming_the_extra_item {
                equal(Err(vec!["expected [\"origin\"] in any order, got [\"origin\", \"accept\"]: missing [], extra [\"accept\"]".to_owned()]))
            }
        }
        when the_subject_repeats_an_item {
            let actual: &'static [&'static str] = &["origin", "accept", "origin"];
            to fails_naming_the_repetition_as_extra {
                equal(Err(vec!["expected [\"origin\", \"accept\"] in any order, got [\"origin\", \"accept\", \"origin\"]: missing [], extra [\"origin\"]".to_owned()]))
            }
        }
        when the_expected_items_repeat_an_item {
            let expected: &'static [&'static str] = &["accept", "origin", "accept"];
            to fails_naming_the_repetition_as_missing {
                equal(Err(vec!["expected [\"accept\", \"origin\", \"accept\"] in any order, got [\"origin\", \"accept\"]: missing [\"accept\"], extra []".to_owned()]))
            }
        }
        when an_item_is_empty {
            let actual: &'static [&'static str] = &["", "accept"];
            let expected: &'static [&'static str] = &["accept", ""];
            to holds_with_the_empty_item { equal(Ok(())) }
            when the_expected_items_lack_it {
                let expected: &'static [&'static str] = &["accept"];
                to fails_naming_the_empty_item_as_extra {
                    equal(Err(vec!["expected [\"accept\"] in any order, got [\"\", \"accept\"]: missing [], extra [\"\"]".to_owned()]))
                }
            }
        }
    }
}

/// The bytes of a payload of `length` bytes whose bytes differ from their
/// neighbours, so that a masking key that is applied at the wrong offset
/// shows.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at % 251) as u8).collect()
}

/// What the bytes of a client frame of `length` bytes of payload hold.
#[derive(Debug, PartialEq)]
struct AClientFrame {
    /// The bytes between the first byte and the masking key.
    length_bytes: Vec<u8>,
    /// What the parser of ntex reads from the bytes as a server: the FIN
    /// bit, the opcode and the payload, or why it reads no frame from them.
    read_by_a_server: Result<Frame, String>,
    /// The bytes that the parser left.
    left: usize,
}

fn a_client_frame_of(length: usize) -> AClientFrame {
    let payload = pattern(length);
    let bytes = ws::client_frame(0x82, &payload);
    let length_bytes = bytes[1..bytes.len() - payload.len() - 4].to_vec();
    let mut buffer = BytesMut::copy_from_slice(&bytes);
    let read_by_a_server = match Parser::parse(&mut buffer, true, usize::MAX) {
        Ok(Some((fin, opcode, read))) => Ok(Frame {
            fin,
            opcode,
            payload: read.map(|read| read.to_vec()).unwrap_or_default(),
        }),
        Ok(None) => Err("the bytes end before the frame does".to_owned()),
        Err(error) => Err(error.to_string()),
    };
    AClientFrame {
        length_bytes,
        read_by_a_server,
        left: buffer.len(),
    }
}

/// The head of the `101` answer of a scripted peer, which the frames of the
/// peer follow.
const SWITCHING: &[u8] =
    b"HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: upgrade\r\n\r\n";

/// The `count` frames that a client reads, and how the connection ends
/// after them, from a peer that answers a handshake with [`SWITCHING`]
/// followed by `frames`.
fn frames_from_a_peer(frames: &[u8], count: usize) -> Ended<(Vec<Frame>, End)> {
    let answer: &'static [u8] = Box::leak([SWITCHING, frames].concat().into_boxed_slice());
    let (address, _hold) = scripted(Script::Answers(answer));
    ended(|| {
        let mut peer = TcpPeer::connect(address);
        let call = ws::handshake("/");
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the peer takes the handshake");
        peer.finish_writing();
        assert_eq!(peer.response(&call).head.status, 101, "the peer switched");
        let frames = peer.frames(count);
        (frames, peer.read_to_end(Ok(())).end)
    })
}

/// The refusal of the WebSocket stand for `what` in `bytes`.
fn refused(what: &str, bytes: &[u8]) -> String {
    format!(
        "the WebSocket stand reads frames that ntex::ws::Parser reads as a client and takes whole; revisit it for {what}: {bytes:?}"
    )
}

/// The `count` frames that a peer in memory reads from `frames`, which the
/// server half of its transport wrote, after `setup`, in a run with a step
/// deadline of [`RUN_STEP_MS`], with a step deadline of `step_ms` for the
/// reads of the frames.
fn frames_in_memory(frames: &[u8], count: usize, step_ms: u64, setup: Setup) -> Ended<Vec<Frame>> {
    let frames = frames.to_vec();
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            setup.perform();
            let (client, server) = IoTest::create();
            let mut peer = MemoryPeer::over(client);
            server.write(&frames);
            let read = with_step_deadline_ms(step_ms, peer.frames(count)).await;
            drop(server);
            read
        })
    })
}

/// What the server half of a transport in memory does after it wrote its
/// bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerHalf {
    /// It is dropped, which ends the connection.
    Dropped,
    /// It stays, so the connection does not end.
    Kept,
}

/// The first response of [`carried_in_memory`]: `GET /` answered with a
/// body of a length.
const FIRST: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";

/// What a peer in memory reads to the end of the connection after it read
/// the response to `GET /`, when the server half of its transport wrote
/// [`FIRST`] and then `rest`, and then did what `server` says, in a run
/// with a step deadline of [`RUN_STEP_MS`], with a step deadline of 25 ms
/// for the reads.
fn carried_in_memory(rest: &'static [u8], server: ServerHalf) -> Ended<Carried> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            let (client, half) = IoTest::create();
            let mut peer = MemoryPeer::over(client);
            half.write(FIRST);
            half.write(rest);
            let kept = match server {
                ServerHalf::Dropped => {
                    drop(half);
                    None
                }
                ServerHalf::Kept => Some(half),
            };
            let ended = with_step_deadline_ms(25, async {
                peer.response(&Call::get("/")).await;
                peer.read_to_end().await
            })
            .await;
            drop(kept);
            Carried {
                head: ended.head.map(|head| (head.status, lines_of(head.headers))),
                after_head: String::from_utf8(ended.after_head).unwrap(),
                status_lines: ended.status_lines,
                end: ended.end,
            }
        })
    })
}

/// What a peer in memory does after it handed its bytes to the server.
#[derive(Clone, Copy, Debug)]
enum Leaving {
    /// Nothing more.
    Stays,
    /// It ends its stream with `MemoryPeer::finish_writing`.
    FinishesWriting,
    /// It fails the next read of the server with `MemoryPeer::reset`.
    Resets,
}

/// What the server half of a transport in memory reads after the bytes of
/// the peer.
#[derive(Debug, PartialEq)]
enum AfterTheBytes {
    /// The read waits.
    Waits,
    /// The read returns the end of the stream.
    EndOfStream,
    /// The read fails with an error of this kind.
    Fails(ErrorKind),
}

/// What [`left_in_memory`] observes.
#[derive(Debug, PartialEq)]
struct Left {
    /// The bytes that the server half reads before [`Left::then`].
    taken: String,
    then: AfterTheBytes,
    /// The status of the response that the peer reads after the server half
    /// wrote [`FIRST`].
    read_after: u16,
}

/// What the server half of a transport in memory reads after its peer sent
/// `GET` and then did what `leaving` says, and what the peer reads after the
/// server half wrote [`FIRST`], in a run with a step deadline of
/// [`RUN_STEP_MS`], with a step deadline of 25 ms for the read of the peer.
fn left_in_memory(leaving: Leaving) -> Ended<Left> {
    ended(|| {
        run_with_deadline_ms(RUN_STEP_MS, move || async move {
            let (client, half) = IoTest::create();
            let mut peer = MemoryPeer::over(client);
            peer.send(b"GET");
            match leaving {
                Leaving::Stays => {}
                Leaving::FinishesWriting => peer.finish_writing().await,
                Leaving::Resets => peer.reset(),
            }
            let mut taken = BytesMut::with_capacity(1024);
            let then = loop {
                let read = std::future::poll_fn(|cx| {
                    std::task::Poll::Ready(half.poll_read_buf(cx, &mut taken))
                })
                .await;
                match read {
                    std::task::Poll::Ready(Ok(0)) => break AfterTheBytes::EndOfStream,
                    std::task::Poll::Ready(Ok(_)) => {}
                    std::task::Poll::Ready(Err(error)) => break AfterTheBytes::Fails(error.kind()),
                    std::task::Poll::Pending => break AfterTheBytes::Waits,
                }
            };
            half.write(FIRST);
            let read_after = with_step_deadline_ms(25, peer.response(&Call::get("/")))
                .await
                .head
                .status;
            Left {
                taken: String::from_utf8(taken.to_vec()).unwrap(),
                then,
                read_after,
            }
        })
    })
}

fn frame(fin: bool, opcode: OpCode, payload: &[u8]) -> Frame {
    Frame {
        fin,
        opcode,
        payload: payload.to_vec(),
    }
}

lets_expect! {
    expect(ws::client_frame(first, payload)) as the_bytes_of_a_client_frame {
        let first = 0x81;
        let payload: &[u8] = b"Hello";
        to are_the_masked_text_frame_of_rfc_6455 {
            equal(vec![0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58])
        }
        when the_first_byte_has_reserved_bits_and_a_reserved_opcode {
            let first = 0xf3;
            let payload: &[u8] = b"";
            to keeps_it_as_given { equal(vec![0xf3, 0x80, 0x37, 0xfa, 0x21, 0x3d]) }
        }
    }

    expect(a_client_frame_of(length)) as a_client_frame_of_a_payload {
        let length = 0;
        to has_its_length_in_the_second_byte { have(length_bytes) equal(vec![0x80]) }
        to is_read_whole_by_a_server {
            have(read_by_a_server) equal(Ok(Frame { fin: true, opcode: OpCode::Binary, payload: vec![] })),
            have(left) equal(0)
        }
        when it_has_125_bytes {
            let length = 125;
            to has_its_length_in_the_second_byte { have(length_bytes) equal(vec![0xfd]) }
            to is_read_whole_by_a_server {
                have(read_by_a_server) equal(Ok(Frame { fin: true, opcode: OpCode::Binary, payload: pattern(125) })),
                have(left) equal(0)
            }
        }
        when it_has_126_bytes {
            let length = 126;
            to has_its_length_in_two_bytes { have(length_bytes) equal(vec![0xfe, 0x00, 0x7e]) }
            to is_read_whole_by_a_server {
                have(read_by_a_server) equal(Ok(Frame { fin: true, opcode: OpCode::Binary, payload: pattern(126) })),
                have(left) equal(0)
            }
        }
        when it_has_65535_bytes {
            let length = 65535;
            to has_its_length_in_two_bytes { have(length_bytes) equal(vec![0xfe, 0xff, 0xff]) }
            to is_read_whole_by_a_server {
                have(read_by_a_server) equal(Ok(Frame { fin: true, opcode: OpCode::Binary, payload: pattern(65535) })),
                have(left) equal(0)
            }
        }
        when it_has_65536_bytes {
            let length = 65536;
            to has_its_length_in_eight_bytes {
                have(length_bytes) equal(vec![0xff, 0, 0, 0, 0, 0, 1, 0, 0])
            }
            to is_read_whole_by_a_server {
                have(read_by_a_server) equal(Ok(Frame { fin: true, opcode: OpCode::Binary, payload: pattern(65536) })),
                have(left) equal(0)
            }
        }
    }

    expect(frames_from_a_peer(&frames, count)) as frames_read_after_a_switching_protocols_head {
        let frames = b"\x81\x05Hello".to_vec();
        let count = 1;
        to returns_the_frame_and_the_end_of_the_connection {
            equal(Ended::Returned((vec![frame(true, OpCode::Text, b"Hello")], End::Eof)))
        }
        when a_message_comes_in_two_fragments {
            let frames = b"\x01\x03Hel\x80\x02lo".to_vec();
            let count = 2;
            to returns_each_fragment_as_a_frame {
                equal(Ended::Returned((
                    vec![frame(false, OpCode::Text, b"Hel"), frame(true, OpCode::Continue, b"lo")],
                    End::Eof,
                )))
            }
        }
        when the_frame_has_no_payload {
            let frames = vec![0x88, 0x00];
            to returns_it_with_an_empty_payload {
                equal(Ended::Returned((vec![frame(true, OpCode::Close, b"")], End::Eof)))
            }
        }
        when its_payload_length_takes_two_bytes {
            let frames = [&[0x82, 0x7e, 0x00, 0x7e][..], &pattern(126)].concat();
            to returns_the_whole_payload {
                equal(Ended::Returned((vec![frame(true, OpCode::Binary, &pattern(126))], End::Eof)))
            }
        }
        when its_payload_length_takes_eight_bytes {
            let frames = [&[0x82, 0x7f, 0, 0, 0, 0, 0, 1, 0, 0][..], &pattern(65536)].concat();
            to returns_the_whole_payload {
                equal(Ended::Returned((vec![frame(true, OpCode::Binary, &pattern(65536))], End::Eof)))
            }
        }
        when a_close_has_125_bytes_of_payload {
            let frames = [&[0x88, 0x7d][..], &pattern(125)].concat();
            to returns_the_whole_payload {
                equal(Ended::Returned((vec![frame(true, OpCode::Close, &pattern(125))], End::Eof)))
            }
        }
        when a_close_has_126_bytes_of_payload {
            let frames = [&[0x88, 0x7e, 0x00, 0x7e][..], &pattern(126)].concat();
            to is_refused_by_the_stand {
                equal(Ended::Failed(refused("Invalid control frame length: 126", &frames)))
            }
        }
        when a_ping_has_126_bytes_of_payload {
            let frames = [&[0x89, 0x7e, 0x00, 0x7e][..], &pattern(126)].concat();
            to is_refused_by_the_stand {
                equal(Ended::Failed(refused("Invalid control frame length: 126", &frames)))
            }
        }
        when a_pong_has_126_bytes_of_payload {
            let frames = [&[0x8a, 0x7e, 0x00, 0x7e][..], &pattern(126)].concat();
            to is_refused_by_the_stand {
                equal(Ended::Failed(refused("Invalid control frame length: 126", &frames)))
            }
        }
        when the_frame_is_masked {
            let frames = vec![0x82, 0x80];
            to is_refused_by_the_stand {
                equal(Ended::Failed(refused("Received a masked frame from server", &frames)))
            }
        }
        when the_opcode_is_reserved {
            let frames = vec![0x83, 0x00];
            to is_refused_by_the_stand {
                equal(Ended::Failed(refused("Invalid opcode: 3", &frames)))
            }
        }
        when the_connection_ends_inside_a_frame {
            let frames = b"\x81\x05H".to_vec();
            to is_refused_by_the_stand {
                equal(Ended::Failed("the connection ended before the frame was complete: \"\u{fffd}\\u{5}H\"".to_owned()))
            }
        }
    }

    expect(frames_in_memory(&frames, count, RUN_STEP_MS, Setup::Prompt)) as frames_read_in_memory {
        let frames = b"\x81\x05Hello".to_vec();
        let count = 1;
        to returns_the_frame { equal(Ended::Returned(vec![frame(true, OpCode::Text, b"Hello")])) }
        when a_message_comes_in_two_fragments {
            let frames = b"\x01\x03Hel\x80\x02lo".to_vec();
            let count = 2;
            to returns_each_fragment_as_a_frame {
                equal(Ended::Returned(vec![frame(false, OpCode::Text, b"Hel"), frame(true, OpCode::Continue, b"lo")]))
            }
        }
    }

    expect(frames_in_memory(&[], 1, 25, setup)) as a_frame_in_memory_that_never_comes {
        let setup = Setup::Prompt;
        to fails_with_the_name_of_the_step {
            equal(Ended::Failed("the frame: no progress within 25ms".to_owned()))
        }
        when the_setup_of_the_run_outlasts_twice_the_step_deadline {
            let setup = Setup::Slow;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the frame: no progress within 25ms".to_owned()))
            }
        }
    }

    expect(carried_in_memory(rest, server)) as the_end_of_a_connection_read_in_memory {
        let rest: &'static [u8] = b"HTTP/1.0 200 OK\r\n\r\nto the end";
        let server = ServerHalf::Dropped;
        to carries_the_head_and_each_byte_after_it_that_no_response_read {
            equal(Ended::Returned(Carried {
                head: Some((200, vec![])),
                after_head: "to the end".to_owned(),
                status_lines: 1,
                end: End::Eof,
            }))
        }
        when nothing_follows_the_responses_read_before {
            let rest: &'static [u8] = b"";
            to carries_no_head {
                equal(Ended::Returned(Carried {
                    head: None,
                    after_head: String::new(),
                    status_lines: 0,
                    end: End::Eof,
                }))
            }
        }
        when the_server_keeps_the_connection {
            let server = ServerHalf::Kept;
            to fails_with_the_name_of_the_step {
                equal(Ended::Failed("the end of the connection: no progress within 25ms".to_owned()))
            }
        }
    }

    expect(left_in_memory(leaving)) as what_the_server_reads_from_a_peer_in_memory_that_left {
        let leaving = Leaving::Stays;
        to takes_the_bytes_and_waits {
            equal(Ended::Returned(Left { taken: "GET".to_owned(), then: AfterTheBytes::Waits, read_after: 200 }))
        }
        when the_peer_finishes_writing {
            let leaving = Leaving::FinishesWriting;
            to takes_the_bytes_and_then_the_end_of_the_stream_while_the_peer_reads {
                equal(Ended::Returned(Left { taken: "GET".to_owned(), then: AfterTheBytes::EndOfStream, read_after: 200 }))
            }
        }
        when the_peer_resets_the_connection {
            let leaving = Leaving::Resets;
            to takes_the_bytes_and_then_fails_with_a_reset {
                equal(Ended::Returned(Left {
                    taken: "GET".to_owned(),
                    then: AfterTheBytes::Fails(ErrorKind::ConnectionReset),
                    read_after: 200,
                }))
            }
        }
    }
}

/// What makes the FIFO of [`a_fifo_made`].
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum Maker {
    /// `support::fifo::fifo`, in the process of the leaf.
    TheProcess,
    /// `mkfifo` run by `sh` under this umask.
    MkfifoUnderTheUmask(&'static str),
    /// A program that does not exist.
    AMissingProgram,
    /// `sh` that exits with status 3.
    AFailingProgram,
    /// `true`, which makes nothing.
    AProgramThatMakesNothing,
}

/// Whether the entry that `maker` and `support::fifo` make with the mode
/// `mode` is a FIFO, and its permission bits; or the message of the
/// failure, with the path of the FIFO written as `<path>`.
#[cfg(unix)]
fn a_fifo_made(maker: Maker, mode: u32) -> Ended<(bool, u32)> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::process::Command;
    use support::fifo::{fifo, fifo_made_by};
    let root = TempRoot::new("support_fifo");
    let path = root.join("pipe");
    let sh = |script: String| {
        let mut sh = Command::new("sh");
        sh.arg("-c").arg(script).arg("sh").arg(&path);
        sh
    };
    let made = ended(|| {
        match maker {
            Maker::TheProcess => fifo(&path, mode),
            Maker::MkfifoUnderTheUmask(umask) => fifo_made_by(
                sh(format!("umask {umask}; exec mkfifo \"$1\"")),
                &path,
                mode,
            ),
            Maker::AMissingProgram => {
                fifo_made_by(Command::new("leptos-ntex-no-such-program"), &path, mode)
            }
            Maker::AFailingProgram => fifo_made_by(sh("exit 3".to_owned()), &path, mode),
            Maker::AProgramThatMakesNothing => fifo_made_by(Command::new("true"), &path, mode),
        }
        let status = std::fs::symlink_metadata(&path).expect("the status of the FIFO");
        (
            status.file_type().is_fifo(),
            status.permissions().mode() & 0o7777,
        )
    });
    match made {
        Ended::Failed(message) => {
            Ended::Failed(message.replace(&path.display().to_string(), "<path>"))
        }
        returned => returned,
    }
}

#[cfg(unix)]
lets_expect! {
    expect(a_fifo_made(maker, mode)) as a_fifo_of_a_fixture {
        let maker = Maker::TheProcess;
        let mode = 0o600;
        to has_the_mode_it_was_given { equal(Ended::Returned((true, 0o600))) }
        when it_is_made_under_a_umask_that_takes_every_permission {
            let maker = Maker::MkfifoUnderTheUmask("0777");
            to has_the_mode_it_was_given { equal(Ended::Returned((true, 0o600))) }
            when the_mode_lets_the_group_read {
                let mode = 0o640;
                to has_the_mode_it_was_given { equal(Ended::Returned((true, 0o640))) }
            }
        }
        when it_is_made_under_a_umask_that_takes_no_permission {
            let maker = Maker::MkfifoUnderTheUmask("0000");
            let mode = 0o400;
            to has_the_mode_it_was_given { equal(Ended::Returned((true, 0o400))) }
        }
        when the_program_does_not_exist {
            let maker = Maker::AMissingProgram;
            to fails_with_the_path_and_the_error_of_the_start {
                equal(Ended::Failed("the FIFO fixture at <path>: cannot start \"leptos-ntex-no-such-program\": No such file or directory (os error 2)".to_owned()))
            }
        }
        when the_program_exits_with_a_failure {
            let maker = Maker::AFailingProgram;
            to fails_with_the_path_and_the_status {
                equal(Ended::Failed("the FIFO fixture at <path>: \"sh\" exited with exit status: 3".to_owned()))
            }
        }
        when the_program_makes_nothing {
            let maker = Maker::AProgramThatMakesNothing;
            to fails_with_the_path_and_the_error_of_the_mode {
                equal(Ended::Failed("the FIFO fixture at <path>: cannot set its mode to 600: No such file or directory (os error 2)".to_owned()))
            }
        }
    }
}

/// The kind of the entry whose permission bits [`modes_set`] sets.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum EntryKind {
    Directory,
    RegularFile,
    Fifo,
}

/// What changes the permission bits in [`modes_set`].
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum ModeChange {
    /// `support::mode::set`, whose bits bind this process.
    BindingThisProcess,
    /// `support::mode::set_by` with a change that leaves the entry with the
    /// mode `0o700`, as a process whom the bits do not bind sees it.
    LeavingEveryPermissionOfTheOwner,
}

/// How each mode set by `change` on a new entry of `kind` ends, and the
/// entries that the calls leave.
#[cfg(unix)]
#[derive(Debug, PartialEq)]
struct ModesSet {
    /// Each mode from `0o000` to `0o700` that gives the owner one of the
    /// eight sets of permissions and nothing to the others, with the mode
    /// of the entry after the call or the kind of its error, or the message
    /// of its failure with the path of the entry written as `<path>`.
    ends: Vec<(u32, Ended<Result<u32, ErrorKind>>)>,
    /// The paths below the root of each mode, but the entry itself, as
    /// `<mode>: <path relative to the root>`.
    left: Vec<String>,
}

/// Sets each mode of [`ModesSet::ends`] with `change` on an entry of `kind`
/// that has the mode `0o700`, each in a root of its own.
#[cfg(unix)]
fn modes_set(kind: EntryKind, change: ModeChange) -> ModesSet {
    use std::os::unix::fs::PermissionsExt;
    let mut set = ModesSet {
        ends: Vec::new(),
        left: Vec::new(),
    };
    for mode in (0..8).map(|owner| owner << 6) {
        let root = TempRoot::new("support_mode");
        let path = root.join("entry");
        match kind {
            EntryKind::Directory => std::fs::create_dir(&path).expect("the directory"),
            EntryKind::RegularFile => std::fs::write(&path, "file").expect("the file"),
            EntryKind::Fifo => support::fifo::fifo(&path, 0o700),
        }
        support::mode::set(&path, 0o700).expect("the entry has the mode 0o700");
        let ended = support::panics::quiet(|| {
            ended(|| {
                match change {
                    ModeChange::BindingThisProcess => support::mode::set(&path, mode),
                    ModeChange::LeavingEveryPermissionOfTheOwner => {
                        support::mode::set_by(|_, _| Ok(()), &path, mode)
                    }
                }
                .map(|()| {
                    let status = std::fs::symlink_metadata(&path).expect("the status of the entry");
                    status.permissions().mode() & 0o7777
                })
                .map_err(|error| error.kind())
            })
        });
        support::mode::set(&path, 0o700).expect("the entry gets the mode 0o700 back");
        set.ends.push((
            mode,
            match ended {
                Ended::Failed(message) => {
                    Ended::Failed(message.replace(&path.display().to_string(), "<path>"))
                }
                returned => returned,
            },
        ));
        let mut directories = vec![root.to_path_buf()];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(&directory).expect("the entries of a directory") {
                let below = entry.expect("an entry of a directory").path();
                if below.is_dir() {
                    directories.push(below.clone());
                }
                if below != path {
                    let relative = below.strip_prefix(&*root).expect("a path below the root");
                    set.left.push(format!("{mode:03o}: {}", relative.display()));
                }
            }
        }
    }
    set
}

/// The end of a mode `mode` set by [`modes_set`] that takes from the owner
/// the permissions `kept`, which this process still has.
#[cfg(unix)]
fn kept_by_the_process(mode: &str, kept: &str) -> Ended<Result<u32, ErrorKind>> {
    Ended::Failed(format!(
        "the fixture at <path>: the mode {mode} takes the permission to {kept} from the owner, and this process still has it; a leaf that takes a permission runs as a user whom the permission bits bind, not as root"
    ))
}

/// How `support::mode::set` ends at a path that names no entry.
#[cfg(unix)]
fn a_mode_set_at_a_missing_path() -> Ended<Result<(), ErrorKind>> {
    let root = TempRoot::new("support_mode");
    let path = root.join("missing");
    ended(|| support::mode::set(&path, 0o000).map_err(|error| error.kind()))
}

#[cfg(unix)]
lets_expect! {
    expect(modes_set(kind, change)) as the_permission_bits_that_a_fixture_sets {
        let change = ModeChange::BindingThisProcess;
        let kind = EntryKind::Directory;
        to are_the_mode_at_each_set_of_permissions_of_the_owner {
            equal(ModesSet {
                ends: vec![
                    (0o000, Ended::Returned(Ok(0o000))),
                    (0o100, Ended::Returned(Ok(0o100))),
                    (0o200, Ended::Returned(Ok(0o200))),
                    (0o300, Ended::Returned(Ok(0o300))),
                    (0o400, Ended::Returned(Ok(0o400))),
                    (0o500, Ended::Returned(Ok(0o500))),
                    (0o600, Ended::Returned(Ok(0o600))),
                    (0o700, Ended::Returned(Ok(0o700))),
                ],
                left: vec![],
            })
        }
        when it_is_a_regular_file {
            let kind = EntryKind::RegularFile;
            to are_the_mode_at_each_set_of_permissions_of_the_owner {
                equal(ModesSet {
                    ends: vec![
                        (0o000, Ended::Returned(Ok(0o000))),
                        (0o100, Ended::Returned(Ok(0o100))),
                        (0o200, Ended::Returned(Ok(0o200))),
                        (0o300, Ended::Returned(Ok(0o300))),
                        (0o400, Ended::Returned(Ok(0o400))),
                        (0o500, Ended::Returned(Ok(0o500))),
                        (0o600, Ended::Returned(Ok(0o600))),
                        (0o700, Ended::Returned(Ok(0o700))),
                    ],
                    left: vec![],
                })
            }
        }
        when it_is_a_fifo {
            let kind = EntryKind::Fifo;
            to are_the_mode_at_each_set_of_permissions_of_the_owner {
                equal(ModesSet {
                    ends: vec![
                        (0o000, Ended::Returned(Ok(0o000))),
                        (0o100, Ended::Returned(Ok(0o100))),
                        (0o200, Ended::Returned(Ok(0o200))),
                        (0o300, Ended::Returned(Ok(0o300))),
                        (0o400, Ended::Returned(Ok(0o400))),
                        (0o500, Ended::Returned(Ok(0o500))),
                        (0o600, Ended::Returned(Ok(0o600))),
                        (0o700, Ended::Returned(Ok(0o700))),
                    ],
                    left: vec![],
                })
            }
        }
        when the_bits_do_not_bind_the_process {
            let change = ModeChange::LeavingEveryPermissionOfTheOwner;
            to fail_naming_each_permission_taken_from_the_owner_and_leave_no_entry {
                equal(ModesSet {
                    ends: vec![
                        (0o000, kept_by_the_process("000", "read, write and search")),
                        (0o100, kept_by_the_process("100", "read and write")),
                        (0o200, kept_by_the_process("200", "read and search")),
                        (0o300, kept_by_the_process("300", "read")),
                        (0o400, kept_by_the_process("400", "write and search")),
                        (0o500, kept_by_the_process("500", "write")),
                        (0o600, kept_by_the_process("600", "search")),
                        (0o700, Ended::Returned(Ok(0o700))),
                    ],
                    left: vec![],
                })
            }
            when it_is_a_regular_file {
                let kind = EntryKind::RegularFile;
                to fail_naming_each_permission_to_read_or_write_taken_from_the_owner {
                    equal(ModesSet {
                        ends: vec![
                            (0o000, kept_by_the_process("000", "read and write")),
                            (0o100, kept_by_the_process("100", "read and write")),
                            (0o200, kept_by_the_process("200", "read")),
                            (0o300, kept_by_the_process("300", "read")),
                            (0o400, kept_by_the_process("400", "write")),
                            (0o500, kept_by_the_process("500", "write")),
                            (0o600, Ended::Returned(Ok(0o700))),
                            (0o700, Ended::Returned(Ok(0o700))),
                        ],
                        left: vec![],
                    })
                }
            }
            when it_is_a_fifo {
                let kind = EntryKind::Fifo;
                to fail_naming_each_permission_to_read_or_write_taken_from_the_owner {
                    equal(ModesSet {
                        ends: vec![
                            (0o000, kept_by_the_process("000", "read and write")),
                            (0o100, kept_by_the_process("100", "read and write")),
                            (0o200, kept_by_the_process("200", "read")),
                            (0o300, kept_by_the_process("300", "read")),
                            (0o400, kept_by_the_process("400", "write")),
                            (0o500, kept_by_the_process("500", "write")),
                            (0o600, Ended::Returned(Ok(0o700))),
                            (0o700, Ended::Returned(Ok(0o700))),
                        ],
                        left: vec![],
                    })
                }
            }
        }
    }

    expect(a_mode_set_at_a_missing_path()) as the_permission_bits_set_at_a_path_without_an_entry {
        to are_the_error_of_the_change { equal(Ended::Returned(Err(ErrorKind::NotFound))) }
    }
}
