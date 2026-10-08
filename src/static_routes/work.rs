//! The state of one static work and the registry of the open works of a
//! runtime.
//!
//! Lock order: the registry of a [`StaticRuntime`], then the state of one
//! work, then a permit pool. A transition runs under the state lock and
//! leaves what it cannot do there to an [`Outbox`]; [`StaticWork::flush`]
//! runs it after the lock is released and never while the registry lock is
//! held. The application callbacks a work holds leave it by value or are
//! destroyed after these locks are released.
//!
//! The waiting unit of each caller lives in the caller's record, the stream
//! units of a work in [`Streams`], and the render slot of a work and its
//! place in the queue for one in its open state, so a transition that
//! removes the record or ends the work returns them.
//!
//! A work belongs to the request scope that
//! [`crate::request::executor_scope`] finds on the thread it was registered
//! on, and that scope closing ends it. Only that thread ends a work: callers
//! on other threads enter it through [`StaticWork::visit`], which cannot end
//! it, so [`WhileOpen`] sees the end of a work before the next poll of its
//! task.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::wildcard_enum_match_arm
)]

use futures::{channel::oneshot, task::AtomicWaker};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    task::{Context, Poll},
};

use super::policy::{Taken, Ticket};
use super::{
    Permit, RenderTemplate, StaticPolicyError, StaticResult, StaticRoutePolicy, StaticRuntime,
    StaticWorkKey,
};
use crate::request::{RequestAccessError, ScopeBound, ScopeId};

/// The open works of one runtime.
#[derive(Debug, Default)]
pub(super) struct Registry {
    /// Each open work under every spelling it publishes under.
    by_key: HashMap<PathBuf, Weak<StaticWork>>,
    /// The open works of each request scope that owns one.
    by_owner: HashMap<ScopeId, Vec<Weak<StaticWork>>>,
}

/// The parts of a work that hold application values. Only this module can
/// destroy them, and it never does so in place: they leave by value or
/// through the outbox.
mod held {
    use super::{Demand, Ended, Outbox, Streams, Turn};
    use crate::static_routes::{Permit, RenderTemplate, StaticPolicyError, StaticResult};
    use futures::channel::oneshot;

    /// A value whose destructor runs application code.
    pub(super) struct Held<T>(Option<T>);

    impl<T> Held<T> {
        /// Stores `value`; an earlier occupant leaves through `out`.
        pub(super) fn put(&mut self, value: T, out: &mut Vec<T>) {
            out.extend(self.0.replace(value));
        }
        pub(super) fn take(&mut self) -> Option<T> {
            self.0.take()
        }
        /// Moves the value, if any, to `out`.
        pub(super) fn withdraw(&mut self, out: &mut Vec<T>) {
            out.extend(self.0.take());
        }
        #[cfg(test)]
        pub(super) fn is_held(&self) -> bool {
            self.0.is_some()
        }
    }

    /// An admitted caller: the sender of its result, what it asked for, and
    /// the waiting unit the policy of its work counts it with.
    struct Caller {
        id: u64,
        demand: Demand,
        result: oneshot::Sender<StaticResult>,
        _waiting: Option<Permit>,
    }

    /// The admitted callers of a work. `deliver` and `refuse_requests` move
    /// each sender they reach out with one result, so a caller receives at
    /// most one result. A caller's
    /// waiting unit returns when its record leaves: when the work hands it
    /// its result, when it leaves, or when the work ends.
    pub(super) struct Callers {
        next: u64,
        waiting: Vec<Caller>,
    }

    impl Callers {
        pub(super) fn admit(
            &mut self,
            demand: Demand,
            waiting: Option<Permit>,
        ) -> (u64, oneshot::Receiver<StaticResult>) {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            let (result, receiver) = oneshot::channel();
            self.waiting.push(Caller {
                id,
                demand,
                result,
                _waiting: waiting,
            });
            (id, receiver)
        }
        /// Withdraws the caller `id`; false when it no longer waits.
        pub(super) fn remove(&mut self, id: u64) -> bool {
            let waiting = self.waiting.len();
            self.waiting.retain(|caller| caller.id != id);
            self.waiting.len() != waiting
        }
        /// Hands `result` to every waiting caller through `out`.
        pub(super) fn deliver(&mut self, result: &StaticResult, out: &mut Outbox) {
            out.deliveries.extend(
                self.waiting
                    .drain(..)
                    .map(|caller| (caller.result, result.clone())),
            );
        }
        /// Hands `refusal` to every waiting [`Demand::Request`] caller
        /// through `out`; the [`Demand::Startup`] callers keep waiting.
        pub(super) fn refuse_requests(&mut self, refusal: &StaticPolicyError, out: &mut Outbox) {
            let (requests, startup) = std::mem::take(&mut self.waiting)
                .into_iter()
                .partition::<Vec<_>, _>(|caller| caller.demand == Demand::Request);
            self.waiting = startup;
            out.deliveries.extend(
                requests
                    .into_iter()
                    .map(|caller| (caller.result, Err(refusal.clone()))),
            );
        }
        /// Whether a [`Demand::Startup`] caller waits.
        pub(super) fn startup_waits(&self) -> bool {
            self.waiting
                .iter()
                .any(|caller| caller.demand == Demand::Startup)
        }
        pub(super) fn is_empty(&self) -> bool {
            self.waiting.is_empty()
        }
        #[cfg(test)]
        pub(super) fn len(&self) -> usize {
            self.waiting.len()
        }
    }

