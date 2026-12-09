//! Child processes of a test binary.
//!
//! A child re-executes the running test binary with the arguments
//! `--exact --nocapture --test-threads=1 -- <role>`, so that the role is
//! read as the name of a test whatever it begins with, and the case in the
//! environment variable `LEPTOS_NTEX_PROCESS_CASE`. The role is a test of
//! that binary that calls [`play`], or reads [`case`] itself and ends with
//! [`exit`]; a case reports one observation with [`observed`], sends lines
//! with [`sent`] and reads the lines of its parent with [`told`].
//!
//! [`fresh`] gives the report of a child that exits with status 0,
//! [`answered`] that report or why there is none, [`fresh_to_its_end`] how
//! a child ended, and [`held`] a [`Holder`], a child that the leaf tells
//! lines and whose sent lines it reads one at a time; [`held_in`] also gives
//! the child a path, which it reads with [`place`]. The stdout of a child is
//! a pipe, which a thread of this module reads from the start of the child
//! to its end; its stderr is a file unless the leaf refuses its writes. A
//! line of that stdout ends at `\n`: a carriage return is a character of its
//! line, and the bytes after the last `\n` are no line.
//!
//! A leaf calls these from its own thread. They refuse a thread whose
//! limits a run, a worker or a bounded step of `support::runtime` set, which
//! the child does not inherit; they cannot tell any other thread, such as a
//! thread of the blocking pool of a run, from the thread of a leaf. Only
//! this module sets `LEPTOS_NTEX_PROCESS_CASE`: a run of the binary in whose
//! environment it is set from outside exits with status 0 once its first
//! role has played.

use std::{
    fmt::{Debug, Display},
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use super::{
    root::TempRoot,
    runtime::{bound, fail, on_a_thread_of_the_stand},
};

/// The environment variable that carries the case to the child.
const CASE: &str = "LEPTOS_NTEX_PROCESS_CASE";
/// The environment variable that carries the path of [`held_in`].
const PLACE: &str = "LEPTOS_NTEX_PROCESS_PLACE";
/// The prefix of the line that carries the observation of the child.
const OBSERVED: &str = "OBSERVED ";
/// The prefix of a line that the child sends.
const SENT: &str = "SENT ";
/// The bytes that a holder is told at most: a pipe holds that many before a
/// write to it waits for a read, on the platforms of the tests, so no write
/// to the stdin of a child blocks.
const TOLD_BYTES: usize = 4096;
/// Why a holder still has its process: only its last wait takes it.
const HELD: &str = "a holder keeps its process until its last wait";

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

/// How a child process ended and what it reported.
#[derive(Debug, PartialEq, Eq)]
pub struct Ending {
    /// The exit code of the child; `None` when a signal ended it.
    pub exit_code: Option<i32>,
    /// The observation of the child, as in [`Report`]; `None` when it
    /// reported none.
    pub observation: Option<String>,
    /// The lines that the child sent with [`sent`], in their order.
    pub sent: Vec<String>,
    /// The lines of the stderr of the child, as in [`Report`]; none under
    /// [`Stderr::Refused`].
    pub stderr_lines: Vec<String>,
}

/// The stderr of a child.
#[derive(Clone, Copy, Debug)]
pub enum Stderr {
    /// A file, whose lines the parent reads.
    Read,
    /// A pipe whose reading end is closed before the child starts, so that
    /// each write of the child to its stderr fails.
    Refused,
}

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path`, waits until it exits, and returns its report, within
/// the run limit that the environment gives `support::runtime`, which the
/// child inherits. Once it has seen the child end, [`fresh`] waits within
/// the limit for the end of its stdout; it does not end a process that the
/// child started.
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
/// - when the stdout of the child that exited does not end within the
///   limit, with `{child} closes its stdout: no progress within {limit:?};
///   its stderr: {lines:?}`;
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
    answer("fresh", limit, role_test_path, case).unwrap_or_else(|why| fail(why))
}

/// [`fresh`] for a leaf that expects `Ok`: once the child has started, what
/// [`fresh`] fails the leaf with is the `Err` of the answer.
///
/// # Panics
///
/// It fails the leaf as [`fresh`] does until the child has started, with
/// `answered` in place of `fresh`.
pub fn answered(role_test_path: &str, case: &str) -> Result<Report, String> {
    answered_within(
        Duration::from_millis(bound().0.run_ms),
        role_test_path,
        case,
    )
}

