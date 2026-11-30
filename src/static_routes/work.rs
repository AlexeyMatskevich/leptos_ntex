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
//! The outcomes of a work are reported by the transitions that produce them,
//! as [`Report`] says, never by the callers that receive them.
//!
//! A work belongs to the request scope that
//! [`crate::entry::work_scope`] finds on the thread it was registered
//! on, and that scope closing ends it, unless the runtime of that thread
//! destroyed its task first, as [`reports_for_end`] says. Only that thread
//! ends a work: callers on other threads enter it through
//! [`StaticWork::visit`], which cannot end it, so [`WhileOpen`] sees the end
//! of a work before the next poll of its task. The task of a work is held on that thread too, as [`WhileOpen`]
//! says, so that the scope closing destroys it there, or leaves it as
//! [`StaticRuntime::scope_closed`] says.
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
    cell::RefCell,
    collections::HashMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    rc::{self, Rc},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

use super::policy::{Refusal, Taken, Ticket};
use super::{
    Failure, Permit, RenderCallbacks, StaticOutcome, StaticPolicyError, StaticResult,
    StaticRoutePolicy, StaticRuntime, StaticWorkKey,
};
use crate::request::{RequestAccessError, ScopeBound, ScopeEnd, ScopeId, Teardown};
use ntex::http::StatusCode;

/// The open works of one runtime.
#[derive(Debug, Default)]
pub(super) struct Registry {
    /// Each open work under every spelling it publishes under.
    by_key: HashMap<(crate::fs_boundary::RootKey, PathBuf), Weak<StaticWork>>,
    /// The open works of each request scope that owns one.
    by_owner: HashMap<ScopeId, Vec<Weak<StaticWork>>>,
    /// The works that ended with nothing reported for them, by the request
    /// scope that owned them; that scope reports them when it closes.
    ended: HashMap<ScopeId, Unreported>,
}

/// The parts of a work that hold application values. Only this module can
/// destroy them, and it never does so in place: they leave by value or
/// through the outbox.
mod held {
    use super::{Demand, Ended, Outbox, Streams, Turn};
    use crate::static_routes::{Permit, RenderCallbacks, StaticPolicyError, StaticResult};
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
                    .map(|caller| (caller.result, Err(refusal.clone().into()))),
            );
        }
        /// Whether a [`Demand::Request`] caller waits.
        pub(super) fn requests_wait(&self) -> bool {
            self.waiting
                .iter()
                .any(|caller| caller.demand == Demand::Request)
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
        /// The records of admitted callers.
        #[cfg(test)]
        pub(super) fn records(&self) -> usize {
            self.waiting.len()
        }
        /// The admitted callers whose receiver of the result still exists.
        #[cfg(test)]
        pub(super) fn reachable(&self) -> usize {
            self.waiting
                .iter()
                .filter(|caller| !caller.result.is_canceled())
                .count()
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
        pub(super) offered: Held<RenderCallbacks>,
        /// A caller left after the last poll of the task began.
        pub(super) left_since_poll: bool,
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
                left_since_poll: false,
            };
            (open, id, receiver)
        }

        /// Whether a render is wanted: a caller waits or a refresh is due.
        pub(super) fn wanted(&self) -> bool {
            !self.callers.is_empty() || self.refresh_due
        }

        /// Ends the work; whether a caller waited for it: one waits now, or,
        /// for [`Ended::TaskLost`], one left after the last poll of the task
        /// began, since a runtime that stops destroys its tasks in an order
        /// of its own. Every field is named: a new field does not compile
        /// until it is returned here or handed to the outbox.
        pub(super) fn close(self, ended: Ended, out: &mut Outbox) -> bool {
            let Open {
                turn,
                refresh_due: _,
                streams,
                render_slot,
                mut callers,
                mut offered,
                left_since_poll,
            } = self;
            let waited = !callers.is_empty()
                || match ended {
                    Ended::TaskLost => left_since_poll,
                    Ended::Finished | Ended::TaskPanicked | Ended::Fault | Ended::OwnerStopped => {
                        false
                    }
                };
            callers.deliver(&Err(ended.error()), out);
            offered.withdraw(&mut out.discarded);
            drop((turn, render_slot, streams));
            waited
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
    /// policy of the work; [`join`] says what a [`Demand::Request`] caller
    /// receives meanwhile. The ticket leaves the queue, or returns the slot
    /// handed to it, when the work ends or when neither a refresh is due nor
    /// a [`Demand::Startup`] caller waits.
    AwaitingSlot { ticket: Ticket },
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
    /// A panic began inside a poll of the task, as [`WhileOpen`] observes.
    TaskPanicked,
    /// The task was destroyed before it ended the work, without a panic of
    /// its own poll: by the runtime that ran it, as when that runtime stops
    /// or its thread unwinds.
    TaskLost,
    /// The task took a step that does not belong to the turn of the work.
    Fault,
    /// The request scope that owns the work closed.
    OwnerStopped,
}

impl Ended {
    /// The failure callers still waiting on the work receive: stopped by a
    /// panic for [`Ended::TaskPanicked`].
    fn error(self) -> Failure {
        let render = |message: &str| StaticPolicyError::Render(message.to_owned());
        let error = match self {
            Self::Finished => render("static generation ended"),
            Self::TaskPanicked | Self::TaskLost => {
                render("static render task ended before completion")
            }
            Self::Fault => render("static generation was interrupted"),
            Self::OwnerStopped => StaticPolicyError::Request(RequestAccessError::Closed),
        };
        match self {
            Self::TaskPanicked => Failure::stopped(error, crate::owner::Stopped::Panicked),
            Self::Finished | Self::TaskLost | Self::Fault | Self::OwnerStopped => error.into(),
        }
    }
}

