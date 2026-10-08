//! The state of one static work and the registry of the open works of a
//! runtime.
//!
//! Lock order: the registry of a [`StaticRuntime`], then the state of one
//! work, then a permit pool. A transition runs under the state lock and
//! leaves what it cannot do there to an [`Outbox`]; [`StaticWork::flush`]
//! runs it after the lock is released and never while the registry lock is
//! held. The application callbacks a work holds leave it by value or are
//! destroyed after these locks are released.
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

use super::{
    Permit, RenderTemplate, StaticPolicyError, StaticResult, StaticRoutePolicy, StaticRuntime,
    StaticWorkKey,
};

/// The open works of one runtime, under every spelling a work publishes
/// under.
pub(super) type Registry = HashMap<PathBuf, Weak<StaticWork>>;

/// The parts of a work that hold application values. Only this module can
/// destroy them, and it never does so in place: they leave by value or
/// through the outbox.
mod held {
    use super::{Ended, Outbox, Turn};
    use crate::static_routes::{Permit, RenderTemplate, StaticResult};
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

    /// The admitted callers of a work, each with the sender of its result.
    /// `deliver` moves each sender out with one result, so a caller receives
    /// at most one result.
    pub(super) struct Callers {
        next: u64,
        waiting: Vec<(u64, oneshot::Sender<StaticResult>)>,
    }

    impl Callers {
        pub(super) fn admit(&mut self) -> (u64, oneshot::Receiver<StaticResult>) {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            let (sender, receiver) = oneshot::channel();
            self.waiting.push((id, sender));
            (id, receiver)
        }
        /// Withdraws the caller `id`; false when it no longer waits.
        pub(super) fn remove(&mut self, id: u64) -> bool {
            let waiting = self.waiting.len();
            self.waiting.retain(|(caller, _)| *caller != id);
            self.waiting.len() != waiting
        }
        /// Hands `result` to every waiting caller through `out`.
        pub(super) fn deliver(&mut self, result: &StaticResult, out: &mut Outbox) {
            out.deliveries.extend(
                self.waiting
                    .drain(..)
                    .map(|(_, sender)| (sender, result.clone())),
            );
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
        /// The task holds regeneration streams that have not ended.
        pub(super) subscribed: bool,
        /// The render slot the work holds, under a policy.
        pub(super) render_slot: Option<Permit>,
        pub(super) callers: Callers,
        /// The callbacks of the caller that arrived while nobody waited and
        /// no render ran; the next render uses them.
        pub(super) offered: Held<RenderTemplate>,
    }

