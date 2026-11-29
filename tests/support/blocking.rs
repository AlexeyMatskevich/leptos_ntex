//! Blocking work of a leaf, bounded by the step deadline, and an attempt
//! made while holders are alive, observed through the events of the attempt
//! rather than through a clock.

use std::{panic, sync::mpsc, thread};

use super::{
    gate::{Gate, Pass, gate},
    runtime::{awaited, bound, fail, received, start},
};

/// Runs `work` on a new thread of `runtime::start` and returns its value,
/// or `Err` with `{step}: no progress within {deadline:?}` when it has not
/// returned within the step deadline of the calling thread; its thread is
/// then left behind.
///
/// # Panics
///
/// A panic of `work` resumes here with its payload.
pub fn answered<T: Send + 'static>(
    step: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (sender, outcome) = mpsc::channel();
    start(bound(), work, move |outcome| {
        let _ = sender.send(outcome);
    });
    match awaited(step, &outcome)? {
        Ok(value) => Ok(value),
        Err(payload) => panic::resume_unwind(payload),
    }
}

/// [`answered`] that fails the leaf with the message of its `Err`.
///
/// # Panics
///
/// As [`answered`], and when `work` has not returned within the step
/// deadline.
pub fn bounded<T: Send + 'static>(
    step: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    answered(step, work).unwrap_or_else(|message| fail(message))
}

/// How an attempt made while a holder was alive ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Attempt {
    /// It returned while the holder was alive.
    Completed,
    /// It announced that it found its lock held, went on once the holder was
    /// dropped, and returned.
    WaitedForRelease,
}

/// What the thread of an attempt tells the leaf.
enum Event<T> {
    /// The attempt found the lock of the holder at this position held.
    Found(usize),
    /// The attempt returned, or panicked with this payload.
    Returned(thread::Result<T>),
}

/// The side of the attempt for one holder, consumed by its one
/// announcement.
pub struct Contention {
    announce: Box<dyn FnOnce() + Send>,
    pass: Pass,
}

impl Contention {
    /// Announces that the attempt found the lock of its holder held, and
    /// returns once that holder is dropped.
    pub fn found(self) {
        (self.announce)();
        self.pass.through_blocking();
    }
}

/// [`attempt_while_each_held`] with the one holder `held`:
/// [`Attempt::Completed`] when the attempt returns without calling
/// [`Contention::found`], and [`Attempt::WaitedForRelease`] when it calls it.
///
/// # Panics
///
/// As [`attempt_while_each_held`].
pub fn attempt_while_held<H, T: Send + 'static>(
    held: H,
    attempt: impl FnOnce(Contention) -> T + Send + 'static,
) -> (Attempt, T) {
    let (announced, value) =
        attempt_while_each_held([held], move |[contention]| attempt(contention));
    let attempt = if announced.is_empty() {
        Attempt::Completed
    } else {
        Attempt::WaitedForRelease
    };
    (attempt, value)
}

/// Runs `attempt` on a new thread of `runtime::start` while each holder of
/// `held` is alive, and gives it one [`Contention`] per holder, at the
/// position of its holder. When the attempt calls [`Contention::found`],
/// the holder at that position is dropped, then the attempt goes on; the
/// other holders stay alive. Returns the positions that the attempt
/// announced, in the order of its announcements, and its value; the holders
/// still alive are dropped after it returns.
///
/// The holders are dropped on the calling thread, because the holder of a
/// lock releases it on the thread that took it, and that drop is not
/// bounded: a holder whose release can block bounds it itself.
///
/// # Panics
///
/// A panic of the attempt, before or after a release, resumes here with
/// its payload. An attempt that neither returns nor announces within the
/// step deadline of the calling thread fails the leaf with
/// `the attempt returns or finds its lock held: no progress within
/// {deadline:?}`; after a release, with `the attempt returns after the
/// release: no progress within {deadline:?}`.
pub fn attempt_while_each_held<const N: usize, H, T: Send + 'static>(
    held: [H; N],
    attempt: impl FnOnce([Contention; N]) -> T + Send + 'static,
) -> (Vec<usize>, T) {
    let mut held = held.map(Some);
    let (events, event) = mpsc::channel();
    let mut releases: [Option<Gate>; N] = std::array::from_fn(|_| None);
    let contentions = std::array::from_fn(|holder| {
        let (release, pass) = gate();
        releases[holder] = Some(release);
        let found = events.clone();
        Contention {
            announce: Box::new(move || {
                let _ = found.send(Event::Found(holder));
            }),
            pass,
        }
    });
    start(
        bound(),
        move || attempt(contentions),
        move |outcome| {
            let _ = events.send(Event::Returned(outcome));
        },
    );
    let mut announced = Vec::new();
    loop {
        let step = if announced.is_empty() {
            "the attempt returns or finds its lock held"
        } else {
            "the attempt returns after the release"
        };
        match received(step, &event) {
            Event::Returned(outcome) => return (announced, value(outcome)),
            Event::Found(holder) => {
                drop(held[holder].take());
                releases[holder] = None;
                announced.push(holder);
            }
        }
    }
}

/// The value of an attempt that returned; the panic of one that panicked,
/// resumed with its payload.
fn value<T>(outcome: thread::Result<T>) -> T {
    outcome.unwrap_or_else(|payload| panic::resume_unwind(payload))
}