    /// The state of a work that has not ended.
    pub(super) struct Open {
        pub(super) turn: Turn,
        /// A subscription fired and its refresh has not begun yet.
        pub(super) refresh_due: bool,
        pub(super) streams: Streams,
        /// The render slot the work holds, under a policy.
        pub(super) render_slot: Option<Permit>,
        pub(super) callers: Callers,
        /// The callbacks of the caller that arrived while nobody waited and
        /// no render ran; the next render uses them.
        pub(super) offered: Held<RenderTemplate>,
    }

    impl Open {
        /// A new work with one admitted caller, its creator, who asks for
        /// `creator` and holds `waiting`; the work holds `streams`.
        pub(super) fn fresh(
            creator: Demand,
            waiting: Option<Permit>,
            streams: Streams,
        ) -> (Self, u64, oneshot::Receiver<StaticResult>) {
            let mut callers = Callers {
                next: 0,
                waiting: Vec::new(),
            };
            let (id, receiver) = callers.admit(creator, waiting);
            let open = Self {
                turn: Turn::Idle,
                refresh_due: false,
                streams,
                render_slot: None,
                callers,
                offered: Held(None),
            };
            (open, id, receiver)
        }

        /// Whether a render is wanted: a caller waits or a refresh is due.
        pub(super) fn wanted(&self) -> bool {
            !self.callers.is_empty() || self.refresh_due
        }

        /// Ends the work. Every field is named: a new field does not compile
        /// until it is returned here or handed to the outbox.
        pub(super) fn close(self, ended: Ended, out: &mut Outbox) {
            let Open {
                turn,
                refresh_due: _,
                streams,
                render_slot,
                mut callers,
                mut offered,
            } = self;
            callers.deliver(&Err(ended.error()), out);
            offered.withdraw(&mut out.discarded);
            drop((turn, render_slot, streams));
        }
    }
}

/// What a caller of a static work asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Demand {
    /// A request whose page was not served from its file, for which its
    /// static work does not wait for a render slot; [`TaskSeat::poll_begin`]
    /// says what it receives instead.
    Request,
    /// A page of startup generation, for which its static work may wait for a
    /// render slot; [`TaskSeat::poll_begin`] says when.
    Startup,
}

/// What a work is doing.
enum Turn {
    /// No render runs. One is wanted while a caller waits or a refresh is due.
    Idle,
    /// The render that a due refresh or a waiting [`Demand::Startup`] caller
    /// wants holds `ticket`, a place in the queue for a render slot of the
    /// policy of the work; [`Demand::Request`] callers are refused with
    /// `refusal` meanwhile. The ticket leaves the queue, or returns the slot
    /// handed to it, when the work ends or when neither a refresh is due nor
    /// a [`Demand::Startup`] caller waits.
    AwaitingSlot {
        refusal: StaticPolicyError,
        ticket: Ticket,
    },
    /// A render or its publication runs; callers admitted now share its
    /// result.
    Rendering,
    /// The render was given up after its last caller left and is being
    /// destroyed; its render slot stays with the work.
    Abandoning,
}

/// The regeneration streams of a work and the stream units it holds for
/// them. Under a policy, a new work holds a unit for each stream its route
/// declares; once the task installs its streams, the work holds one unit per
/// stream that has not ended. The work hands out one [`StreamEnd`] per
/// declared stream, so under a policy each stream it counts holds a unit.
pub(super) struct Streams {
    /// The declared streams the task has not installed yet.
    declared: u64,
    /// The installed streams that have not ended.
    live: u64,
    units: Option<Permit>,
}

