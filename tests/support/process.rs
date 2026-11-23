//! Child processes of a test binary, one fresh process for each case.
//!
//! [`fresh`] re-executes the running test binary with the arguments
//! `--exact --nocapture --test-threads=1 -- <role>`, so that the role is
//! read as the name of a test whatever it begins with, and the case in the
//! environment variable `LEPTOS_NTEX_PROCESS_CASE`. The role is a test of
//! that binary that calls [`play`], or reads [`case`] itself and ends with
//! [`exit`]; a case reports one observation with [`observed`]. A leaf calls
//! [`fresh`] from its own thread. [`fresh`] refuses a thread whose limits a
//! run, a worker or a bounded step of `support::runtime` set, which the
//! child does not inherit; it cannot tell any other thread, such as a thread
//! of the blocking pool of a run, from the thread of a leaf. Only [`fresh`]
//! sets `LEPTOS_NTEX_PROCESS_CASE`: a run of the binary in whose environment
//! it is set from outside exits with status 0 once its first role has played.

use std::{
    fmt::Debug,
    fs::File,
    io::Write,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use super::{
    root::TempRoot,
    runtime::{bound, fail, on_a_thread_of_the_stand},
};

/// The environment variable that carries the case to the child.
const CASE: &str = "LEPTOS_NTEX_PROCESS_CASE";
/// The prefix of the line that carries the observation of the child.
const OBSERVED: &str = "OBSERVED ";

/// What a child process that exited with status 0 reported.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    /// The observation in the stdout of the child: the value passed to
    /// [`observed`], in its `Debug` form.
    pub observation: String,
    /// The lines of the stderr of the child, in their order, with each
    /// sequence of bytes that is not UTF-8 replaced by U+FFFD.
    pub stderr_lines: Vec<String>,
}

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path`, waits until it exits, and returns its report, within
/// the run limit that the environment gives `support::runtime`, which the
/// child inherits. The child writes its stdout and stderr to files, which
/// [`fresh`] reads once it has seen the child end; it neither waits for nor
/// ends a process that the child started, and reads what such a process
/// wrote to those files by then as written by the child.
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
/// - when it has not seen the child exit within the limit, after an attempt
///   to kill the child, with `{child} exits: no progress within {limit:?};
///   its stderr: {lines:?}` when it has seen the child end within the limit
///   of that attempt, and with `{child} exits: no progress within
///   {limit:?}, and its end is not seen within {limit:?} of the attempt to
///   kill it; its stderr: {lines:?}` otherwise;
/// - when the child exited with another status than 0, with `{child} failed
///   with {end}; it reported the observations {observations:?}; its stderr:
///   {lines:?}`, where `end` is `status {code}` for a status with a code and
///   the `Display` form of the status otherwise;
/// - when the child exited with status 0 and reported more than one
///   observation, with `{child} reported {n} observations; a case reports
///   one`;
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
    let output = TempRoot::new("child");
    let file = |name: &str| File::create(output.join(name)).expect("create an output file");
    let (stdout, stderr) = (file("stdout"), file("stderr"));
    let started = std::env::current_exe().and_then(|binary| {
        Command::new(binary)
            .args([
                "--exact",
                "--nocapture",
                "--test-threads=1",
                "--",
                role_test_path,
            ])
            .env(CASE, case)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
    });
    let mut process = match started {
        Ok(process) => process,
        Err(error) => fail(format!("{child} did not start: {error}")),
    };
    let text = |name: &str| {
        let bytes = std::fs::read(output.join(name)).expect("read an output file");
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let lines = |name: &str| -> Vec<String> { text(name).lines().map(str::to_owned).collect() };
    let status = match awaited_within(&mut Elapsed::started(), limit, &mut process) {
        Ok(status) => status,
        Err(step) => fail(format!("{child} {step}; its stderr: {:?}", lines("stderr"))),
    };
    match reported(status, &text("stdout"), lines("stderr")) {
        Ok(report) => report,
        Err(why) => fail(format!("{child} {why}")),
    }
}

