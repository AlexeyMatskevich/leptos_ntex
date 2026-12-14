//! A gate that holds a participant of a scenario at a step until the
//! specification lets it pass.

use std::{
    future::poll_fn,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    task::{Poll, Waker},
};

use super::runtime::{happened, no_progress, step_deadline, within};

/// A closed gate: the specification keeps the [`Gate`] and gives the
/// [`Pass`] to the participant.
pub fn gate() -> (Gate, Pass) {
    let shared = Arc::new(Shared::default());
    (Gate(Arc::clone(&shared)), Pass(shared))
}

/// The side of the participant.
pub struct Pass(Arc<Shared>);

/// The side of the specification. Dropping it opens the gate, so a leaf
/// that fails while it holds the gate does not leave the participant
/// waiting.
pub struct Gate(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    arrived: bool,
    open: bool,
    arrival: Option<Waker>,
    release: Option<Waker>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Pass {
    /// Announces the arrival of the participant, then waits until the gate
    /// opens.
    pub async fn through(self) {
        self.arrive();
        poll_fn(|cx| {
            let mut state = self.0.state();
            if state.open {
                Poll::Ready(())
            } else {
                state.release = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    /// [`Pass::through`] that blocks the calling thread while it waits.
    pub fn through_blocking(self) {
        self.arrive();
        let state = self.0.state();
        let _open = self
            .0
            .changed
            .wait_while(state, |state| !state.open)
            .unwrap_or_else(PoisonError::into_inner);
    }

    fn arrive(&self) {
        let arrival = {
            let mut state = self.0.state();
            state.arrived = true;
            state.arrival.take()
        };
        self.0.changed.notify_all();
        if let Some(arrival) = arrival {
            arrival.wake();
        }
    }
}

impl Gate {
    /// Awaits the arrival of the participant as the named step `step` of
    /// [`within`].
    ///
    /// # Panics
    ///
    /// As [`within`].
    pub async fn reached(&mut self, step: &'static str) {
        within(step, self.arrival()).await;
    }

    /// [`Gate::reached`] that returns the message of [`happened`] instead of
    /// failing the leaf.
    pub async fn arrived(&mut self, step: &'static str) -> Result<(), String> {
        happened(step, self.arrival()).await
    }

    fn arrival(&self) -> impl Future<Output = ()> + '_ {
        poll_fn(|cx| {
            let mut state = self.0.state();
            if state.arrived {
                Poll::Ready(())
            } else {
                state.arrival = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    /// [`Gate::reached`] that blocks the calling thread while it waits.
    ///
    /// # Panics
    ///
    /// It waits for the arrival on a condition variable with the step
    /// deadline of the calling thread as the timeout; when that wait times
    /// out, it fails with the message of [`within`].
    pub fn reached_blocking(&mut self, step: &'static str) {
        let deadline = step_deadline();
        let state = self.0.state();
        let (state, waited) = self
            .0
            .changed
            .wait_timeout_while(state, deadline, |state| !state.arrived)
            .unwrap_or_else(PoisonError::into_inner);
        drop(state);
        if waited.timed_out() {
            no_progress(step, deadline);
        }
    }

    /// Opens the gate: the participant passes.
    pub fn open(self) {}
}

impl Drop for Gate {
    fn drop(&mut self) {
        let release = {
            let mut state = self.0.state();
            state.open = true;
            state.release.take()
        };
        self.0.changed.notify_all();
        if let Some(release) = release {
            release.wake();
        }
    }
}