impl Streams {
    /// No stream is installed yet; `units` are reserved for the `declared`
    /// streams.
    pub(super) fn reserved(declared: usize, units: Option<Permit>) -> Self {
        Self {
            declared: u64::try_from(declared).unwrap_or(u64::MAX),
            live: 0,
            units,
        }
    }

    /// The declared streams were installed; how many.
    fn install_declared(&mut self) -> u64 {
        let installed = std::mem::take(&mut self.declared);
        self.live = self.live.saturating_add(installed);
        installed
    }

    /// The declared streams were not installed; their units return.
    fn install_none(&mut self) {
        self.declared = 0;
        if let Some(units) = &mut self.units {
            units.keep(self.live);
        }
    }

    /// One stream ended; its unit returns.
    fn ended(&mut self) {
        self.live = self.live.saturating_sub(1);
        drop(self.units.as_mut().and_then(Permit::take_one));
    }

    fn any_live(&self) -> bool {
        self.live > 0
    }
}

/// Why a work ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// Nothing is wanted and nothing remains subscribed.
    Finished,
    /// The task was dropped or unwound before it ended the work.
    TaskLost,
    /// The task took a step that does not belong to the turn of the work.
    Fault,
    /// The request scope that owns the work closed.
    OwnerStopped,
}

impl Ended {
    /// The error callers still waiting on the work receive.
    fn error(self) -> StaticPolicyError {
        StaticPolicyError::Render(
            match self {
                Self::Finished => "static generation ended",
                Self::TaskLost => "static render task ended before completion",
                Self::Fault => "static generation was interrupted",
                Self::OwnerStopped => "static generation ended with the request scope that ran it",
            }
            .to_owned(),
        )
    }
}

/// Whether a transition keeps the work open, or ends it.
enum Step<R> {
    Stay(R),
    Close(Ended),
}

/// What a transition leaves to do once the state lock is released.
#[derive(Default)]
struct Outbox {
    deliveries: Vec<(oneshot::Sender<StaticResult>, StaticResult)>,
    unregister: bool,
    wake_task: bool,
    /// Application callbacks, destroyed last.
    discarded: Vec<RenderTemplate>,
}

/// Proof that a work has ended. Only [`StaticWork::locked`] creates it.
pub(super) struct Closed(());

enum State {
    Open(Box<held::Open>),
    Closed,
}

/// The state lock of one work, held for one transition.
struct StateGuard<'a> {
    state: MutexGuard<'a, State>,
    #[cfg(test)]
    _stepping: specs::Stepping,
}

/// The state of one static work, shared by its callers and its task.
pub(super) struct StaticWork {
    key: StaticWorkKey,
    /// The request scope the work ends with.
    owner: ScopeId,
    /// The runtime that registered the work and is bound to `owner`, held
    /// so that it can end the work when `owner` closes.
    runtime: Arc<StaticRuntime>,
    /// The policy of the caller that created the work; it governs the work.
    policy: Option<StaticRoutePolicy>,
    /// The route declares regeneration: its renders are never given up.
    regenerates: bool,
    /// Locked by [`StaticWork::lock_state`] only.
    state: Mutex<State>,
    task: Arc<AtomicWaker>,
}

impl std::fmt::Debug for StaticWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticWork").finish_non_exhaustive()
    }
}