/// An outcome of static generation, reported once by the part of the
/// adapter that produced it, however many callers receive it:
///
/// - a refusal before a caller is admitted to a work, by
///   [`StaticRuntime::not_admitted`];
/// - the first refusal of a pool of a policy while no episode of refusals is
///   open, by the transition or the admission that met it, as
///   [`Refusal`] says;
/// - a render or its publication, and the look of its generation at the
///   stored page after it, by [`TaskSeat::deliver`], through
///   [`reports_for`];
/// - the end of a work, by the transition that ends it, through
///   [`reports_for_end`], or by its owner scope when that scope closes,
///   through [`scope_report`]; a work whose task panics ends inside the poll
///   of [`WhileOpen`];
/// - a read of a stored page that a request makes, by
///   [`super::open_static_response`], and a page that the request finds
///   absent after its generation published it, by that request.
///
/// [`StaticRuntime::emit`] writes each report.
pub(super) enum Report {
    /// The generation of `path` failed, or `path` was refused for a fault
    /// before it was admitted.
    Failed {
        path: Arc<str>,
        error: StaticPolicyError,
    },
    /// An error render of `path` left its published page in place, as
    /// [`Rendered::page_published`] says.
    KeptPublished { path: Arc<str>, status: StatusCode },
    /// The route of `path` declares regeneration, but the render that was to
    /// install it provided no route parameters to call its factories with.
    RegenerationUnavailable { path: Arc<str> },
    /// The task of the generation of `path` panicked while it was polled,
    /// or took a step out of turn.
    Interrupted { path: Arc<str> },
    /// A pool of a policy opened an episode of refusals.
    CapacityExhausted { resource: &'static str, limit: u64 },
    /// The request scope that ran `generations` closed while callers waited
    /// for one of them, or closed as [`ScopeEnd::Unwound`] says, which
    /// `panicked` records.
    ScopeEnded { generations: usize, panicked: bool },
    /// The stored page of `path` could not be served.
    Unserved { path: Arc<str>, error: String },
    /// The generation of `path` could not read the stored page when it
    /// looked at it, as [`Rendered::page_unread`] says.
    PageUnread { path: Arc<str>, error: String },
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { path, error } => {
                write!(f, "static generation of {path} failed: {error}")
            }
            Self::KeptPublished { path, status } => write!(
                f,
                "static generation of {path} rendered the status {status}; the published page was not replaced"
            ),
            Self::RegenerationUnavailable { path } => write!(
                f,
                "static generation of {path} installed no regeneration: its render provided no route parameters to subscribe with"
            ),
            Self::Interrupted { path } => {
                write!(f, "static generation of {path} ended before it completed")
            }
            Self::CapacityExhausted { resource, limit } => write!(
                f,
                "static {resource} capacity exhausted (limit {limit}); further refusals are not reported until a unit of it returns and no waiting generation takes it"
            ),
            Self::ScopeEnded {
                generations,
                panicked,
            } => {
                f.write_str("static generations ended with the request scope that ran them")?;
                if *panicked {
                    f.write_str(", which a panic closed")?;
                } else {
                    f.write_str(" while callers waited")?;
                }
                write!(f, ": {generations}")
            }
            Self::Unserved { path, error } => {
                write!(f, "static page {path} could not be served: {error}")
            }
            Self::PageUnread { path, error } => write!(
                f,
                "static generation of {path} could not read the stored page: {error}; it proceeded as if no page were stored"
            ),
        }
    }
}

/// What one render of a work produced; [`TaskSeat::deliver`] reports from
/// it through [`reports_for`].
pub(super) struct Rendered {
    pub(super) result: StaticResult,
    /// The page is on disk after this render, as the generation learned it
    /// (`generation::page_on_disk`); an error render leaves it in place.
    pub(super) page_published: bool,
    /// The generation looked at the stored page after this render and could
    /// not read it, for this reason; `page_published` is false then.
    pub(super) page_unread: Option<String>,
    /// This render was to install the regeneration that the route declares,
    /// and provided no route parameters to install it with.
    pub(super) regeneration_unavailable: bool,
}

/// What a render reports: a failure, other than a refusal of a pool of the
/// policy, which its pool reports; an error render that left a published page
/// in place; a look at the stored page that could not read it; and a declared
/// regeneration that the render could not install. The last two are reported
/// whatever the outcome of the render; a successful publication, and an error
/// render of a page that was not on disk, add no report of their own.
fn reports_for(path: &Arc<str>, rendered: &Rendered) -> Vec<Report> {
    let outcome = match &rendered.result {
        Ok(StaticOutcome::Published) => None,
        Ok(StaticOutcome::Inline(page)) => rendered.page_published.then(|| Report::KeptPublished {
            path: path.clone(),
            status: page.status,
        }),
        Err(Failure {
            error: StaticPolicyError::WorkCapacity { .. },
            ..
        }) => None,
        Err(Failure {
            error:
                error @ (StaticPolicyError::Storage(_)
                | StaticPolicyError::AlreadyStarted
                | StaticPolicyError::ConflictingPolicy
                | StaticPolicyError::Render(_)
                | StaticPolicyError::UnlistedRoute
                | StaticPolicyError::Request(_)
                | StaticPolicyError::Blocking { .. }
                | StaticPolicyError::InvalidPath),
            ..
        }) => Some(Report::Failed {
            path: path.clone(),
            error: error.clone(),
        }),
    };
    let unread = rendered
        .page_unread
        .as_ref()
        .map(|error| Report::PageUnread {
            path: path.clone(),
            error: error.clone(),
        });
    let regeneration = rendered
        .regeneration_unavailable
        .then(|| Report::RegenerationUnavailable { path: path.clone() });
    outcome
        .into_iter()
        .chain(unread)
        .chain(regeneration)
        .collect()
}