/// [`answered`] with `limit` instead of the run limit, for a specification
/// that names the limit itself.
#[doc(hidden)]
pub fn answered_within(
    limit: Duration,
    role_test_path: &str,
    case: &str,
) -> Result<Report, String> {
    answer("answered", limit, role_test_path, case)
}

/// The answer of [`answered_within`] for the function `entry` of this
/// module.
fn answer(
    entry: &str,
    limit: Duration,
    role_test_path: &str,
    case: &str,
) -> Result<Report, String> {
    let (mut launched, mut process) = launched(
        entry,
        None,
        role_test_path,
        case,
        Stderr::Read,
        Stdio::null(),
    );
    let (status, lines) = launched.ended(limit, &mut process)?;
    reported(status, &lines, launched.stderr_lines())
        .map_err(|why| format!("{} {why}", launched.child))
}

/// The report of a child that ended with `status` and wrote the lines
/// `lines` to its stdout and `stderr_lines`, or the part of the refusal of
/// [`fresh`] after `{child} `.
#[doc(hidden)]
pub fn reported(
    status: ExitStatus,
    lines: &[String],
    stderr_lines: Vec<String>,
) -> Result<Report, String> {
    let observations = after(lines, OBSERVED);
    if !status.success() {
        return Err(format!(
            "failed with {}; it reported the observations {observations:?}; its stderr: {stderr_lines:?}",
            end(status)
        ));
    }
    match &observations[..] {
        [observation] => Ok(Report {
            observation: observation.clone(),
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

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path`, with `stderr` as its stderr, waits until it exits
/// within the run limit, as [`fresh`] does, and returns how it ended,
/// whatever its status.
///
/// # Panics
///
/// It fails the leaf as [`fresh`] does, naming `fresh_to_its_end` where
/// [`fresh`] names itself, except that it does not fail the leaf for the
/// status of the child or for a missing observation, which its [`Ending`]
/// gives, and fails it for more than one observation whatever the status.
pub fn fresh_to_its_end(role_test_path: &str, case: &str, stderr: Stderr) -> Ending {
    fresh_to_its_end_within(
        Duration::from_millis(bound().0.run_ms),
        role_test_path,
        case,
        stderr,
    )
}

/// [`fresh_to_its_end`] with `limit` instead of the run limit, for a
/// specification that names the limit itself.
#[doc(hidden)]
pub fn fresh_to_its_end_within(
    limit: Duration,
    role_test_path: &str,
    case: &str,
    stderr: Stderr,
) -> Ending {
    let (mut launched, mut process) = launched(
        "fresh_to_its_end",
        None,
        role_test_path,
        case,
        stderr,
        Stdio::null(),
    );
    let (status, lines) = launched
        .ended(limit, &mut process)
        .unwrap_or_else(|why| fail(why));
    match ending(status, &lines, launched.stderr_lines()) {
        Ok(ending) => ending,
        Err(why) => fail(format!("{} {why}", launched.child)),
    }
}

/// How a child that ended with `status` and wrote the lines `lines` to its
/// stdout and `stderr_lines` ended, or the part of the refusal of
/// [`fresh_to_its_end`] after `{child} `.
#[doc(hidden)]
pub fn ending(
    status: ExitStatus,
    lines: &[String],
    stderr_lines: Vec<String>,
) -> Result<Ending, String> {
    let mut observations = after(lines, OBSERVED);
    if observations.len() > 1 {
        return Err(format!(
            "reported {} observations; a case reports one",
            observations.len()
        ));
    }
    Ok(Ending {
        exit_code: status.code(),
        observation: observations.pop(),
        sent: after(lines, SENT),
        stderr_lines,
    })
}

/// The rest of each of `lines` that begins with `prefix`.
fn after(lines: &[String], prefix: &str) -> Vec<String> {
    lines
        .iter()
        .filter_map(|line| Some(line.strip_prefix(prefix)?.to_owned()))
        .collect()
}

/// `status {code}` for a status with a code, and the `Display` form of
/// `status` otherwise.
fn end(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("status {code}"),
        None => status.to_string(),
    }
}

/// The output of a started child.
struct Launched {
    /// `the child that plays {case:?} in {role_test_path}`.
    child: String,
    stderr: Stderr,
    /// The directory of the stderr file.
    output: TempRoot,
    stdout: Lines,
}

/// The lines of the stdout of a child, which a thread reads to its end. A
/// read of that stdout that fails panics that thread, which ends the lines;
/// only [`Lines::rest`], once it has read them to that end, passes the
/// panic on.
struct Lines {
    next: mpsc::Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Lines {
    fn of(source: impl Read + Send + 'static) -> Self {
        let (lines, next) = mpsc::channel();
        let reader = Some(thread::spawn(move || {
            let mut source = BufReader::new(source);
            let mut line = Vec::new();
            while source
                .read_until(b'\n', &mut line)
                .expect("read the stdout of a child")
                > 0
                && line.pop() == Some(b'\n')
                && lines.send(String::from_utf8_lossy(&line).into()).is_ok()
            {
                line.clear();
            }
        }));
        Self { next, reader }
    }

    /// The next line, when it came within what is left of `limit` on
    /// `clock`, as [`seen_by`] counts it.
    fn next(&self, clock: &mut impl Clock, limit: Duration) -> Result<String, RecvTimeoutError> {
        let left = limit.saturating_sub(clock.now());
        seen_by(clock, limit, || Some(self.next.recv_timeout(left)))
            .unwrap_or(Err(RecvTimeoutError::Timeout))
    }

    /// The lines that no read took, once the stdout ended within `limit` on
    /// `clock`.
    fn rest(&mut self, clock: &mut impl Clock, limit: Duration) -> Option<Vec<String>> {
        let mut rest = Vec::new();
        loop {
            match self.next(clock, limit) {
                Ok(line) => rest.push(line),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(Err(panic)) = self.reader.take().map(thread::JoinHandle::join) {
            std::panic::resume_unwind(panic);
        }
        Some(rest)
    }
}

/// Starts a child that plays `case` in the test `role_test_path`, given
/// `place` when it is named, for the function `entry` of this module, with
/// `stderr` and `stdin`, after the checks of the thread that calls it; its
/// output and its process.
fn launched(
    entry: &str,
    place: Option<&Path>,
    role_test_path: &str,
    case: &str,
    stderr: Stderr,
    stdin: Stdio,
) -> (Launched, Child) {
    if let Some(own) = self::case() {
        fail(format!(
            "{entry} is called in the child that plays {own:?}; a child starts no children"
        ));
    }
    if on_a_thread_of_the_stand() {
        fail(format!(
            "{entry} is called on a thread of a run, a worker or a bounded step of support::runtime; a child is started from the thread of the leaf"
        ));
    }
    let child = child(role_test_path, case);
    let output = TempRoot::new("child");
    let file = |name: &str| File::create(output.join(name)).expect("create an output file");
    let errors = match stderr {
        Stderr::Read => Stdio::from(file("stderr")),
        Stderr::Refused => {
            let (reading, writing) = std::io::pipe().expect("create the pipe of a stderr");
            drop(reading);
            Stdio::from(writing)
        }
    };
    let mut process = match started(place, role_test_path, case, stdin, errors) {
        Ok(process) => process,
        Err(error) => fail(format!("{child} did not start: {error}")),
    };
    let stdout = Lines::of(process.stdout.take().expect("a piped stdout"));
    (
        Launched {
            child,
            stderr,
            output,
            stdout,
        },
        process,
    )
}

/// `the child that plays {case:?} in {role_test_path}`.
fn child(role_test_path: &str, case: &str) -> String {
    format!("the child that plays {case:?} in {role_test_path}")
}

/// Starts the test `role_test_path` of this binary with `case` and, when it
/// is named, `place`.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place where a test binary starts itself again"
)]
fn started(
    place: Option<&Path>,
    role_test_path: &str,
    case: &str,
    stdin: Stdio,
    stderr: Stdio,
) -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .args(["--exact", "--nocapture", "--test-threads=1", "--"])
        .arg(role_test_path)
        .env(CASE, case)
        .envs(place.map(|place| (PLACE, place)))
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
}

impl Launched {
    /// The lines of the stderr of the child, with each sequence of bytes
    /// that is not UTF-8 replaced by U+FFFD; none under [`Stderr::Refused`].
    fn stderr_lines(&self) -> Vec<String> {
        match self.stderr {
            Stderr::Read => {
                let bytes = std::fs::read(self.output.join("stderr")).expect("read the stderr");
                let text = String::from_utf8_lossy(&bytes);
                text.lines().map(str::to_owned).collect()
            }
            Stderr::Refused => Vec::new(),
        }
    }

    /// `{child} {why}; its stderr: {lines:?}`.
    fn refusal(&self, why: &str) -> String {
        format!(
            "{} {why}; its stderr: {:?}",
            self.child,
            self.stderr_lines()
        )
    }

    /// The end of `process`, the child, within `limit`, as
    /// [`awaited_within`] waits, and then the lines of its stdout that no
    /// read took, once that stdout ended within `limit` on a clock of
    /// `process`; `Err` with [`Launched::refusal`] of the step that did not
    /// end.
    fn ended<P: Awaited<End = ExitStatus>>(
        &mut self,
        limit: Duration,
        process: &mut P,
    ) -> Result<(ExitStatus, Vec<String>), String> {
        let status = awaited_within(limit, process).map_err(|step| self.refusal(&step))?;
        let lines = self
            .stdout
            .rest(&mut process.clock(), limit)
            .ok_or_else(|| {
                self.refusal(&format!("closes its stdout: no progress within {limit:?}"))
            })?;
        Ok((status, lines))
    }
}

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path` and that the leaf holds: its stdin is a pipe that the
/// leaf writes with [`Holder::tell`], and the leaf reads the lines that it
/// sends with [`Holder::received`], each wait of a [`Holder`] within the
/// step deadline of the thread that waits.
///
/// # Panics
///
/// It fails the leaf as [`fresh`] does until the child has started, with
/// `held` in place of `fresh`.
pub fn held(role_test_path: &str, case: &str) -> Holder {
    holder(None, None, role_test_path, case)
}

/// [`held`] of a child to which [`place`] gives `place`.
pub fn held_in(place: &Path, role_test_path: &str, case: &str) -> Holder {
    holder(Some(place), None, role_test_path, case)
}

/// [`held`] with `step` instead of the step deadline, for a specification
/// that names the deadline itself.
#[doc(hidden)]
pub fn held_within(step: Duration, role_test_path: &str, case: &str) -> Holder {
    holder(None, Some(step), role_test_path, case)
}

fn holder(
    place: Option<&Path>,
    step: Option<Duration>,
    role_test_path: &str,
    case: &str,
) -> Holder {
    let (launched, mut process) = launched(
        "held",
        place,
        role_test_path,
        case,
        Stderr::Read,
        Stdio::piped(),
    );
    let stdin = process.stdin.take();
    holding(launched, process, stdin, step)
}

/// A [`Holder`] of `process` in place of a started child, with `step` as its
/// step deadline, `stdout` as its stdout and an empty stderr, for a
/// specification of the holder.
#[doc(hidden)]
pub fn holder_of<P: Awaited<End = ExitStatus>>(
    process: P,
    step: Duration,
    stdout: impl Read + Send + 'static,
    role_test_path: &str,
    case: &str,
) -> Holder<P> {
    let output = TempRoot::new("child");
    File::create(output.join("stderr")).expect("create an output file");
    let launched = Launched {
        child: child(role_test_path, case),
        stderr: Stderr::Read,
        output,
        stdout: Lines::of(stdout),
    };
    holding(launched, process, None, Some(step))
}

/// The holder of `process`, whose output `launched` has and whose stdin is
/// `stdin`.
fn holding<P: Awaited<End = ExitStatus>>(
    launched: Launched,
    process: P,
    stdin: Option<ChildStdin>,
    step: Option<Duration>,
) -> Holder<P> {
    Holder {
        launched,
        process: Some(process),
        stdin,
        told: 0,
        step,
    }
}

/// A child of [`held`]. Dropping it, unless [`Holder::end`] or
/// [`Holder::kill`] has waited for the child, kills the child and waits for
/// its end within the step deadline; when that end is not seen, it fails
/// the leaf as [`Holder::kill`] does, unless the thread is already
/// panicking.
pub struct Holder<P: Awaited<End = ExitStatus> = Child> {
    launched: Launched,
    /// The child, until the last wait of the holder takes it.
    process: Option<P>,
    stdin: Option<ChildStdin>,
    /// The bytes that the child was told.
    told: usize,
    /// The step deadline that the leaf named, if it named one.
    step: Option<Duration>,
}

impl<P: Awaited<End = ExitStatus>> Holder<P> {
    /// The step deadline of its waits on the calling thread.
    fn step(&self) -> Duration {
        self.step
            .unwrap_or_else(|| Duration::from_millis(bound().0.step_ms))
    }

    /// The child for the last wait of the holder, which takes it, so that
    /// no later wait, that of its drop included, kills it or waits for it
    /// again; `None` once that wait has taken it.
    fn last_wait(&mut self) -> Option<P> {
        self.process.take()
    }

    /// Writes `line` and a line break to the stdin of the child. A child
    /// that has ended takes nothing, and that is not reported here: the
    /// leaf sees its end in the next read or wait.
    ///
    /// # Panics
    ///
    /// Before it writes, it fails the leaf as [`Holder::refuse`] does when
    /// `line` holds a line break, and when the bytes that the child is told,
    /// with their line breaks, would pass 4096.
    pub fn tell(&mut self, line: &str) {
        if line.contains('\n') {
            self.refuse(format!("is told {line:?}, which holds a line break"));
        }
        let told = self.told + line.len() + 1;
        if told > TOLD_BYTES {
            self.refuse(format!(
                "is told {told} bytes; a holder is told at most {TOLD_BYTES}"
            ));
        }
        self.told = told;
        if let Some(stdin) = &mut self.stdin {
            let _ = stdin.write_all(format!("{line}\n").as_bytes());
        }
    }

    /// The next line that the child sent, read as the step `step` within the
    /// step deadline. `Err` with `{child} {step}: the child ended with {end}
    /// without that line; its stderr: {lines:?}`, `{child}` and `end` as in
    /// [`fresh`], when its stdout ended without it and the end of the child
    /// is seen within what is left of the step deadline, and with `{child}
    /// {step}: no line within {limit:?}; its stderr: {lines:?}` otherwise.
    pub fn received(&mut self, step: &str) -> Result<String, String> {
        let limit = self.step();
        let process = self.process.as_mut().expect(HELD);
        let clock = &mut process.clock();
        let ended = loop {
            match self.launched.stdout.next(clock, limit) {
                Ok(line) => {
                    if let Some(sent) = line.strip_prefix(SENT) {
                        return Ok(sent.to_owned());
                    }
                }
                Err(RecvTimeoutError::Timeout) => break None,
                Err(RecvTimeoutError::Disconnected) => {
                    break seen_by(clock, limit, || process.ended().map(end));
                }
            }
        };
        Err(self.launched.refusal(&match ended {
            Some(end) => format!("{step}: the child ended with {end} without that line"),
            None => format!("{step}: no line within {limit:?}"),
        }))
    }

    /// A step of preparation: the next line that the child sent is `line`.
    ///
    /// # Panics
    ///
    /// It fails the leaf with the error of [`Holder::received`] for the step
    /// `sends {line:?}`, or as [`Holder::refuse`] does with `sends {line:?}:
    /// it sent {other:?}` when the line is another one.
    pub fn reach(&mut self, line: &str) {
        let step = format!("sends {line:?}");
        match self.received(&step) {
            Ok(sent) if sent == line => {}
            Ok(sent) => self.refuse(format!("{step}: it sent {sent:?}")),
            Err(why) => fail(why),
        }
    }

    /// Fails the leaf through `support::runtime::fail` with `{child} {why};
    /// its stderr: {lines:?}`, where `{child}` is as in [`fresh`].
    pub fn refuse(&self, why: String) -> ! {
        fail(self.launched.refusal(&why))
    }

    /// Closes the stdin of the child and waits for its end and for the end
    /// of its stdout, each within the step deadline; its exit code, `None`
    /// when a signal ended it.
    ///
    /// # Panics
    ///
    /// When it has not seen either end by then, it fails the leaf as
    /// [`fresh`] does for its limit, with the step deadline as the limit.
    pub fn end(mut self) -> Option<i32> {
        drop(self.stdin.take());
        let limit = self.step();
        let mut process = self.last_wait().expect(HELD);
        match self.launched.ended(limit, &mut process) {
            Ok((status, _)) => status.code(),
            Err(why) => fail(why),
        }
    }

    /// Kills the child and waits for its end within the step deadline; its
    /// exit code, `None` when a signal ended it.
    ///
    /// # Panics
    ///
    /// When it has not seen the end by then, it fails the leaf as
    /// [`Holder::refuse`] does, with the error of [`killed_within`].
    pub fn kill(mut self) -> Option<i32> {
        let limit = self.step();
        let mut process = self.last_wait().expect(HELD);
        match killed_within(limit, &mut process) {
            Ok(status) => status.code(),
            Err(step) => self.refuse(step),
        }
    }
}

impl<P: Awaited<End = ExitStatus>> Drop for Holder<P> {
    fn drop(&mut self) {
        let Some(mut process) = self.last_wait() else {
            return;
        };
        let limit = self.step();
        let killed = killed_within(limit, &mut process);
        if let Err(step) = killed
            && !thread::panicking()
        {
            self.refuse(step);
        }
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

/// The time that has passed since its `Instant`: the clock of each wait for
/// a child.
#[doc(hidden)]
pub struct Elapsed(Instant);

#[allow(
    clippy::disallowed_methods,
    reason = "the clock of the support of processes, which a stand-in of a specification replaces through Awaited::clock"
)]
impl Elapsed {
    fn started() -> Self {
        Self(Instant::now())
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the clock of the support of processes, which a stand-in of a specification replaces through Awaited::clock"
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
    /// The clock of one wait for it, from zero.
    type Clock: Clock;
    /// How it ended, once it has; `None` while it runs.
    fn ended(&mut self) -> Option<Self::End>;
    /// Tries to kill it.
    fn kill(&mut self);
    /// The clock of a new wait for it.
    fn clock(&self) -> Self::Clock;
}

impl Awaited for Child {
    type End = ExitStatus;
    type Clock = Elapsed;

    fn ended(&mut self) -> Option<ExitStatus> {
        self.try_wait().expect("wait for the child")
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
    }

    fn clock(&self) -> Elapsed {
        Elapsed::started()
    }
}

/// Waits on a clock of `process` for it to end within `limit` and gives its
/// end. When [`seen_by`] has not seen it end, tries to kill it, waits for
/// its end within `limit` again, from a deadline read before that attempt,
/// and gives the step of the refusal of [`fresh`]: `exits: no progress
/// within {limit:?}` when it has seen the end then, and that step followed
/// by `, and its end is not seen within {limit:?} of the attempt to kill
/// it` otherwise.
#[doc(hidden)]
pub fn awaited_within<P: Awaited>(limit: Duration, process: &mut P) -> Result<P::End, String> {
    let clock = &mut process.clock();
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

/// Tries to kill `process` and waits on a clock of it for its end within
/// `limit`, from a deadline read before that attempt; `Err` with `ends after
/// its kill: no progress within {limit:?}` when [`seen_by`] has not seen it.
#[doc(hidden)]
pub fn killed_within<P: Awaited>(limit: Duration, process: &mut P) -> Result<P::End, String> {
    let clock = &mut process.clock();
    let until = clock.now().saturating_add(limit);
    P::kill(process);
    seen_by(clock, until, || process.ended())
        .ok_or_else(|| format!("ends after its kill: no progress within {limit:?}"))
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

/// The name of the calling thread, which libtest gives the thread of a
/// test: the path of the test, for a leaf that plays its own case.
///
/// # Panics
///
/// On a thread without a name, it fails the leaf with `this_test is called
/// on a thread without a name`.
pub fn this_test() -> String {
    match thread::current().name() {
        Some(name) => name.to_owned(),
        None => fail("this_test is called on a thread without a name".to_owned()),
    }
}

/// The case of this process when it is a child of this module; `None` in
/// the parent.
pub fn case() -> Option<String> {
    std::env::var(CASE).ok()
}

/// In a child of [`held_in`]: the path that its parent gave it.
///
/// # Panics
///
/// In another process, it fails the leaf with `place is called in a process
/// that was given no place`.
pub fn place() -> PathBuf {
    std::env::var_os(PLACE).map_or_else(
        || fail("place is called in a process that was given no place".to_owned()),
        PathBuf::from,
    )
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

/// Sends `line`, in its `Display` form, to the parent, which reads it in
/// [`Ending::sent`] or with [`Holder::received`].
///
/// # Panics
///
/// When that form holds a line break.
pub fn sent(line: impl Display) {
    let text = line.to_string();
    assert!(
        !text.contains('\n'),
        "a sent line holds no line break: {text:?}"
    );
    print!("\n{SENT}{text}\n");
    std::io::stdout()
        .flush()
        .expect("flush the stdout of the child");
}

/// In a child of [`held`]: the next line that the parent told it, without
/// its line break; `None` once the parent closed its stdin, and at once in
/// a child of [`fresh`] or [`fresh_to_its_end`].
pub fn told() -> Option<String> {
    let mut line = String::new();
    let read = std::io::stdin()
        .read_line(&mut line)
        .expect("read the stdin of the child");
    (read > 0).then(|| line.strip_suffix('\n').unwrap_or(&line).to_owned())
}