impl StaticWork {
    /// The only place that locks the state of a work.
    fn lock_state(&self) -> StateGuard<'_> {
        StateGuard {
            state: self.state.lock().unwrap_or_else(PoisonError::into_inner),
            #[cfg(test)]
            _stepping: specs::Stepping::enter(),
        }
    }

    /// Runs a transition that may end the work. The only writer of
    /// `State::Closed`: a transition ends the work by returning
    /// [`Step::Close`], which passes through `held::Open::close`.
    fn locked<R>(
        &self,
        f: impl FnOnce(&mut held::Open, &mut Outbox) -> Step<R>,
    ) -> (Result<R, Closed>, Outbox) {
        let mut outbox = Outbox::default();
        let mut guard = self.lock_state();
        let State::Open(open) = &mut *guard.state else {
            return (Err(Closed(())), outbox);
        };
        let result = match f(open, &mut outbox) {
            Step::Stay(value) => Ok(value),
            Step::Close(ended) => {
                if let State::Open(open) = std::mem::replace(&mut *guard.state, State::Closed) {
                    open.close(ended, &mut outbox);
                }
                outbox.unregister = true;
                Err(Closed(()))
            }
        };
        drop(guard);
        (result, outbox)
    }

    /// Runs a transition that cannot end the work; `arg` comes back when
    /// the work has ended.
    fn visit<A, R>(
        &self,
        arg: A,
        f: impl FnOnce(&mut held::Open, &mut Outbox, A) -> R,
    ) -> (Result<R, A>, Outbox) {
        let mut outbox = Outbox::default();
        let mut guard = self.lock_state();
        let result = match &mut *guard.state {
            State::Open(open) => Ok(f(open, &mut outbox, arg)),
            State::Closed => Err(arg),
        };
        drop(guard);
        (result, outbox)
    }

    /// Runs a transition, then what it left to do.
    fn step<R>(
        &self,
        f: impl FnOnce(&mut held::Open, &mut Outbox) -> Step<R>,
    ) -> Result<R, Closed> {
        let (result, outbox) = self.locked(f);
        self.flush(outbox);
        result
    }

    /// Runs what a transition left, in this order: registry entries,
    /// deliveries, the wake-up of the task, and application destructors
    /// last, under the destructor policy of [`crate::owner::finish_all`].
    fn flush(&self, outbox: Outbox) {
        let Outbox {
            deliveries,
            unregister,
            wake_task,
            discarded,
        } = outbox;
        if unregister {
            let mut registry = self.runtime.registry();
            for key in self.key.keys() {
                if registry
                    .by_key
                    .get(key)
                    .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
                {
                    registry.by_key.remove(key);
                }
            }
            if let Some(owned) = registry.by_owner.get_mut(&self.owner) {
                owned.retain(|work| !std::ptr::eq(work.as_ptr(), self));
                if owned.is_empty() {
                    registry.by_owner.remove(&self.owner);
                }
            }
        }
        for (sender, result) in deliveries {
            let _ = sender.send(result);
        }
        if wake_task {
            self.task.wake();
        }
        crate::owner::finish_all(discarded.into_iter().map(|template| move || drop(template)));
    }

    fn is_closed(&self) -> bool {
        matches!(*self.lock_state().state, State::Closed)
    }

    /// Ends the work as stopped with its owner and wakes its task, so that
    /// [`WhileOpen`] destroys the task before it runs again.
    fn owner_stopped(&self) {
        let _ = self.step(|_, out| {
            out.wake_task = true;
            Step::<()>::Close(Ended::OwnerStopped)
        });
    }
}

/// What a caller arriving at an open work receives.
enum Joining {
    Joined {
        id: u64,
        result: oneshot::Receiver<StaticResult>,
        unused: Option<RenderTemplate>,
    },
    Refused {
        refusal: StaticPolicyError,
        unused: RenderTemplate,
    },
}

/// Admits a caller that asks for `demand` into an open work, or refuses
/// it: a [`Demand::Request`] caller while the work waits for a render slot,
/// with the refusal of that slot, and otherwise any caller when `policy`, the
/// policy that governs the work, has no waiting unit for it. The callbacks of
/// an admitted caller that arrives while nobody waits and no render runs are
/// offered to the next render; any other admitted caller shares the render
/// of the work.
fn join(
    open: &mut held::Open,
    out: &mut Outbox,
    demand: Demand,
    callbacks: RenderTemplate,
    policy: Option<&StaticRoutePolicy>,
) -> Joining {
    let offers = match (&open.turn, demand) {
        (Turn::AwaitingSlot { refusal, .. }, Demand::Request) => {
            return Joining::Refused {
                refusal: refusal.clone(),
                unused: callbacks,
            };
        }
        (Turn::Idle | Turn::Abandoning, _) | (Turn::AwaitingSlot { .. }, Demand::Startup) => {
            open.callers.is_empty()
        }
        (Turn::Rendering, _) => false,
    };
    let waiting = match policy.map(StaticRoutePolicy::waiter).transpose() {
        Ok(waiting) => waiting,
        Err(refusal) => {
            return Joining::Refused {
                refusal,
                unused: callbacks,
            };
        }
    };
    let (id, result) = open.callers.admit(demand, waiting);
    let unused = if offers {
        open.offered.put(callbacks, &mut out.discarded);
        None
    } else {
        Some(callbacks)
    };
    out.wake_task = true;
    Joining::Joined { id, result, unused }
}

