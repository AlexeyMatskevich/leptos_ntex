//! Child processes of a test binary, one fresh process for each case.
//!
//! [`fresh`] re-executes the running test binary with the arguments
//! `--exact <role> --nocapture --test-threads=1` and the case in the
//! environment variable `LEPTOS_NTEX_PROCESS_CASE`. The role is a test of
//! that binary that calls [`play`], or reads [`case`] itself and ends with
//! [`exit`]; a case reports one observation with [`observed`]. A leaf calls
//! [`fresh`] from its own thread. Only [`fresh`] sets
//! `LEPTOS_NTEX_PROCESS_CASE`: a run of the binary in whose environment it
//! is set from outside exits with status 0 once its first role has played.

use std::{
    fmt::Debug,
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use super::runtime::{bound, fail, on_a_thread_of_the_stand};

/// The environment variable that carries the case to the child.
const CASE: &str = "LEPTOS_NTEX_PROCESS_CASE";
/// The prefix of the line that carries the observation of the child.
const OBSERVED: &str = "OBSERVED ";

/// What a child process reported.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    /// The value that the case passed to [`observed`], in its `Debug` form;
    /// empty when the child exited with another status than 0 without one.
    pub observation: String,
    /// The lines that the child wrote to stderr, in their order, with each
    /// sequence of bytes that is not UTF-8 replaced by U+FFFD.
    pub stderr_lines: Vec<String>,
    /// Whether the child exited with status 0.
    pub success: bool,
}

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path`, waits until it ends, and returns its report, within
/// the run limit that the environment gives `support::runtime`, which the
/// child inherits.
///
/// # Panics
///
/// It fails the leaf through `support::runtime::fail`, where `{child}` is
/// `the child that plays {case:?} in {role_test_path}`:
///
/// - in a child, before it starts one, with `fresh is called in the child
///   that plays {own:?}; a child starts no children`, where `own` is the
///   case of that child;
/// - on a thread of a run, a worker or a bounded step, before it starts a
///   child, with `fresh is called on a thread of a run, a worker or a
///   bounded step of support::runtime; a child is started from the thread
///   of the leaf`;
/// - when the child cannot be started, with `{child} did not start:
///   {error}`;
/// - when the child has not closed its stdout and stderr within the limit,
///   once it has killed the child and waited until it ended, with `{child}
///   closes its output: no progress within {limit:?}; its stderr:
///   {lines:?}`;
/// - when the child reported more than one observation, whatever its
///   status, with `{child} reported {n} observations; a case reports one`;
/// - when the child exited with status 0 without an observation, with
///   `{child} exited with status 0 without an observation: no test of this
///   binary has exactly that name, or its scenario did not call observed;
///   its stderr: {lines:?}`.
pub fn fresh(role_test_path: &str, case: &str) -> Report {
    fresh_within(
        Duration::from_millis(bound().0.run_ms),
        role_test_path,
        case,
    )
}

/// [`fresh`] with `limit` instead of the run limit, for a specification
/// that names the limit itself.
#[doc(hidden)]
pub fn fresh_within(limit: Duration, role_test_path: &str, case: &str) -> Report {
    if let Some(own) = self::case() {
        fail(format!(
            "fresh is called in the child that plays {own:?}; a child starts no children"
        ));
    }
    if on_a_thread_of_the_stand() {
        fail("fresh is called on a thread of a run, a worker or a bounded step of support::runtime; a child is started from the thread of the leaf".to_owned());
    }
    let child = format!("the child that plays {case:?} in {role_test_path}");
    let started = std::env::current_exe().and_then(|binary| {
        Command::new(binary)
            .args(["--exact", role_test_path, "--nocapture", "--test-threads=1"])
            .env(CASE, case)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    });
    let mut process = match started {
        Ok(process) => process,
        Err(error) => fail(format!("{child} did not start: {error}")),
    };
    let (closed, closed_rx) = mpsc::channel();
    let read = |mut pipe: Box<dyn Read + Send>| {
        let closed = closed.clone();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            let _ = closed.send(());
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(Box::new(process.stdout.take().expect("a piped stdout")));
    let stderr = read(Box::new(process.stderr.take().expect("a piped stderr")));
    let deadline = Instant::now() + limit;
    let closes = (0..2).all(|_| {
        let left = deadline.saturating_duration_since(Instant::now());
        closed_rx.recv_timeout(left).is_ok()
    });
    if !closes {
        let _ = process.kill();
    }
    let status = process.wait().expect("wait for the child process");
    let stdout = stdout.join().expect("read the stdout of the child");
    let stderr = stderr.join().expect("read the stderr of the child");
    let stderr_lines: Vec<String> = stderr.lines().map(str::to_owned).collect();
    if !closes {
        fail(format!(
            "{child} closes its output: no progress within {limit:?}; its stderr: {stderr_lines:?}"
        ));
    }
    let observations: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix(OBSERVED))
        .collect();
    let observation = match observations[..] {
        [observation] => observation.to_owned(),
        [] if status.success() => fail(format!(
            "{child} exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: {stderr_lines:?}"
        )),
        [] => String::new(),
        _ => fail(format!(
            "{child} reported {} observations; a case reports one",
            observations.len()
        )),
    };
    Report {
        observation,
        stderr_lines,
        success: status.success(),
    }
}

/// The case of this process when it is a child of [`fresh`]; `None` in the
/// parent.
pub fn case() -> Option<String> {
    std::env::var(CASE).ok()
}

/// In a child: runs `scenario` for its case and ends the child with
/// [`exit`]. Does nothing in the parent.
pub fn play(scenario: impl FnOnce(&str)) {
    if let Some(case) = case() {
        scenario(&case);
        exit();
    }
}

/// Ends the child with status 0 once its stdout is flushed.
pub fn exit() -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

/// Reports `value`, in its `Debug` form, as the observation of the case.
pub fn observed(value: impl Debug) {
    // libtest has already written the name of the role without a line
    // break.
    println!("\n{OBSERVED}{value:?}");
}
