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
//! lines and whose sent lines it reads one at a time. The stdout of a child
//! is a file, and so is its stderr unless the leaf refuses its writes; the
//! parent reads them on the thread that waits, and this module starts no
//! thread. A line of that stdout ends at `\n`: a carriage return is a
//! character of its line, and the bytes after the last `\n` are no line.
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
    io::{ErrorKind, Read, Write},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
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
/// The prefix of a line that the child sends.
const SENT: &str = "SENT ";
/// The bytes that a holder is told at most: a pipe holds that many before a
/// write to it waits for a read, on the platforms of the tests, so no write
/// to the stdin of a child blocks.
const TOLD_BYTES: usize = 4096;
/// The bytes of the stdout of a child that one look of [`received_within`]
/// reads at most.
const PORTION: usize = 8192;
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
    answer("fresh", limit, role_test_path, case).unwrap_or_else(|why| fail(why))
}

/// [`fresh`] for a leaf that expects `Ok`: once the child has started, what
/// [`fresh`] fails the leaf with is the `Err` of the answer.
///
/// # Panics
///
/// It fails the leaf as [`fresh`] does, with `answered` in place of
/// `fresh`, in a child, on a thread that [`fresh`] refuses and when the
/// child cannot be started.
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
    let (launched, mut process) =
        launched(entry, role_test_path, case, Stderr::Read, Stdio::null());
    let status = launched.awaited(limit, &mut process)?;
    reported(status, &launched.text("stdout"), launched.stderr_lines())
        .map_err(|why| format!("{} {why}", launched.child))
}

/// The report of a child that ended with `status` and wrote `stdout` and
/// `stderr_lines`, or the part of the refusal of [`fresh`] after `{child} `.
#[doc(hidden)]
pub fn reported(
    status: ExitStatus,
    stdout: &str,
    stderr_lines: Vec<String>,
) -> Result<Report, String> {
    let lines = lines_of(stdout);
    let observations: Vec<&str> = lines
        .iter()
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

/// Re-executes this test binary as a child that plays `case` in the test
/// `role_test_path`, with `stderr` as its stderr, waits until it exits
/// within the run limit, as [`fresh`] does, and returns how it ended,
/// whatever its status.
///
/// # Panics
///
/// It fails the leaf as [`fresh`] does, naming `fresh_to_its_end` where
/// [`fresh`] names itself: in a child, on a thread that [`fresh`] refuses,
/// when the child cannot be started, when it has not seen the child exit
/// within the limit, and when the child reported more than one
/// observation.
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
    let (launched, mut process) = launched(
        "fresh_to_its_end",
        role_test_path,
        case,
        stderr,
        Stdio::null(),
    );
    let status = launched
        .awaited(limit, &mut process)
        .unwrap_or_else(|why| fail(why));
    match ending(status, &launched.text("stdout"), launched.stderr_lines()) {
        Ok(ending) => ending,
        Err(why) => fail(format!("{} {why}", launched.child)),
    }
}

/// How a child that ended with `status` and wrote `stdout` and
/// `stderr_lines` ended, or the part of the refusal of
/// [`fresh_to_its_end`] after `{child} `.
#[doc(hidden)]
pub fn ending(
    status: ExitStatus,
    stdout: &str,
    stderr_lines: Vec<String>,
) -> Result<Ending, String> {
    let mut observations = after(stdout, OBSERVED);
    if observations.len() > 1 {
        return Err(format!(
            "reported {} observations; a case reports one",
            observations.len()
        ));
    }
    Ok(Ending {
        exit_code: status.code(),
        observation: observations.pop(),
        sent: after(stdout, SENT),
        stderr_lines,
    })
}

/// The rest of each line of `text` that begins with `prefix`.
fn after(text: &str, prefix: &str) -> Vec<String> {
    lines_of(text)
        .into_iter()
        .filter_map(|line| Some(line.strip_prefix(prefix)?.to_owned()))
        .collect()
}

/// The lines of `stdout`, each as [`line_cut_from`] cuts it.
fn lines_of(stdout: &str) -> Vec<String> {
    let mut unread = stdout.as_bytes().to_vec();
    std::iter::from_fn(|| line_cut_from(&mut unread)).collect()
}

/// Cuts the first line off `unread`: the bytes before its first `\n`, with
/// each sequence that is not UTF-8 replaced by U+FFFD; they leave `unread`
/// with that `\n`. `None` when `unread` holds no `\n`.
fn line_cut_from(unread: &mut Vec<u8>) -> Option<String> {
    let at = unread.iter().position(|&byte| byte == b'\n')?;
    let line: Vec<u8> = unread.drain(..=at).collect();
    Some(String::from_utf8_lossy(&line[..at]).into_owned())
}

/// `status {code}` for a status with a code, and the `Display` form of
/// `status` otherwise.
fn end(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("status {code}"),
        None => status.to_string(),
    }
}