/// A caller that arrives at the static work of a path.
pub(super) struct Entry {
    pub(super) key: StaticWorkKey,
    pub(super) demand: Demand,
    /// The policy that governs a work this caller creates.
    pub(super) policy: Option<StaticRoutePolicy>,
    /// The regeneration streams the route declares.
    pub(super) streams: usize,
    /// The request scope that would own a work this caller creates, as
    /// [`crate::request::executor_scope`] finds it.
    pub(super) owner: Result<ScopeId, RequestAccessError>,
    pub(super) callbacks: RenderTemplate,
}

pub(super) enum Admission {
    /// A new work was registered; the caller spawns its task with its own
    /// callbacks.
    Started {
        caller: StaticCaller,
        seat: TaskSeat,
        callbacks: RenderTemplate,
    },
    /// The caller joined an open work; callbacks the work does not use come
    /// back.
    Joined {
        caller: StaticCaller,
        unused: Option<RenderTemplate>,
    },
    /// The caller was refused for capacity; [`StaticRuntime::admit`] names
    /// the refusals.
    Refused {
        refusal: StaticPolicyError,
        unused: RenderTemplate,
    },
    /// No work of the key was open, and the caller's thread has no open
    /// request scope to own a new one: `error` says why.
    Unowned {
        error: RequestAccessError,
        unused: RenderTemplate,
    },
}

impl StaticRuntime {
    /// The registry of open works.
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Brings a caller to the open work of `entry.key`, which admits or
    /// refuses it, or registers a new work for it; [`Admission`] names the
    /// outcomes. The registry lock is held across the decision, so a caller
    /// reaches the open work before it ends, or a new one is registered
    /// under any spelling of its key.
    ///
    /// The policy that governs the work counts its callers: an open work
    /// refuses a [`Demand::Request`] caller while the work waits for a render
    /// slot, then any caller when its policy has no waiting unit for it.
    /// Whether the caller's thread has a request scope does not change what an
    /// open work answers it. A new work is registered only under the request
    /// scope `entry.owner` names, and ends when that scope closes; without one
    /// the caller is [`Admission::Unowned`], before any unit is taken. A new
    /// work is governed by `entry.policy`; it is not registered when that
    /// policy has no waiting unit for its creator, then when it has fewer
    /// stream units than `entry.streams`.
    pub(super) fn admit(self: &Arc<Self>, entry: Entry) -> Admission {
        let Entry {
            key,
            demand,
            policy,
            streams,
            owner,
            mut callbacks,
        } = entry;
        let mut entries = self.registry();
        let found = key
            .keys()
            .filter_map(|key| entries.by_key.get(key).and_then(Weak::upgrade))
            .collect::<Vec<_>>();
        for work in found {
            let (joining, outbox) = work.visit(callbacks, |open, out, callbacks| {
                join(open, out, demand, callbacks, work.policy.as_ref())
            });
            match joining {
                Ok(joining) => {
                    drop(entries);
                    work.flush(outbox);
                    return match joining {
                        Joining::Joined { id, result, unused } => Admission::Joined {
                            caller: StaticCaller { work, id, result },
                            unused,
                        },
                        Joining::Refused { refusal, unused } => {
                            Admission::Refused { refusal, unused }
                        }
                    };
                }
                Err(returned) => callbacks = returned,
            }
        }
        let owner = match owner {
            Ok(owner) => owner,
            Err(error) => {
                drop(entries);
                return Admission::Unowned {
                    error,
                    unused: callbacks,
                };
            }
        };
        if !entries.by_owner.contains_key(&owner) {
            let bound: Weak<dyn ScopeBound> = Arc::downgrade(self) as Weak<StaticRuntime>;
            if let Err(error) = crate::request::bind_to_scope(owner, bound) {
                drop(entries);
                return Admission::Unowned {
                    error,
                    unused: callbacks,
                };
            }
        }
        let units = policy.as_ref().map(|policy| {
            let waiting = policy.waiter()?;
            let streams = policy.subscribe(streams)?;
            Ok((waiting, streams))
        });
        let (waiting, stream_units) = match units.transpose() {
            Ok(units) => units.unzip(),
            Err(refusal) => {
                drop(entries);
                return Admission::Refused {
                    refusal,
                    unused: callbacks,
                };
            }
        };
        let (open, id, result) =
            held::Open::fresh(demand, waiting, Streams::reserved(streams, stream_units));
        let work = Arc::new(StaticWork {
            key,
            owner,
            runtime: self.clone(),
            policy,
            regenerates: streams > 0,
            state: Mutex::new(State::Open(Box::new(open))),
            task: Arc::default(),
        });
        for key in work.key.keys() {
            entries.by_key.insert(key.clone(), Arc::downgrade(&work));
        }
        entries
            .by_owner
            .entry(owner)
            .or_default()
            .push(Arc::downgrade(&work));
        #[cfg(test)]
        self.started
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        drop(entries);
        Admission::Started {
            caller: StaticCaller {
                work: work.clone(),
                id,
                result,
            },
            seat: TaskSeat { work },
            callbacks,
        }
    }
}