/// Who reports the end of a work.
enum Told {
    Nobody,
    Now(Report),
    /// The request scope that owns the work, when it closes.
    Owner,
}

/// Who reports the end of the work of `path`, which ended as `ended`. A
/// work that ends when nothing is wanted reports nothing. A panic of a poll
/// of its task and a step out of turn are reported now, with the path,
/// whether or not a caller waited. A task that its runtime destroyed and a
/// work that ends with its owner scope are left to that scope, whether or not
/// a caller waited: a runtime of ntex 4 that stops destroys the task before
/// the scope of its thread closes, and a work ends with its owner scope when
/// that scope closes while the runtime runs.
fn reports_for_end(path: &Arc<str>, ended: Ended) -> Told {
    match ended {
        Ended::Finished => Told::Nobody,
        Ended::TaskPanicked | Ended::Fault => Told::Now(Report::Interrupted { path: path.clone() }),
        Ended::TaskLost | Ended::OwnerStopped => Told::Owner,
    }
}

/// The works a request scope owned that ended with nothing reported.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Unreported {
    pub(super) generations: usize,
    /// A caller waited for one of them, as `held::Open::close` says.
    pub(super) waited: bool,
}

impl Unreported {
    fn add(&mut self, other: Self) {
        self.generations = self.generations.saturating_add(other.generations);
        self.waited |= other.waited;
    }
}

/// What a request scope that closed as `end` reports about the works it
/// owned that ended with nothing reported: how many ended, when it closed as
/// [`ScopeEnd::Unwound`] or a caller waited for one of them. A scope that
/// closes as [`ScopeEnd::Returned`] while nobody waits reports nothing. The
/// end of a scope depends on the runtime in one case: a panic of a task that
/// the application started with `ntex::rt::spawn` leaves the Neon runtime,
/// which ends the thread, and stays in the task under Tokio.
fn scope_report(end: ScopeEnd, ended: Unreported) -> Option<Report> {
    let panicked = end == ScopeEnd::Unwound;
    (ended.generations > 0 && (panicked || ended.waited)).then_some(Report::ScopeEnded {
        generations: ended.generations,
        panicked,
    })
}

/// Why a caller was not admitted to any work.
pub(super) enum NotAdmitted {
    /// The resolved path cannot name the file of a static page.
    InvalidPath,
    /// Blocking work needed before admission did not complete, the start of
    /// generation into the site root was refused, or
    /// [`unstorable`](super::unstorable) gave an error for the page file of
    /// a [`Demand::Startup`].
    Fault(StaticPolicyError),
    /// No request scope is open on this thread to own a new work.
    NoScope(RequestAccessError),
    /// A pool of the policy refused the caller.
    Capacity(Refusal),
}

/// What a refusal before admission reports. A missing request scope is
/// reported by [`crate::entry::work_without_scope`] instead, and a refusal
/// of a pool when it opens an episode.
fn admission_report(path: &Arc<str>, refusal: &NotAdmitted) -> Option<Report> {
    match refusal {
        NotAdmitted::InvalidPath => Some(Report::Failed {
            path: path.clone(),
            error: StaticPolicyError::InvalidPath,
        }),
        NotAdmitted::Fault(error) => Some(Report::Failed {
            path: path.clone(),
            error: error.clone(),
        }),
        NotAdmitted::NoScope(_) => None,
        NotAdmitted::Capacity(refusal) => refusal.report(),
    }
}

impl StaticRuntime {
    /// Turns a refusal before admission into the error of the caller and
    /// reports it as [`admission_report`] says; the only way a caller
    /// leaves [`StaticRuntime::render`] without being admitted.
    pub(super) fn not_admitted(&self, path: &Arc<str>, refusal: NotAdmitted) -> StaticPolicyError {
        if let Some(report) = admission_report(path, &refusal) {
            self.emit(&report);
        }
        match refusal {
            NotAdmitted::InvalidPath => StaticPolicyError::InvalidPath,
            NotAdmitted::Fault(error) => error,
            NotAdmitted::NoScope(error) => {
                crate::entry::work_without_scope(&error);
                StaticPolicyError::Request(error)
            }
            NotAdmitted::Capacity(refusal) => refusal.error(),
        }
    }