/// The report of a child that ended with `status` and wrote `stdout` and
/// `stderr_lines`, or the part of the refusal of [`fresh`] after `{child} `.
#[doc(hidden)]
pub fn reported(
    status: ExitStatus,
    stdout: &str,
    stderr_lines: Vec<String>,
) -> Result<Report, String> {
    let observations: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix(OBSERVED))
        .collect();
    if !status.success() {
        return Err(format!(
            "failed with {}; it reported the observations {observations:?}; its stderr: {stderr_lines:?}",
            end(status)
        ));
    }
    match observations[..] {
        [observation] => Ok(Report {
            observation: observation.to_owned(),
            stderr_lines,
        }),
        [] => Err(format!(
            "exited with status 0 without an observation: no test of this binary has exactly that name, or its scenario did not call observed; its stderr: {stderr_lines:?}"
        )),
        _ => Err(format!(
            "reported {} observations; a case reports one",
            observations.len()
        )),
    }
}

/// `status {code}` for a status with a code, and the `Display` form of
/// `status` otherwise.
fn end(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("status {code}"),
        None => status.to_string(),
    }
}

/// The clock on which [`seen_by`] and [`awaited_within`] wait.
#[doc(hidden)]
pub trait Clock {
    /// The time that has passed on it.
    fn now(&mut self) -> Duration;
    /// Lets time pass between two looks.
    fn pause(&mut self);
}

/// The time that has passed since its `Instant`.
struct Elapsed(Instant);

#[allow(
    clippy::disallowed_methods,
    reason = "the clock of the support of processes, which a specification of the support replaces through Clock"
)]
impl Elapsed {
    fn started() -> Self {
        Self(Instant::now())
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the clock of the support of processes, which a specification of the support replaces through Clock"
)]
impl Clock for Elapsed {
    fn now(&mut self) -> Duration {
        self.0.elapsed()
    }

    fn pause(&mut self) {
        thread::sleep(Duration::from_millis(1));
    }
}

/// A process that [`awaited_within`] waits for.
#[doc(hidden)]
pub trait Awaited {
    /// How the process ends.
    type End;
    /// How it ended, once it has; `None` while it runs.
    fn ended(&mut self) -> Option<Self::End>;
    /// Tries to kill it.
    fn kill(&mut self);
}

impl Awaited for Child {
    type End = ExitStatus;

    fn ended(&mut self) -> Option<ExitStatus> {
        self.try_wait().expect("wait for the child")
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
    }
}

/// Waits on `clock` for `process` to end within `limit` and gives its end.
/// When [`seen_by`] has not seen it end, tries to kill it, waits for its end
/// within `limit` again, from a deadline read before that attempt, and gives
/// the step of the refusal of [`fresh`]: `exits: no progress within
/// {limit:?}` when it has seen the end then, and that step followed by `,
/// and its end is not seen within {limit:?} of the attempt to kill it`
/// otherwise.
#[doc(hidden)]
pub fn awaited_within<P: Awaited>(
    clock: &mut impl Clock,
    limit: Duration,
    process: &mut P,
) -> Result<P::End, String> {
    let deadline = clock.now().saturating_add(limit);
    if let Some(end) = seen_by(clock, deadline, || process.ended()) {
        return Ok(end);
    }
    let deadline = clock.now().saturating_add(limit);
    process.kill();
    Err(match seen_by(clock, deadline, || process.ended()) {
        Some(_) => format!("exits: no progress within {limit:?}"),
        None => format!(
            "exits: no progress within {limit:?}, and its end is not seen within {limit:?} of the attempt to kill it"
        ),
    })
}

/// Looks with `look` until it gives a value, pausing `clock` between two
/// looks, and gives that value when `clock`, read after that look, has not
/// reached `deadline`; `None` otherwise, so nothing that a look saw once
/// the deadline came counts.
#[doc(hidden)]
pub fn seen_by<T>(
    clock: &mut impl Clock,
    deadline: Duration,
    mut look: impl FnMut() -> Option<T>,
) -> Option<T> {
    loop {
        let seen = look();
        if clock.now() >= deadline {
            return None;
        }
        if let Some(seen) = seen {
            return Some(seen);
        }
        clock.pause();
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