impl ScopeBound for StaticRuntime {
    /// Ends the open works `scope` owns. Each ends under the destructor
    /// policy of [`crate::owner::finish_all`], so a panic of one does not
    /// keep the others open.
    fn scope_closed(&self, scope: ScopeId) {
        let owned = self.registry().by_owner.remove(&scope).unwrap_or_default();
        crate::owner::finish_all(owned.into_iter().map(|work| {
            move || {
                if let Some(work) = work.upgrade() {
                    work.owner_stopped();
                }
            }
        }));
    }
}

/// Polls the generation task of a work while the work is open. Once the work
/// has ended, the next poll destroys the task before it runs again. The task
/// is destroyed under the destructor policy of [`crate::owner::finish_all`],
/// there and when the runtime destroys this future.
pub(super) struct WhileOpen<F> {
    work: Arc<StaticWork>,
    task: Option<Pin<Box<F>>>,
}

impl<F: Future<Output = Closed>> WhileOpen<F> {
    /// The task `run` makes of `seat`, polled while the work of `seat` is
    /// open.
    pub(super) fn new(seat: TaskSeat, run: impl FnOnce(TaskSeat) -> F) -> Self {
        let work = seat.work.clone();
        Self {
            work,
            task: Some(Box::pin(run(seat))),
        }
    }
}

impl<F> WhileOpen<F> {
    fn destroy_task(&mut self) {
        let task = self.task.take();
        crate::owner::finish_all([move || drop(task)]);
    }
}

impl<F: Future<Output = Closed>> Future for WhileOpen<F> {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        if this.work.is_closed() {
            this.destroy_task();
            return Poll::Ready(());
        }
        let Some(task) = this.task.as_mut() else {
            return Poll::Ready(());
        };
        match task.as_mut().poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Closed(())) => {
                this.destroy_task();
                Poll::Ready(())
            }
        }
    }
}

impl<F> Drop for WhileOpen<F> {
    fn drop(&mut self) {
        self.destroy_task();
    }
}

/// A caller's place in a work. Dropping it withdraws the caller.
pub(super) struct StaticCaller {
    work: Arc<StaticWork>,
    id: u64,
    result: oneshot::Receiver<StaticResult>,
}

impl Future for StaticCaller {
    type Output = StaticResult;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<StaticResult> {
        Pin::new(&mut self.get_mut().result)
            .poll(cx)
            .map(|result| result.unwrap_or_else(|_| Err("static render was cancelled".into())))
    }
}

impl Drop for StaticCaller {
    fn drop(&mut self) {
        let id = self.id;
        let (_, outbox) = self.work.visit((), |open, out, ()| {
            if open.callers.remove(id) {
                // Callbacks were offered only while this caller or a later
                // one waited; nobody is left to render them for.
                if open.callers.is_empty() {
                    open.offered.withdraw(&mut out.discarded);
                }
                if matches!(open.turn, Turn::AwaitingSlot { .. })
                    && !open.refresh_due
                    && !open.callers.startup_waits()
                {
                    // Nobody is left to wait for the slot: the ticket leaves
                    // the queue, or returns the slot handed to it.
                    open.turn = Turn::Idle;
                }
                out.wake_task = true;
            }
        });
        self.work.flush(outbox);
    }
}

/// What the task does after [`TaskSeat::poll_begin`].
pub(super) enum Begin {
    /// Render now. `callbacks` replace the ones in use when a caller offered
    /// them.
    Render {
        callbacks: Option<Box<RenderTemplate>>,
    },
    /// Nothing is wanted, or the policy refused a render slot: the callers
    /// received the refusal, and a due refresh was dropped.
    Nothing,
}

/// The generation task's handle on its work: the steps of the task, each
/// allowed in some turns only; a step out of its turn ends the work as
/// interrupted. Dropping the seat ends the work as lost.
pub(super) struct TaskSeat {
    work: Arc<StaticWork>,
}

impl Drop for TaskSeat {
    fn drop(&mut self) {
        let _ = self.work.step(|_, _| Step::<()>::Close(Ended::TaskLost));
    }
}