    /// Writes `report` as a warning through [`crate::diag::report`].
    pub(super) fn emit(&self, report: &Report) {
        #[cfg(test)]
        crate::checkpoint::noted(
            crate::checkpoint::Observed::Reported,
            crate::checkpoint::Key::address(self),
            || report.to_string(),
        );
        crate::diag::report(crate::diag::Level::Warn, || report.to_string());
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
    reports: Vec<Report>,
    unregister: bool,
    /// The work ended with nothing reported; its owner scope reports it.
    unreported: Option<Unreported>,
    wake_task: bool,
    /// Application callbacks, destroyed last.
    discarded: Vec<RenderCallbacks>,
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
    /// The path its reports name.
    path: Arc<str>,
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
    /// Registered by [`WhileOpen`] at the start of each poll, and only there.
    task: Arc<AtomicWaker>,
    /// [`WhileOpen`] polls the task now, and the thread did not unwind when
    /// that poll began.
    polled: AtomicBool,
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
                    let waited = open.close(ended, &mut outbox);
                    match reports_for_end(&self.path, ended) {
                        Told::Nobody => {}
                        Told::Now(report) => outbox.reports.push(report),
                        Told::Owner => {
                            outbox.unreported = Some(Unreported {
                                generations: 1,
                                waited,
                            });
                        }
                    }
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
    /// deliveries, reports, the wake-up of the task, and application
    /// destructors last, under the destructor policy of
    /// [`crate::owner::finish_all`].
    fn flush(&self, outbox: Outbox) {
        let Outbox {
            deliveries,
            reports,
            unregister,
            unreported,
            wake_task,
            discarded,
        } = outbox;
        if unregister {
            let mut registry = self.runtime.registry();
            if let Some(unreported) = unreported {
                registry
                    .ended
                    .entry(self.owner)
                    .or_default()
                    .add(unreported);
            }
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
        for report in &reports {
            self.runtime.emit(report);
        }
        if wake_task {
            self.task.wake();
        }
        crate::owner::finish_all(discarded.into_iter().map(|template| move || drop(template)));
        #[cfg(test)]
        self.runtime.transitioned();
    }

    fn is_closed(&self) -> bool {
        matches!(*self.lock_state().state, State::Closed)
    }

    /// Ends the work once its task is gone: as [`Ended::TaskPanicked`] when
    /// the thread unwinds inside a poll of the task that began while it did
    /// not, so that the panic began inside that poll; otherwise as
    /// [`Ended::TaskLost`].
    fn task_gone(&self) {
        let ended = if self.polled.load(Ordering::Relaxed) && std::thread::panicking() {
            Ended::TaskPanicked
        } else {
            Ended::TaskLost
        };
        let _ = self.step(|_, _| Step::<()>::Close(ended));
    }

    /// Ends the work as stopped with its owner and wakes its task, so that
    /// a runtime that still runs completes [`WhileOpen`]; the owner scope
    /// destroys or leaves the task itself, as [`StaticRuntime::scope_closed`]
    /// says. With [`Teardown::Forget`] the application callbacks that the
    /// work leaves when it ends are left undestroyed.
    fn owner_stopped(&self, teardown: Teardown) {
        let (_, mut outbox) = self.locked(|_, out| {
            out.wake_task = true;
            Step::<()>::Close(Ended::OwnerStopped)
        });
        if teardown == Teardown::Forget {
            std::mem::forget(std::mem::take(&mut outbox.discarded));
        }
        self.flush(outbox);
    }
}

/// What a caller arriving at an open work receives.
enum Joining {
    Joined {
        id: u64,
        result: oneshot::Receiver<StaticResult>,
        unused: Option<RenderCallbacks>,
    },
    Refused {
        refusal: NotAdmitted,
        unused: RenderCallbacks,
    },
}

/// Admits a caller that asks for `demand` into an open work, or refuses
/// it: a [`Demand::Request`] caller while the work waits for a render slot
/// that the queue has not handed it, with the refusal of that slot, and
/// otherwise any caller when `policy`, the policy that governs the work, has
/// no waiting unit for it. A [`Demand::Request`] caller that finds the slot
/// handed to the work puts the slot in the state of the work, which no
/// longer waits for it. The callbacks of an admitted caller that arrives
/// while nobody waits and no render runs are offered to the next render;
/// any other admitted caller shares the render of the work.
fn join(
    open: &mut held::Open,
    out: &mut Outbox,
    demand: Demand,
    callbacks: RenderCallbacks,
    policy: Option<&StaticRoutePolicy>,
) -> Joining {
    if let (Turn::AwaitingSlot { ticket }, Demand::Request) = (&mut open.turn, demand) {
        match ticket.redeem_or_refuse() {
            Ok(slot) => {
                open.render_slot = Some(slot);
                open.turn = Turn::Idle;
            }
            Err(refusal) => {
                return Joining::Refused {
                    refusal: NotAdmitted::Capacity(refusal),
                    unused: callbacks,
                };
            }
        }
    }
    let offers = match open.turn {
        Turn::Idle | Turn::AwaitingSlot { .. } | Turn::Abandoning => open.callers.is_empty(),
        Turn::Rendering => false,
    };
    let waiting = match policy.map(StaticRoutePolicy::waiter).transpose() {
        Ok(waiting) => waiting,
        Err(refusal) => {
            return Joining::Refused {
                refusal: NotAdmitted::Capacity(refusal),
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
    /// The path the reports of a work this caller creates name.
    pub(super) path: Arc<str>,
    pub(super) demand: Demand,
    /// The policy that governs a work this caller creates.
    pub(super) policy: Option<StaticRoutePolicy>,
    /// The regeneration streams the route declares.
    pub(super) streams: usize,
    /// The request scope that would own a work this caller creates, as
    /// [`crate::entry::work_scope`] finds it.
    pub(super) owner: Result<ScopeId, RequestAccessError>,
    pub(super) callbacks: RenderCallbacks,
}

pub(super) enum Admission {
    /// A new work was registered; the caller spawns its task with its own
    /// callbacks.
    Started {
        caller: StaticCaller,
        seat: TaskSeat,
        callbacks: RenderCallbacks,
    },
    /// The caller joined an open work; callbacks the work does not use come
    /// back.
    Joined {
        caller: StaticCaller,
        unused: Option<RenderCallbacks>,
    },
    /// The caller was refused for capacity; [`StaticRuntime::admit`] names
    /// the refusals.
    Refused {
        refusal: NotAdmitted,
        unused: RenderCallbacks,
    },
    /// No work of the key was open, and the caller's thread has no open
    /// request scope to own a new one: `error` says why.
    Unowned {
        error: RequestAccessError,
        unused: RenderCallbacks,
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
    /// An open work admits or refuses a caller as [`join`] says; whether the
    /// caller's thread has a request scope does not change what it answers. A
    /// new work is registered only under the request scope `entry.owner` names,
    /// and ends when that scope closes; without one the caller is
    /// [`Admission::Unowned`], before any unit is taken. A new work is governed
    /// by `entry.policy`; it is not registered when that policy has no waiting
    /// unit for its creator, then when it has fewer stream units than
    /// `entry.streams`.
    pub(super) fn admit(self: &Arc<Self>, entry: Entry) -> Admission {
        let Entry {
            key,
            path,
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
                    refusal: NotAdmitted::Capacity(refusal),
                    unused: callbacks,
                };
            }
        };
        let (open, id, result) =
            held::Open::fresh(demand, waiting, Streams::reserved(streams, stream_units));
        let work = Arc::new(StaticWork {
            key,
            path,
            owner,
            runtime: self.clone(),
            policy,
            regenerates: streams > 0,
            state: Mutex::new(State::Open(Box::new(open))),
            task: Arc::default(),
            polled: AtomicBool::new(false),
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
        self.started.fetch_add(1, Ordering::Relaxed);
        drop(entries);
        #[cfg(test)]
        self.transitioned();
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
    /// Ends the open works `scope` owns, as [`StaticWork::owner_stopped`]
    /// says with `teardown`, then reports the works it owned that ended with
    /// nothing reported, as [`scope_report`] says. Each work ends, and the
    /// report is made, in one batch under the destructor policy of
    /// [`crate::owner::finish_all`], the report last: a panic while one work
    /// ends neither keeps the others open nor skips the report. Once a work
    /// ended, a step of its own in the same batch destroys its task on this
    /// thread, as [`WhileOpen`] says, with [`Teardown::Destroy`], and leaves
    /// it undestroyed, out of the slots of this thread, with
    /// [`Teardown::Forget`].
    fn scope_closed(&self, scope: ScopeId, end: ScopeEnd, teardown: Teardown) {
        let owned = self.registry().by_owner.remove(&scope).unwrap_or_default();
        let report = move || {
            let ended = self.registry().ended.remove(&scope).unwrap_or_default();
            if let Some(report) = scope_report(end, ended) {
                self.emit(&report);
            }
        };
        crate::owner::finish_all(
            owned
                .iter()
                .filter_map(|work| work.upgrade())
                .flat_map(|work| {
                    let task_of = work.clone();
                    [
                        Box::new(move || work.owner_stopped(teardown)) as Box<dyn FnOnce() + '_>,
                        Box::new(move || match teardown {
                            Teardown::Destroy => TaskSlot::end_task_of(&task_of),
                            Teardown::Forget => TaskSlot::forget_task_of(&task_of),
                        }),
                    ]
                })
                .chain([Box::new(report) as Box<dyn FnOnce() + '_>]),
        );
    }
}

/// The generation task of a work, held on the thread that registered the
/// work: the thread of its owner scope, which ends the work. [`WhileOpen`]
/// polls it from the runtime of that thread.
struct TaskSlot {
    work: Arc<StaticWork>,
    /// Empty while [`WhileOpen`] polls the task, and once it was destroyed.
    task: RefCell<Option<Pin<Box<dyn Future<Output = Closed>>>>>,
}

/// The tasks of the works registered on one thread, by work.
struct TaskSlots(RefCell<HashMap<*const StaticWork, Rc<TaskSlot>>>);

impl Drop for TaskSlots {
    /// The tasks of works whose owner scope never closed are left rather
    /// than destroyed while the thread-local values of the thread are
    /// destroyed.
    fn drop(&mut self) {
        std::mem::forget(std::mem::take(self.0.get_mut()));
    }
}

thread_local! {
    static TASK_SLOTS: TaskSlots = TaskSlots(RefCell::new(HashMap::new()));
}

impl TaskSlot {
    /// Ends the task of `work`, if this thread holds it.
    fn end_task_of(work: &Arc<StaticWork>) {
        let slot = TASK_SLOTS
            .try_with(|slots| slots.0.borrow().get(&Arc::as_ptr(work)).cloned())
            .ok()
            .flatten();
        if let Some(slot) = slot {
            slot.end();
        }
    }

    /// Removes the slot of `work` from the slots of this thread, if this
    /// thread holds it, and leaves its task undestroyed.
    fn forget_task_of(work: &Arc<StaticWork>) {
        let slot = TASK_SLOTS
            .try_with(|slots| slots.0.borrow_mut().remove(&Arc::as_ptr(work)))
            .ok()
            .flatten();
        if let Some(slot) = slot {
            let task = slot.task.borrow_mut().take();
            #[cfg(test)]
            let task = task.inspect(|_| work.runtime.task_over());
            std::mem::forget(task);
        }
    }

    /// Removes this slot from the slots of its thread, then destroys the
    /// task it holds under the destructor policy of
    /// [`crate::owner::finish_all`].
    fn end(&self) {
        let key: *const StaticWork = Arc::as_ptr(&self.work);
        let removed = TASK_SLOTS
            .try_with(|slots| {
                let mut slots = slots.0.borrow_mut();
                let ours = slots
                    .get(&key)
                    .is_some_and(|slot| std::ptr::eq(Rc::as_ptr(slot), self));
                if ours { slots.remove(&key) } else { None }
            })
            .ok()
            .flatten();
        destroy(self.task.borrow_mut().take());
        drop(removed);
    }
}

/// Destroys a task under the destructor policy of
/// [`crate::owner::finish_all`].
fn destroy(task: Option<Pin<Box<dyn Future<Output = Closed>>>>) {
    crate::owner::finish_all([move || drop(task)]);
}

/// A task taken out of its slot for one poll; destroyed as [`destroy`]
/// does unless it is put back.
struct Polling(Option<Pin<Box<dyn Future<Output = Closed>>>>);

impl Drop for Polling {
    fn drop(&mut self) {
        destroy(self.0.take());
    }
}

/// Polls the generation task of a work while the work is open. The task is
/// held in a [`TaskSlot`] on the thread that registered the work, and this
/// future holds only a weak handle on it, so that the task is destroyed on
/// that thread whether or not the runtime that runs this future still runs:
/// by the poll in which the task or its work ends, by the drop of this
/// future, and by the owner scope of the work when it closes with
/// [`Teardown::Destroy`], as [`StaticRuntime::scope_closed`] says. Each
/// destroys it under the destructor policy of [`crate::owner::finish_all`].
/// An owner scope that closes with [`Teardown::Forget`] leaves the task
/// undestroyed. A runtime of ntex 4 that stops destroys this future before
/// the scope of its thread closes, under Neon in the drop of its `Runtime`
/// and under Tokio in the drop of its `LocalSet`.
///
/// This is the only poll of the task. It registers the waker of the task,
/// clears [`held::Open::left_since_poll`] and marks the work as polled while
/// it polls the task, so that a panic that begins inside that poll ends the
/// work as [`Ended::TaskPanicked`] before it leaves this poll, whether the
/// task drops its seat while it unwinds or the panic reaches this poll
/// first; the panic is not caught.
pub(super) struct WhileOpen {
    slot: rc::Weak<TaskSlot>,
}

impl WhileOpen {
    /// The task `run` makes of `seat`, held on this thread and polled while
    /// the work of `seat` is open.
    pub(super) fn new<F: Future<Output = Closed> + 'static>(
        seat: TaskSeat,
        run: impl FnOnce(TaskSeat) -> F,
    ) -> Self {
        let work = seat.work.clone();
        let task: Pin<Box<dyn Future<Output = Closed>>> = Box::pin(run(seat));
        #[cfg(test)]
        let task = CountedTask::boxed(&work.runtime, task);
        let slot = Rc::new(TaskSlot {
            work,
            task: RefCell::new(Some(task)),
        });
        let held = Rc::downgrade(&slot);
        let replaced =
            TASK_SLOTS.with(|slots| slots.0.borrow_mut().insert(Arc::as_ptr(&slot.work), slot));
        drop(replaced);
        Self { slot: held }
    }
}

impl Future for WhileOpen {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Some(slot) = self.slot.upgrade() else {
            return Poll::Ready(());
        };
        let mut taken = Polling(slot.task.borrow_mut().take());
        let Some(task) = taken.0.as_mut() else {
            return Poll::Ready(());
        };
        let work = &slot.work;
        // Registered before the mark is cleared, so that a caller that leaves
        // on another thread in between finds the waker and wakes the task.
        work.task.register(cx.waker());
        let _ = work.step(|open, _| {
            open.left_since_poll = false;
            Step::Stay(())
        });
        let polled = {
            let _panic = PanicOfThePoll::watch(work);
            task.as_mut().poll(cx)
        };
        match polled {
            Poll::Pending if !slot.work.is_closed() => {
                *slot.task.borrow_mut() = taken.0.take();
                Poll::Pending
            }
            Poll::Pending | Poll::Ready(Closed(())) => {
                drop(taken);
                slot.end();
                Poll::Ready(())
            }
        }
    }
}

/// A generation task that [`Works::tasks`] counts until it is destroyed.
#[cfg(test)]
struct CountedTask {
    task: Pin<Box<dyn Future<Output = Closed>>>,
    /// Declared after `task`, so that it is dropped once the destructors of
    /// the task have run.
    _counted: TaskCounted,
}

#[cfg(test)]
impl CountedTask {
    /// `task`, counted from now on.
    fn boxed(
        runtime: &Arc<StaticRuntime>,
        task: Pin<Box<dyn Future<Output = Closed>>>,
    ) -> Pin<Box<dyn Future<Output = Closed>>> {
        runtime.tasks.fetch_add(1, Ordering::SeqCst);
        Box::pin(Self {
            task,
            _counted: TaskCounted(Arc::downgrade(runtime)),
        })
    }
}

#[cfg(test)]
impl Future for CountedTask {
    type Output = Closed;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Closed> {
        self.task.as_mut().poll(cx)
    }
}

/// Ends the count of a [`CountedTask`] when it is dropped; it does not hold
/// the runtime.
#[cfg(test)]
struct TaskCounted(Weak<StaticRuntime>);

#[cfg(test)]
impl Drop for TaskCounted {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.upgrade() {
            runtime.task_over();
        }
    }
}

impl Drop for WhileOpen {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.upgrade() {
            slot.end();
        }
    }
}

/// Marks `work` as polled for one poll of its task that begins while the
/// thread does not unwind; a panic that leaves that poll ends the work as
/// [`StaticWork::task_gone`] says, if the seat has not ended it already.
struct PanicOfThePoll<'a> {
    work: &'a StaticWork,
    watching: bool,
}

impl<'a> PanicOfThePoll<'a> {
    fn watch(work: &'a StaticWork) -> Self {
        let watching = !std::thread::panicking();
        work.polled.store(watching, Ordering::Relaxed);
        Self { work, watching }
    }
}

impl Drop for PanicOfThePoll<'_> {
    fn drop(&mut self) {
        if self.watching && std::thread::panicking() {
            self.work.task_gone();
        }
        self.work.polled.store(false, Ordering::Relaxed);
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
        Pin::new(&mut self.get_mut().result).poll(cx).map(|result| {
            result.unwrap_or_else(|_| {
                Err(StaticPolicyError::Render("static render was cancelled".to_owned()).into())
            })
        })
    }
}

impl Drop for StaticCaller {
    fn drop(&mut self) {
        let id = self.id;
        let (_, outbox) = self.work.visit((), |open, out, ()| {
            if open.callers.remove(id) {
                open.left_since_poll = true;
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
    /// them; `for_startup` holds when a [`Demand::Startup`] caller waits.
    Render {
        callbacks: Option<Box<RenderCallbacks>>,
        for_startup: bool,
    },
    /// Nothing is wanted, or the policy refused a render slot; in the second
    /// case the callers received the refusal, and a refresh that was due, if
    /// any, was dropped.
    Nothing,
}

/// The generation task's handle on its work: the steps of the task, each
/// allowed in some turns only; a step out of its turn ends the work as
/// interrupted. Dropping the seat while the work is open ends it as
/// [`StaticWork::task_gone`] says.
pub(super) struct TaskSeat {
    work: Arc<StaticWork>,
}

impl Drop for TaskSeat {
    fn drop(&mut self) {
        self.work.task_gone();
    }
}

impl TaskSeat {
    /// The request scope that owns the work.
    pub(super) fn owner(&self) -> ScopeId {
        self.work.owner
    }

    /// Ready when a render is wanted. A work with nothing wanted and nothing
    /// subscribed ends here.
    pub(super) fn poll_wanted(&self) -> Poll<Result<(), Closed>> {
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
    /// the [`Demand::Request`] callers are refused, unless the queue has
    /// already handed the place a slot, and the others wait.
    pub(super) fn poll_begin(&self) -> Poll<Result<Begin, Closed>> {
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
                        Taken::Queued { mut ticket } => {
                            if open.callers.requests_wait() {
                                match ticket.redeem_or_refuse() {
                                    Ok(slot) => {
                                        open.render_slot = Some(slot);
                                        return Step::Stay(Poll::Ready(begin(open)));
                                    }
                                    Err(refusal) => {
                                        out.reports.extend(refusal.report());
                                        open.callers.refuse_requests(&refusal.error(), out);
                                    }
                                }
                            }
                            if open.callers.is_empty() {
                                open.offered.withdraw(&mut out.discarded);
                            }
                            open.turn = Turn::AwaitingSlot { ticket };
                            Step::Stay(Poll::Pending)
                        }
                        Taken::Refused(refusal) => {
                            out.reports.extend(refusal.report());
                            open.callers.deliver(&Err(refusal.error().into()), out);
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
    pub(super) fn poll_abandoned(&self) -> Poll<Result<(), Closed>> {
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

    /// Hands the result of the render to every caller and reports it, as
    /// [`reports_for`] says; the render slot returns.
    pub(super) fn deliver(&self, rendered: Rendered) -> Result<(), Closed> {
        let path = &self.work.path;
        self.work.step(|open, out| match open.turn {
            Turn::Rendering => {
                out.reports.extend(reports_for(path, &rendered));
                open.callers.deliver(&rendered.result, out);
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
        for_startup: open.callers.startup_waits(),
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
    /// The spelling the entry is registered under, below the canonical
    /// path of the directory of its anchor.
    pub(super) key: PathBuf,
    /// The address of the work behind the entry, equal for every entry of
    /// one work.
    pub(super) work: usize,
    /// Whether the work waits for a render slot; [`join`] says what a
    /// [`Demand::Request`] caller that arrives meanwhile receives.
    pub(super) awaiting_slot: bool,
    /// The admitted callers the work holds for a result whose receiver of
    /// the result still exists.
    pub(super) callers: usize,
    /// A caller left the work after the last poll of its task began.
    pub(super) left_since_poll: bool,
}

/// How the static works of a runtime stand, as [`StaticRuntime::works`]
/// reads it.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Works {
    /// The open works, in no particular order.
    pub(crate) open: Vec<OpenWork>,
    /// The generation tasks of the runtime that were made and are neither
    /// destroyed nor left undestroyed by a scope that closes.
    pub(crate) tasks: usize,
}

/// One open work of [`Works`].
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenWork {
    /// Each spelling the work is registered under, as [`WorkSnapshot::key`]
    /// says.
    keys: Vec<PathBuf>,
    /// As [`WorkSnapshot::callers`].
    callers: usize,
    /// As [`WorkSnapshot::awaiting_slot`].
    awaiting_slot: bool,
    /// As [`WorkSnapshot::left_since_poll`].
    left_since_poll: bool,
}

#[cfg(test)]
impl Works {
    /// The admitted callers of the open works, each work counted once.
    pub(crate) fn callers(&self) -> usize {
        self.open.iter().map(|work| work.callers).sum()
    }

    /// Whether one open work holds exactly `callers` admitted callers.
    pub(crate) fn a_work_holds(&self, callers: usize) -> bool {
        self.open.iter().any(|work| work.callers == callers)
    }

    /// This read narrowed to the works registered under a spelling below
    /// `root`; the generation tasks stay those of the whole runtime.
    pub(crate) fn below(&self, root: &std::path::Path) -> Works {
        Works {
            open: self
                .open
                .iter()
                .filter(|work| work.keys.iter().any(|key| key.starts_with(root)))
                .cloned()
                .collect(),
            tasks: self.tasks,
        }
    }

    /// Whether one open work holds no admitted caller and no caller left it
    /// after the last poll of its task began.
    pub(crate) fn a_deserted_work_is_polled(&self) -> bool {
        self.open
            .iter()
            .any(|work| work.callers == 0 && !work.left_since_poll)
    }

    /// Whether an open work waits for a render slot.
    pub(crate) fn awaiting_slot(&self) -> bool {
        self.open.iter().any(|work| work.awaiting_slot)
    }

    /// Whether no work is open and no generation task is left.
    pub(crate) fn ended(&self) -> bool {
        self.open.is_empty() && self.tasks == 0
    }
}

#[cfg(all(test, unix))]
impl StaticRuntime {
    /// How many works this runtime has registered.
    pub(super) fn works_started(&self) -> usize {
        self.started.load(Ordering::Relaxed)
    }

    /// The request scopes whose ended works are still to be reported.
    pub(super) fn unreported_scopes(&self) -> usize {
        self.registry().ended.len()
    }
}

#[cfg(test)]
impl StaticRuntime {
    /// The admitted callers that the open works of this runtime hold, for a
    /// specification outside this module.
    pub(crate) fn waiting_callers(&self) -> usize {
        self.works().callers()
    }

    /// Waits until the open works of this runtime hold at least `callers`
    /// admitted callers, by [`StaticRuntime::waiting_callers`], as
    /// [`StaticRuntime::until`] reads them.
    pub(crate) async fn until_waiting_callers(&self, callers: usize) {
        self.until(|works| works.callers() >= callers).await;
    }

    /// How the works of this runtime stand.
    pub(crate) fn works(&self) -> Works {
        let mut open: Vec<(usize, OpenWork)> = Vec::new();
        for row in self.snapshot() {
            match open.iter_mut().find(|(work, _)| *work == row.work) {
                Some((_, work)) => work.keys.push(row.key),
                None => open.push((
                    row.work,
                    OpenWork {
                        keys: vec![row.key],
                        callers: row.callers,
                        awaiting_slot: row.awaiting_slot,
                        left_since_poll: row.left_since_poll,
                    },
                )),
            }
        }
        Works {
            open: open.into_iter().map(|(_, work)| work).collect(),
            tasks: self.tasks.load(Ordering::SeqCst),
        }
    }

    /// Waits until `holds` holds for [`StaticRuntime::works`], read at the
    /// first poll and again after each transition of a work of this
    /// runtime, and returns the read for which it held.
    pub(crate) async fn until(&self, mut holds: impl FnMut(&Works) -> bool) -> Works {
        std::future::poll_fn(|cx| {
            // The waker is left before the works are read, so a transition
            // that ends after the read wakes it.
            self.transitions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(cx.waker().clone());
            let works = self.works();
            if holds(&works) {
                Poll::Ready(works)
            } else {
                Poll::Pending
            }
        })
        .await
    }

    /// Counts the end of a generation task of this runtime, as
    /// [`Works::tasks`] says, as a transition.
    fn task_over(&self) {
        self.tasks.fetch_sub(1, Ordering::SeqCst);
        self.transitioned();
    }

    /// Wakes the waits of [`StaticRuntime::until`] after a transition of a
    /// work of this runtime.
    fn transitioned(&self) {
        let waiting = std::mem::take(
            &mut *self
                .transitions
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for waker in waiting {
            waker.wake();
        }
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
                let (awaiting_slot, callers, left_since_poll) =
                    entry.upgrade().map_or((false, 0, false), |work| {
                        work.visit((), |open, _, ()| {
                            (
                                matches!(open.turn, Turn::AwaitingSlot { .. }),
                                open.callers.reachable(),
                                open.left_since_poll,
                            )
                        })
                        .0
                        .unwrap_or((false, 0, false))
                    });
                WorkSnapshot {
                    key: key.0.root().directory().canonical().join(key.1),
                    work: entry.as_ptr().addr(),
                    awaiting_slot,
                    callers,
                    left_since_poll,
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
