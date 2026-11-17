//! Blocking work of a leaf, bounded by the step deadline, and an attempt
//! made while a holder is alive, observed through the events of the attempt
//! rather than through a clock.

use std::{panic, sync::mpsc, thread};

use super::{
    gate::{Pass, gate},
    runtime::{bound, received, start},
};

/// Runs `work` on a new thread of `runtime::start` and returns its value.
///
/// # Panics
///
/// A panic of `work` resumes here with its payload. Work that has not
/// returned within the step deadline of the calling thread fails the leaf
/// with `{step}: no progress within {deadline:?}`, and its thread is left
/// behind.
pub fn bounded<T: Send + 'static>(
    step: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (sender, outcome) = mpsc::channel();
    start(bound(), work, move |outcome| {
        let _ = sender.send(outcome);
    });
    match received(step, &outcome) {
        Ok(value) => value,
        Err(payload) => panic::resume_unwind(payload),
    }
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

/// What the thread of an attempt tells the leaf, in this order.
enum Event<T> {
    /// The attempt found its lock held.
    Found,
    /// The attempt returned, or panicked with this payload.
    Returned(thread::Result<T>),
}

/// The side of the attempt, consumed by its one announcement.
pub struct Contention {
    announce: Box<dyn FnOnce() + Send>,
    pass: Pass,
}

impl Contention {
    /// Announces that the attempt found its lock held, and returns once the
    /// holder is dropped.
    pub fn found(self) {
        (self.announce)();
        self.pass.through_blocking();
    }
}

/// Runs `attempt` on a new thread of `runtime::start` while `held` is alive.
/// When the attempt returns first, `held` is dropped after it. When the
/// attempt calls [`Contention::found`] first, `held` is dropped, then the
/// attempt goes on.
///
/// `held` is dropped on the calling thread, because the holder of a lock
/// releases it on the thread that took it, and that drop is not bounded: a
/// holder whose release can block bounds it itself.
///
/// # Panics
///
/// A panic of the attempt, before or after the release, resumes here with
/// its payload. An attempt that neither returns nor announces within the
/// step deadline of the calling thread fails the leaf with
/// `the attempt returns or finds its lock held: no progress within
/// {deadline:?}`; one that does not return after the release, with
/// `the attempt returns after the release: no progress within
/// {deadline:?}`.
pub fn attempt_while_held<H, T: Send + 'static>(
    held: H,
    attempt: impl FnOnce(Contention) -> T + Send + 'static,
) -> (Attempt, T) {
    let (events, event) = mpsc::channel();
    let (release, pass) = gate();
    let found = events.clone();
    let contention = Contention {
        announce: Box::new(move || {
            let _ = found.send(Event::Found);
        }),
        pass,
    };
    start(
        bound(),
        move || attempt(contention),
        move |outcome| {
            let _ = events.send(Event::Returned(outcome));
        },
    );
    match received("the attempt returns or finds its lock held", &event) {
        Event::Returned(outcome) => (Attempt::Completed, value(outcome)),
        Event::Found => {
            drop(held);
            release.open();
            match received("the attempt returns after the release", &event) {
                Event::Returned(outcome) => (Attempt::WaitedForRelease, value(outcome)),
                Event::Found => unreachable!("an attempt announces once"),
            }
        }
    }
}

/// The value of an attempt that returned; the panic of one that panicked,
/// resumed with its payload.
fn value<T>(outcome: thread::Result<T>) -> T {
    outcome.unwrap_or_else(|payload| panic::resume_unwind(payload))
}