    impl Open {
        /// A new work with one admitted caller, its creator.
        pub(super) fn fresh() -> (Self, u64, oneshot::Receiver<StaticResult>) {
            let mut callers = Callers {
                next: 0,
                waiting: Vec::new(),
            };
            let (id, receiver) = callers.admit();
            let open = Self {
                turn: Turn::Idle,
                refresh_due: false,
                subscribed: false,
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
                subscribed: _,
                render_slot,
                mut callers,
                mut offered,
            } = self;
            callers.deliver(&Err(ended.error()), out);
            offered.withdraw(&mut out.discarded);
            drop((turn, render_slot));
        }
    }
}

/// What a work is doing.
enum Turn {
    /// No render runs. One is wanted while a caller waits or a refresh is due.
    Idle,
    /// The refresh a subscription asked for waits for a render slot; request
    /// callers are refused with `refusal` meanwhile.
    AwaitingSlot { refusal: StaticPolicyError },
    /// A render or its publication runs; callers admitted now share its
    /// result.
    Rendering,
    /// The render was given up after its last caller left and is being
    /// destroyed; its render slot stays with the work.
    Abandoning,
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
}

impl Ended {
    /// The error callers still waiting on the work receive.
    fn error(self) -> StaticPolicyError {
        StaticPolicyError::Render(
            match self {
                Self::Finished => "static generation ended",
                Self::TaskLost => "static render task ended before completion",
                Self::Fault => "static generation was interrupted",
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
    registry: Weak<StaticRuntime>,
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
        if unregister && let Some(runtime) = self.registry.upgrade() {
            let mut entries = runtime.registry();
            for key in self.key.keys() {
                if entries
                    .get(key)
                    .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
                {
                    entries.remove(key);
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

/// Admits a caller into an open work, or refuses it while the refresh of
/// the work waits for a render slot. The callbacks of an admitted caller
/// that arrives while nobody waits and no render runs are offered to the
/// next render; any other admitted caller shares the render of the work.
fn join(open: &mut held::Open, out: &mut Outbox, callbacks: RenderTemplate) -> Joining {
    let offers = match &open.turn {
        Turn::AwaitingSlot { refusal } => {
            return Joining::Refused {
                refusal: refusal.clone(),
                unused: callbacks,
            };
        }
        Turn::Idle | Turn::Abandoning => open.callers.is_empty(),
        Turn::Rendering => false,
    };
    let (id, result) = open.callers.admit();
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
    /// The policy that governs a work this caller creates.
    pub(super) policy: Option<StaticRoutePolicy>,
    /// The route declares regeneration.
    pub(super) regenerates: bool,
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
    /// The work refuses callers while its refresh waits for a render slot.
    Refused {
        refusal: StaticPolicyError,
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
    pub(super) fn admit(self: &Arc<Self>, entry: Entry) -> Admission {
        let Entry {
            key,
            policy,
            regenerates,
            mut callbacks,
        } = entry;
        let mut entries = self.registry();
        let found = key
            .keys()
            .filter_map(|key| entries.get(key).and_then(Weak::upgrade))
            .collect::<Vec<_>>();
        for work in found {
            let (joining, outbox) = work.visit(callbacks, join);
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
        let (open, id, result) = held::Open::fresh();
        let work = Arc::new(StaticWork {
            key,
            registry: Arc::downgrade(self),
            policy,
            regenerates,
            state: Mutex::new(State::Open(Box::new(open))),
            task: Arc::default(),
        });
        for key in work.key.keys() {
            entries.insert(key.clone(), Arc::downgrade(&work));
        }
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
    /// Nothing is wanted, or the callers were refused a render slot.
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
                } else if open.subscribed {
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

    /// Every regeneration stream of the task has ended.
    pub(super) fn subscriptions_ended(&self) -> Result<(), Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Idle => {
                open.subscribed = false;
                Step::Stay(())
            }
            Turn::AwaitingSlot { .. } | Turn::Rendering | Turn::Abandoning => {
                Step::Close(Ended::Fault)
            }
        })
    }

    /// The task could not reserve its regeneration streams: the callers
    /// receive `refusal` and the work ends before any render.
    pub(super) fn subscriptions_refused(&self, refusal: StaticPolicyError) -> Closed {
        let ended = self.work.step(|open, out| match open.turn {
            Turn::Idle => {
                open.callers.deliver(&Err(refusal), out);
                Step::<()>::Close(Ended::Finished)
            }
            Turn::AwaitingSlot { .. } | Turn::Rendering | Turn::Abandoning => {
                Step::Close(Ended::Fault)
            }
        });
        match ended {
            Ok(()) | Err(Closed(())) => Closed(()),
        }
    }

    /// Ready with what to do once a render is wanted. Under a policy the
    /// work takes a render slot first: while only request callers wait they
    /// are refused when no slot is free; a due refresh waits for one, and
    /// request callers are refused meanwhile.
    pub(super) fn poll_begin(&self, cx: &mut Context<'_>) -> Poll<Result<Begin, Closed>> {
        self.work.task.register(cx.waker());
        let policy = self.work.policy.as_ref();
        let task = &self.work.task;
        let begun = self.work.step(|open, out| match (&open.turn, policy) {
            (Turn::Idle, _) if !open.wanted() => {
                drop(open.render_slot.take());
                Step::Stay(Poll::Ready(Begin::Nothing))
            }
            (Turn::Idle, Some(policy)) if open.render_slot.is_none() => {
                let slot = if open.refresh_due {
                    policy.render_or_wait(task)
                } else {
                    policy.render()
                };
                match slot {
                    Ok(slot) => {
                        open.render_slot = Some(slot);
                        Step::Stay(Poll::Ready(begin(open)))
                    }
                    Err(refusal) => {
                        open.callers.deliver(&Err(refusal.clone()), out);
                        open.offered.withdraw(&mut out.discarded);
                        if open.refresh_due {
                            open.turn = Turn::AwaitingSlot { refusal };
                            Step::Stay(Poll::Pending)
                        } else {
                            Step::Stay(Poll::Ready(Begin::Nothing))
                        }
                    }
                }
            }
            (Turn::Idle, _) => Step::Stay(Poll::Ready(begin(open))),
            (Turn::AwaitingSlot { .. }, Some(policy)) => match policy.render_or_wait(task) {
                Ok(slot) => {
                    open.render_slot = Some(slot);
                    Step::Stay(Poll::Ready(begin(open)))
                }
                Err(_) => Step::Stay(Poll::Pending),
            },
            (Turn::AwaitingSlot { .. }, None) | (Turn::Rendering | Turn::Abandoning, _) => {
                Step::Close(Ended::Fault)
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

    /// The task installed regeneration streams.
    pub(super) fn subscriptions_installed(&self) -> Result<(), Closed> {
        self.work.step(|open, _| match open.turn {
            Turn::Rendering => {
                open.subscribed = true;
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
    /// Whether the refresh of the work waits for a render slot; a request
    /// caller that arrives meanwhile is refused with a capacity error.
    pub(super) awaiting_slot: bool,
    /// The admitted callers the work holds for a result.
    pub(super) callers: usize,
}

#[cfg(test)]
impl StaticRuntime {
    /// Reads the state of static work for a specification: one row per
    /// registry entry, in no particular order.
    pub(super) fn snapshot(&self) -> Vec<WorkSnapshot> {
        let entries = self
            .registry()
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