impl TaskSeat {
    /// Ready when a render is wanted. A work with nothing wanted and nothing
    /// subscribed ends here.
    pub(super) fn poll_wanted(&self, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        self.work.task.register(cx.waker());
        let wanted = self.work.step(|open, _| match open.turn {
            Turn::Idle => {
                if open.wanted() {
                    Step::Stay(Poll::Ready(()))
                } else if open.streams.any_live() {
                    Step::Stay(Poll::Pending)
                } else {
                    Step::Close(Ended::Finished)
                }
            }
            Turn::AwaitingSlot { .. } | Turn::Rendering | Turn::Abandoning => {
                Step::Close(Ended::Fault)
            }
        });
        transpose(wanted)
    }

    /// A regeneration stream fired; events that arrive before the refresh
    /// begins coalesce.
    pub(super) fn subscription_fired(&self) -> Result<(), Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Idle => {
                open.refresh_due = true;
                Step::Stay(())
            }
            Turn::AwaitingSlot { .. } | Turn::Rendering | Turn::Abandoning => {
                Step::Close(Ended::Fault)
            }
        })
    }

    /// Ready with what to do once a render is wanted. Under a policy the
    /// work takes a render slot first. While only [`Demand::Request`]
    /// callers wait, they are refused when no slot is free. While a refresh
    /// is due or a [`Demand::Startup`] caller waits, the work takes a slot or
    /// a place in the queue for one, or is refused, as
    /// [`super::policy::PermitPool::take_or_queue`] decides; in the queue,
    /// the [`Demand::Request`] callers are refused and the others wait.
    pub(super) fn poll_begin(&self, cx: &mut Context<'_>) -> Poll<Result<Begin, Closed>> {
        self.work.task.register(cx.waker());
        let policy = self.work.policy.as_ref();
        let task = &self.work.task;
        let begun = self.work.step(|open, out| {
            let wanted = open.wanted();
            match (&mut open.turn, policy) {
                (Turn::Idle, _) if !wanted => {
                    drop(open.render_slot.take());
                    Step::Stay(Poll::Ready(Begin::Nothing))
                }
                (Turn::Idle, Some(policy)) if open.render_slot.is_none() => {
                    let taken = if open.refresh_due || open.callers.startup_waits() {
                        policy.render_or_queue(task)
                    } else {
                        policy.render().map_or_else(Taken::Refused, Taken::Permit)
                    };
                    match taken {
                        Taken::Permit(slot) => {
                            open.render_slot = Some(slot);
                            Step::Stay(Poll::Ready(begin(open)))
                        }
                        Taken::Queued { ticket, refusal } => {
                            open.callers.refuse_requests(&refusal, out);
                            if open.callers.is_empty() {
                                open.offered.withdraw(&mut out.discarded);
                            }
                            open.turn = Turn::AwaitingSlot { refusal, ticket };
                            Step::Stay(Poll::Pending)
                        }
                        Taken::Refused(refusal) => {
                            open.callers.deliver(&Err(refusal), out);
                            open.offered.withdraw(&mut out.discarded);
                            open.refresh_due = false;
                            Step::Stay(Poll::Ready(Begin::Nothing))
                        }
                    }
                }
                (Turn::Idle, _) => Step::Stay(Poll::Ready(begin(open))),
                (Turn::AwaitingSlot { ticket, .. }, Some(_)) => match ticket.redeem() {
                    Some(slot) => {
                        open.render_slot = Some(slot);
                        Step::Stay(Poll::Ready(begin(open)))
                    }
                    None => Step::Stay(Poll::Pending),
                },
                (Turn::AwaitingSlot { .. }, None) | (Turn::Rendering | Turn::Abandoning, _) => {
                    Step::Close(Ended::Fault)
                }
            }
        });
        transpose(begun)
    }

    /// Ready once the render is given up: the route has no regeneration and
    /// every caller has left.
    pub(super) fn poll_abandoned(&self, cx: &mut Context<'_>) -> Poll<Result<(), Closed>> {
        self.work.task.register(cx.waker());
        let regenerates = self.work.regenerates;
        let abandoned = self.work.step(|open, _| match open.turn {
            Turn::Rendering => {
                if !regenerates && open.callers.is_empty() {
                    open.turn = Turn::Abandoning;
                    Step::Stay(Poll::Ready(()))
                } else {
                    Step::Stay(Poll::Pending)
                }
            }
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => Step::Close(Ended::Fault),
        });
        transpose(abandoned)
    }

    /// The given-up render was destroyed; its render slot stays with the
    /// work for the next render.
    pub(super) fn render_dropped(&self) -> Result<(), Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Abandoning => {
                open.turn = Turn::Idle;
                Step::Stay(())
            }
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Rendering => Step::Close(Ended::Fault),
        })
    }

    /// Hands the render slot to the publication, which holds it until its
    /// blocking file operations end.
    pub(super) fn take_render_slot(&self) -> Result<Option<Permit>, Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Rendering => Step::Stay(open.render_slot.take()),
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => Step::Close(Ended::Fault),
        })
    }

    /// The task installs the regeneration streams its route declared when
    /// the work was created. Each stream carries one of the returned
    /// markers, one per declared stream.
    pub(super) fn streams_installed(&self) -> Result<Vec<StreamEnd>, Closed> {
        let installed = self.work.step(|open, _| match open.turn {
            Turn::Rendering => Step::Stay(open.streams.install_declared()),
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => Step::Close(Ended::Fault),
        })?;
        Ok((0..installed)
            .map(|_| StreamEnd {
                work: self.work.clone(),
            })
            .collect())
    }

    /// The task installs none of the regeneration streams its route
    /// declared; their stream units return.
    pub(super) fn no_streams_installed(&self) -> Result<(), Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Rendering => {
                open.streams.install_none();
                Step::Stay(())
            }
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => Step::Close(Ended::Fault),
        })
    }

    /// Hands the result of the render to every caller; the render slot
    /// returns.
    pub(super) fn deliver(&self, result: StaticResult) -> Result<(), Closed> {
        self.work.step(|open, out| match open.turn {
            Turn::Rendering => {
                open.callers.deliver(&result, out);
                drop(open.render_slot.take());
                open.turn = Turn::Idle;
                Step::Stay(())
            }
            Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => Step::Close(Ended::Fault),
        })
    }
}