/// The files of the output of a started child.
struct Launched {
    /// `the child that plays {case:?} in {role_test_path}`.
    child: String,
    stderr: Stderr,
    output: TempRoot,
}

/// Starts a child that plays `case` in the test `role_test_path` for the
/// function `entry` of this module, with `stderr` and `stdin`, after the
/// checks of the thread that calls it; the files of its output and its
/// process.
fn launched(
    entry: &str,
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
    let process = match started(role_test_path, case, stdin, file("stdout"), errors) {
        Ok(process) => process,
        Err(error) => fail(format!("{child} did not start: {error}")),
    };
    (
        Launched {
            child,
            stderr,
            output,
        },
        process,
    )
}

/// `the child that plays {case:?} in {role_test_path}`.
fn child(role_test_path: &str, case: &str) -> String {
    format!("the child that plays {case:?} in {role_test_path}")
}

/// Starts the test `role_test_path` of this binary with `case`.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place where a test binary starts itself again"
)]
fn started(
    role_test_path: &str,
    case: &str,
    stdin: Stdio,
    stdout: File,
    stderr: Stdio,
) -> std::io::Result<Child> {
    std::env::current_exe().and_then(|binary| {
        Command::new(binary)
            .args([
                "--exact",
                "--nocapture",
                "--test-threads=1",
                "--",
                role_test_path,
            ])
            .env(CASE, case)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
    })
}

