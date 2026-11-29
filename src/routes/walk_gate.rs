//! The gate between the route walks of `generate_route_list*` and the
//! application code that the adapter runs through [`app_run`].
//!
//! A gate belongs to one thread and holds its mark, which
//! [`GateState::running`] defines, and how many walks hold it. [`GATES`]
//! holds the registered gates; the rustdoc of [`app_run`] says when a
//! thread registers its gate.
//! [`exclusive`] holds [`GATES`] and the gates in it for the time of a walk,
//! except where its rustdoc says that it runs the walk directly; an
//! [`app_run`] changes only the gate of its own thread.

use std::cell::{Cell, OnceCell};
use std::marker::PhantomData;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

/// The gate of one thread.
#[derive(Default)]
struct ThreadGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    /// The mark of the gate. The outermost [`AppRun`] of the thread outside
    /// a walk sets it once no walk holds the gate, and clears it as it
    /// drops; [`exclusive`] clears it for the time of a walk that the thread
    /// starts inside that run, and after the walk sets it again once no walk
    /// holds the gate.
    running: bool,
    /// The walks that hold this gate.
    walkers: usize,
}

impl ThreadGate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits on `state` while `blocked` holds.
    fn wait_while<'a>(
        &self,
        state: MutexGuard<'a, GateState>,
        blocked: impl FnMut(&mut GateState) -> bool,
    ) -> MutexGuard<'a, GateState> {
        self.changed
            .wait_while(state, blocked)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The registered gates; the rustdoc of [`app_run`] says when a thread
/// registers its gate. [`exclusive`] holds this lock for the time of each
/// walk that it does not run directly, so such walks run one at a time and
/// no thread registers its gate meanwhile.
static GATES: Mutex<Vec<Weak<ThreadGate>>> = Mutex::new(Vec::new());

/// What this module keeps for the thread that runs it.
struct Local {
    /// The gate of the thread, registered in [`GATES`] at its first use.
    gate: OnceCell<Arc<ThreadGate>>,
    /// The [`AppRun`]s alive on the thread.
    app_depth: Cell<usize>,
    /// Whether a walk of [`exclusive`] runs on the thread.
    walking: Cell<bool>,
}

thread_local! {
    static LOCAL: Local = const {
        Local {
            gate: OnceCell::new(),
            app_depth: Cell::new(0),
            walking: Cell::new(false),
        }
    };
}

impl Local {
    /// The gate of the thread; registers it first when the thread has none,
    /// waiting while a walk holds [`GATES`].
    fn gate(&self) -> &Arc<ThreadGate> {
        self.gate.get_or_init(|| {
            let gate = Arc::new(ThreadGate::default());
            let mut gates = lock_gates();
            gates.retain(|gate| gate.strong_count() > 0);
            gates.push(Arc::downgrade(&gate));
            gate
        })
    }
}

/// Takes [`GATES`], waiting while a walk holds it.
fn lock_gates() -> MutexGuard<'static, Vec<Weak<ThreadGate>>> {
    match GATES.try_lock() {
        Ok(gates) => gates,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            #[cfg(test)]
            waits::waiting();
            GATES.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }
}

/// Held for one synchronous run of application code; see [`app_run`].
pub(crate) struct AppRun {
    /// This run set the mark of the gate of its thread.
    outermost: bool,
    /// This run is counted in the depth of its thread.
    counted: bool,
    _not_send: PhantomData<*const ()>,
}

/// Sets the mark of the gate of the thread, as [`GateState::running`]
/// says, until the result drops.
///
/// The outermost run on a thread outside a walk registers the gate of the
/// thread when it has none, which waits while a walk runs, waits while a
/// walk holds that gate, and then sets the mark. A run inside another run
/// on the same thread, or inside a walk on it, only counts its depth. On a
/// thread whose thread-local storage is gone, the result does nothing.
pub(crate) fn app_run() -> AppRun {
    let entered = LOCAL.try_with(|local| {
        let depth = local.app_depth.get();
        local.app_depth.set(depth + 1);
        if depth > 0 || local.walking.get() {
            return false;
        }
        let gate = local.gate();
        let mut state = gate.state();
        if state.walkers > 0 {
            #[cfg(test)]
            waits::waiting();
            state = gate.wait_while(state, |state| state.walkers > 0);
        }
        state.running = true;
        true
    });
    AppRun {
        outermost: entered == Ok(true),
        counted: entered.is_ok(),
        _not_send: PhantomData,
    }
}

impl Drop for AppRun {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let _ = LOCAL.try_with(|local| {
            local.app_depth.set(local.app_depth.get() - 1);
            if self.outermost
                && let Some(gate) = local.gate.get()
            {
                gate.state().running = false;
                gate.changed.notify_all();
            }
        });
    }
}