/// The share of one regeneration stream in its work. Dropping it, when the
/// stream ends or is dropped, returns the stream's unit; the work ends once
/// nothing is wanted and no stream is left.
pub(super) struct StreamEnd {
    work: Arc<StaticWork>,
}

impl Drop for StreamEnd {
    fn drop(&mut self) {
        let (_, outbox) = self.work.visit((), |open, out, ()| {
            open.streams.ended();
            out.wake_task = true;
        });
        self.work.flush(outbox);
    }
}

/// Starts a render: the callbacks a caller offered go to the task.
fn begin(open: &mut held::Open) -> Begin {
    open.turn = Turn::Rendering;
    open.refresh_due = false;
    Begin::Render {
        callbacks: open.offered.take().map(Box::new),
    }
}

fn transpose<T>(step: Result<Poll<T>, Closed>) -> Poll<Result<T, Closed>> {
    match step {
        Ok(poll) => poll.map(Ok),
        Err(closed) => Poll::Ready(Err(closed)),
    }
}

/// One registry entry of a [`StaticRuntime`], as [`StaticRuntime::snapshot`]
/// reads it.
#[cfg(test)]
#[derive(Debug)]
pub(super) struct WorkSnapshot {
    /// The spelling the entry is registered under.
    pub(super) key: PathBuf,
    /// The address of the work behind the entry, equal for every entry of
    /// one work.
    pub(super) work: usize,
    /// Whether the work waits for a render slot; a [`Demand::Request`]
    /// caller that arrives meanwhile is refused with a capacity error.
    pub(super) awaiting_slot: bool,
    /// The admitted callers the work holds for a result.
    pub(super) callers: usize,
}

#[cfg(test)]
impl StaticRuntime {
    /// How many works this runtime has registered.
    pub(super) fn works_started(&self) -> usize {
        self.started.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Reads the state of static work for a specification: one row per
    /// registry entry, in no particular order.
    pub(super) fn snapshot(&self) -> Vec<WorkSnapshot> {
        let entries = self
            .registry()
            .by_key
            .iter()
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect::<Vec<_>>();
        entries
            .into_iter()
            .map(|(key, entry)| {
                let (awaiting_slot, callers) = entry.upgrade().map_or((false, 0), |work| {
                    work.visit((), |open, _, ()| {
                        (
                            matches!(open.turn, Turn::AwaitingSlot { .. }),
                            open.callers.len(),
                        )
                    })
                    .0
                    .unwrap_or((false, 0))
                });
                WorkSnapshot {
                    key,
                    work: entry.as_ptr().addr(),
                    awaiting_slot,
                    callers,
                }
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::wildcard_enum_match_arm
)]
#[path = "work_cell_specs.rs"]
mod specs;