impl Launched {
    /// The output file `name`, with each sequence of bytes that is not
    /// UTF-8 replaced by U+FFFD.
    fn text(&self, name: &str) -> String {
        let bytes = std::fs::read(self.output.join(name)).expect("read an output file");
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The lines of the stderr of the child; none under [`Stderr::Refused`].
    fn stderr_lines(&self) -> Vec<String> {
        match self.stderr {
            Stderr::Read => self.text("stderr").lines().map(str::to_owned).collect(),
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

    /// Fails the leaf with [`Launched::refusal`] of `why`.
    fn refuse(&self, why: &str) -> ! {
        fail(self.refusal(why))
    }

    /// The end of `process`, the child, within `limit`, as
    /// [`awaited_within`] waits; `Err` with [`Launched::refusal`] of the
    /// step of its error.
    fn awaited<P: Awaited<End = ExitStatus>>(
        &self,
        limit: Duration,
        process: &mut P,
    ) -> Result<ExitStatus, String> {
        awaited_within(&mut Elapsed::started(), limit, process).map_err(|step| self.refusal(&step))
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
/// It fails the leaf as [`fresh`] does, with `held` in place of `fresh`,
/// on a thread that [`fresh`] refuses and when the child cannot be started.
pub fn held(role_test_path: &str, case: &str) -> Holder {
    holder(None, role_test_path, case)
}

/// [`held`] with `step` instead of the step deadline, for a specification
/// that names the deadline itself.
#[doc(hidden)]
pub fn held_within(step: Duration, role_test_path: &str, case: &str) -> Holder {
    holder(Some(step), role_test_path, case)
}

fn holder(step: Option<Duration>, role_test_path: &str, case: &str) -> Holder {
    let (launched, mut process) =
        launched("held", role_test_path, case, Stderr::Read, Stdio::piped());
    let stdin = process.stdin.take();
    holding(launched, process, stdin, step)
}

/// A [`Holder`] of `process` in place of a started child, with `step` as its
/// step deadline and empty output files, for a specification of the holder.
#[doc(hidden)]
pub fn holder_of<P: Awaited<End = ExitStatus>>(
    process: P,
    step: Duration,
    role_test_path: &str,
    case: &str,
) -> Holder<P> {
    let output = TempRoot::new("child");
    for name in ["stdout", "stderr"] {
        File::create(output.join(name)).expect("create an output file");
    }
    let launched = Launched {
        child: child(role_test_path, case),
        stderr: Stderr::Read,
        output,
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
    let stdout = File::open(launched.output.join("stdout")).expect("open an output file");
    Holder {
        launched,
        process: Some(process),
        stdin,
        stdout: Stdout::of(stdout),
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
    stdout: Stdout<File>,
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

    /// The next line that the child sent, read as the step `step` as
    /// [`received_within`] reads it, within the step deadline.
    pub fn received(&mut self, step: &str) -> Result<String, String> {
        let limit = self.step();
        let process = self.process.as_mut().expect(HELD);
        received_within(
            &mut Elapsed::started(),
            limit,
            &mut self.stdout,
            process,
            step,
        )
    }

    /// A step of preparation: the next line that the child sent is `line`.
    ///
    /// # Panics
    ///
    /// It fails the leaf as [`Holder::refuse`] does, with the error of
    /// [`Holder::received`] for the step `sends {line:?}`, or with `sends
    /// {line:?}: it sent {other:?}` when the line is another one.
    pub fn reach(&mut self, line: &str) {
        let step = format!("sends {line:?}");
        match self.received(&step) {
            Ok(sent) if sent == line => {}
            Ok(sent) => self.refuse(format!("{step}: it sent {sent:?}")),
            Err(why) => self.refuse(why),
        }
    }

    /// Fails the leaf through `support::runtime::fail` with `{child} {why};
    /// its stderr: {lines:?}`, where `{child}` is as in [`fresh`].
    pub fn refuse(&self, why: String) -> ! {
        self.launched.refuse(&why)
    }

    /// Closes the stdin of the child and waits for its end within the step
    /// deadline; its exit code, `None` when a signal ended it.
    ///
    /// # Panics
    ///
    /// When it has not seen the end by then, it fails the leaf as [`fresh`]
    /// does for its limit, with the step deadline as the limit.
    pub fn end(mut self) -> Option<i32> {
        drop(self.stdin.take());
        let limit = self.step();
        let mut process = self.last_wait().expect(HELD);
        match self.launched.awaited(limit, &mut process) {
            Ok(status) => status.code(),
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
        match killed_within(&mut Elapsed::started(), limit, &mut process) {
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
        let killed = killed_within(&mut Elapsed::started(), limit, &mut process);
        if let Err(step) = killed
            && !thread::panicking()
        {
            self.refuse(step);
        }
    }
}

/// The stdout of a child, as [`received_within`] reads it.
#[doc(hidden)]
pub struct Stdout<R> {
    source: R,
    /// The bytes read after the last line that a look cut.
    unread: Vec<u8>,
}

/// What one read of a portion of a [`Stdout`] found.
enum Portion {
    /// Bytes, now with those read before.
    Read,
    /// The end of the source: no bytes are there by now.
    AtTheEnd,
    /// Nothing, as the read was interrupted.
    Interrupted,
}

impl<R: Read> Stdout<R> {
    /// The stdout read from `source`, of which nothing is read yet.
    pub fn of(source: R) -> Self {
        Self {
            source,
            unread: Vec::new(),
        }
    }

    /// One look of [`received_within`] for a line that `process` sent as
    /// the step `step`.
    fn look<P: Awaited<End = ExitStatus>>(
        &mut self,
        process: &mut P,
        step: &str,
    ) -> Option<Result<String, String>> {
        if let Some(line) = self.next_sent() {
            return Some(Ok(line));
        }
        let ended = process.ended();
        let portion = self.portion();
        if let Some(line) = self.next_sent() {
            return Some(Ok(line));
        }
        match (portion, ended) {
            (Portion::AtTheEnd, Some(status)) => Some(Err(format!(
                "{step}: the child ended with {} without that line",
                end(status)
            ))),
            _ => None,
        }
    }

    /// The rest of the next line among those read that begins with
    /// `SENT `; the lines before it are dropped.
    fn next_sent(&mut self) -> Option<String> {
        while let Some(line) = line_cut_from(&mut self.unread) {
            if let Some(text) = line.strip_prefix(SENT) {
                return Some(text.to_owned());
            }
        }
        None
    }

    /// Reads at most [`PORTION`] bytes with one read of the source.
    fn portion(&mut self) -> Portion {
        let mut portion = [0; PORTION];
        match self.source.read(&mut portion) {
            Ok(0) => Portion::AtTheEnd,
            Ok(read) => {
                self.unread.extend_from_slice(&portion[..read]);
                Portion::Read
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => Portion::Interrupted,
            Err(error) => panic!("read an output file: {error}"),
        }
    }
}

/// The next line that `process` sent to `stdout`, read as the step `step`
/// within `limit` on `clock`, as [`seen_by`] looks: each look takes the
/// lines read before it, then sees whether `process` has ended, then reads
/// at most 8192 bytes with one read and takes the lines they complete.
/// `Err` with `{step}: no line within {limit:?}` when none is seen by then,
/// and with `{step}: the child ended with {end} without that line`, `end`
/// as in [`fresh`], when a look that saw `process` ended reads the end of
/// `stdout` without that line.
#[doc(hidden)]
pub fn received_within<R: Read, P: Awaited<End = ExitStatus>>(
    clock: &mut impl Clock,
    limit: Duration,
    stdout: &mut Stdout<R>,
    process: &mut P,
    step: &str,
) -> Result<String, String> {
    let deadline = clock.now().saturating_add(limit);
    seen_by(clock, deadline, || stdout.look(process, step))
        .unwrap_or_else(|| Err(format!("{step}: no line within {limit:?}")))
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

/// Tries to kill `process` and waits on `clock` for its end within `limit`,
/// from a deadline read before that attempt; `Err` with `ends after its
/// kill: no progress within {limit:?}` when [`seen_by`] has not seen it.
#[doc(hidden)]
pub fn killed_within<P: Awaited>(
    clock: &mut impl Clock,
    limit: Duration,
    process: &mut P,
) -> Result<P::End, String> {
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