/// Runs `walk`, a route walk, and returns its output.
///
/// A walk inside a walk on the same thread runs `walk` directly, and so
/// does a thread whose thread-local storage is gone. Otherwise it waits
/// until it holds [`GATES`] and until the mark of no gate in it is set;
/// until `walk` returns or unwinds, the runs of [`app_run`] that would set
/// a mark wait. When the calling thread is inside an [`app_run`], the walk
/// clears the mark of the gate of the thread before it waits, and after
/// `walk` sets it again once no walk holds that gate.
pub(crate) fn exclusive<R>(walk: impl FnOnce() -> R) -> R {
    let own = LOCAL.try_with(|local| {
        if local.walking.get() {
            None
        } else {
            Some((local.app_depth.get() > 0).then(|| local.gate().clone()))
        }
    });
    let Ok(Some(own)) = own else {
        return walk();
    };
    let _held = Held::take(own);
    walk()
}

/// The gates that a walk holds, released when it drops, also on unwind.
struct Held {
    /// The gate of the calling thread when the walk started inside an
    /// [`app_run`] on it.
    own: Option<Arc<ThreadGate>>,
    gates: Vec<Arc<ThreadGate>>,
    registry: Option<MutexGuard<'static, Vec<Weak<ThreadGate>>>>,
}

impl Held {
    fn take(own: Option<Arc<ThreadGate>>) -> Self {
        if let Some(own) = &own {
            own.state().running = false;
            own.changed.notify_all();
        }
        LOCAL.with(|local| local.walking.set(true));
        let mut held = Self {
            own,
            gates: Vec::new(),
            registry: None,
        };
        let registry = lock_gates();
        held.gates = registry.iter().filter_map(Weak::upgrade).collect();
        held.registry = Some(registry);
        for gate in &held.gates {
            let mut state = gate.state();
            state.walkers += 1;
            if state.running {
                #[cfg(test)]
                waits::waiting();
                #[cfg(test)]
                waits::waiting_for(gate);
                state = gate.wait_while(state, |state| state.running);
            }
            drop(state);
        }
        held
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for gate in &self.gates {
            gate.state().walkers -= 1;
            gate.changed.notify_all();
        }
        drop(self.registry.take());
        let _ = LOCAL.try_with(|local| local.walking.set(false));
        if let Some(own) = &self.own {
            own.wait_while(own.state(), |state| state.walkers > 0)
                .running = true;
        }
    }
}

/// The waits of threads at the gate, for the specifications of the crate.
#[cfg(test)]
pub(crate) mod waits {
    use std::sync::{Arc, Mutex, Weak};
    use std::thread::ThreadId;

    type Call = Box<dyn FnOnce() + Send>;

    /// The calls to make when a thread first waits at the gate.
    static WATCHED: Mutex<Vec<(ThreadId, Call)>> = Mutex::new(Vec::new());

    /// The calling thread is about to wait at the gate: the calls that
    /// [`on_wait`] registered for it are made.
    pub(super) fn waiting() {
        let me = std::thread::current().id();
        let calls: Vec<Call> = {
            let mut watched = WATCHED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (mine, others) = std::mem::take(&mut *watched)
                .into_iter()
                .partition(|(thread, _)| *thread == me);
            *watched = others;
            mine.into_iter().map(|(_, call)| call).collect()
        };
        for call in calls {
            call();
        }
    }

    /// Makes `call` once, when `thread` next waits at the gate: in
    /// [`super::app_run`] for a walk that holds the gate of `thread` or for
    /// [`super::GATES`], and in [`super::exclusive`] for [`super::GATES`] or
    /// for a gate whose mark is set.
    pub(crate) fn on_wait(thread: ThreadId, call: impl FnOnce() + Send + 'static) {
        WATCHED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((thread, Box::new(call)));
    }

    /// The calls to make when a walk first waits for the mark of a gate to
    /// clear, each with that gate.
    static HELD_UP: Mutex<Vec<(Weak<super::ThreadGate>, Call)>> = Mutex::new(Vec::new());

    /// A walk is about to wait in [`super::exclusive`] for the mark of `gate`
    /// to clear: the calls that [`on_walk_waiting_for_this_thread`]
    /// registered for that gate are made.
    pub(super) fn waiting_for(gate: &Arc<super::ThreadGate>) {
        let calls: Vec<Call> = {
            let mut held_up = HELD_UP
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (mine, others) = std::mem::take(&mut *held_up)
                .into_iter()
                .filter(|(watched, _)| watched.strong_count() > 0)
                .partition(|(watched, _)| std::ptr::eq(watched.as_ptr(), Arc::as_ptr(gate)));
            *held_up = others;
            mine.into_iter().map(|(_, call)| call).collect()
        };
        for call in calls {
            call();
        }
    }

    /// Makes `call` once, when a walk waits in [`super::exclusive`] for the
    /// mark of the gate of the calling thread to clear: at once when one
    /// already does, and otherwise when one next does.
    pub(crate) fn on_walk_waiting_for_this_thread(call: impl FnOnce() + Send + 'static) {
        let gate = super::LOCAL.with(|local| local.gate().clone());
        // A mark is set only while no walk holds the gate, so a walk that
        // holds it while it is set waits for it. The state is locked before
        // `HELD_UP`, as a walk locks them.
        let state = gate.state();
        if state.running && state.walkers > 0 {
            drop(state);
            call();
            return;
        }
        HELD_UP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((Arc::downgrade(&gate), Box::new(call)));
        drop(state);
    }
}
