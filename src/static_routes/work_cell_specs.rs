//! The state of one static work, driven step by step without a runtime: the
//! callers are real result channels, the callbacks are stubs that record
//! where they are destroyed, and the policy has real permit pools.

use super::*;
use crate::static_routes::outcome_fixture::PolicyErrorValue;
use crate::static_routes::{RenderedPage, StaticOutcome, StaticStorageLimits, StaticWorkLimits};
use lets_expect::*;
use std::cell::Cell;

thread_local! {
    /// How many work states this thread holds locked.
    static STEPPING: Cell<usize> = const { Cell::new(0) };
}

/// Marks the thread as holding the state lock of a work while it lives.
pub(super) struct Stepping(());

impl Stepping {
    pub(super) fn enter() -> Self {
        STEPPING.with(|stepping| stepping.set(stepping.get() + 1));
        Self(())
    }
}

impl Drop for Stepping {
    fn drop(&mut self) {
        STEPPING.with(|stepping| stepping.set(stepping.get() - 1));
    }
}

/// Where the callbacks of one specification were destroyed.
#[derive(Debug, Default)]
struct Destroyed {
    under_a_lock: usize,
    outside_the_locks: usize,
}

/// A capture of application callbacks that records where it is destroyed.
struct Capture {
    log: Arc<Mutex<Destroyed>>,
    runtime: Weak<StaticRuntime>,
    panics: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let registry_locked = self.runtime.upgrade().is_some_and(|runtime| {
            matches!(
                runtime.work.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        });
        let locked = STEPPING.with(Cell::get) > 0 || registry_locked;
        {
            let mut log = self.log.lock().unwrap();
            if locked {
                log.under_a_lock += 1;
            } else {
                log.outside_the_locks += 1;
            }
        }
        if self.panics {
            // Unwinds without the panic hook, so that the report of a run
            // shows only the panics a specification does not expect.
            std::panic::resume_unwind(Box::new("a destructor of application callbacks panics"));
        }
    }
}

/// A render that published its page.
fn published() -> Rendered {
    Rendered {
        result: Ok(StaticOutcome::Published),
        page_published: true,
        page_unread: None,
        regeneration_unavailable: false,
    }
}

fn callbacks(capture: Capture) -> RenderCallbacks {
    RenderCallbacks {
        render: Box::new(move |_| {
            let _capture = &capture;
            Box::pin(async {
                Err(StaticPolicyError::Render("the cell does not render".to_owned()).into())
            })
        }),
    }
}

/// What the work is doing, as a specification names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Position {
    Idle,
    AwaitingSlot,
    Rendering,
    Abandoning,
    Closed,
}

/// Declares an enumeration of the cell table and its `ALL`, which holds
/// every variant in the order of declaration. Both come from one list of
/// variants, so a variant outside `ALL` cannot be written.
macro_rules! table {
    ($(#[$meta:meta])* enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum $name {
            $($(#[$variant_meta])* $variant,)+
        }

        impl $name {
            const ALL: &'static [$name] = &[$($name::$variant,)+];
        }
    };
}

table! {
    /// Where a work stands before the event of a cell.
    enum Standing {
        /// Its creator, a request, waits; the task has not run.
        Fresh,
        /// Its creator, a page of startup generation, waits; the task has
        /// not run.
        FreshForStartup,
        /// Fresh for startup, and a request joined it.
        FreshForStartupWithARequest,
        /// Its creator left before the task ran.
        Deserted,
        /// A render was published and subscribed; nobody waits.
        Resting,
        /// Resting, and a caller arrived and offered its callbacks.
        Offered,
        /// Resting, and a page of startup generation arrived and offered its
        /// callbacks.
        OfferedByAStartupPage,
        /// Resting, and a subscription fired.
        RefreshDue,
        /// Resting, a subscription fired and another work holds the only
        /// render slot.
        AwaitingSlotForRefresh,
        /// Awaiting a slot for a refresh, and the slot the other work held
        /// returned; the task has not looked for it yet.
        AwaitingSlotGranted,
        /// Fresh for startup, and the task began the render while another
        /// work held the only render slot.
        AwaitingSlotForStartup,
        /// Awaiting a slot for startup, and the slot the other work held
        /// returned; the task has not looked for it yet.
        AwaitingSlotForStartupGranted,
        /// Handed the slot it awaits for a refresh, and a request joined it;
        /// the task has not begun the render.
        HandedTheSlotAndJoinedByARequest,
        /// Handed the slot it awaits for startup, a request joined it, and
        /// the page of startup generation left; the task has not begun the
        /// render.
        HandedTheSlotForARequestThatJoined,
        /// Handed the slot for a request that joined, and that request left
        /// too; the task has not looked for the slot since.
        HandedTheSlotAndLeftByTheRequestThatJoined,
        /// The render of a route with regeneration runs for its creator.
        Rendering,
        /// The render of a route without regeneration runs for its creator.
        RenderingAbandonable,
        /// The creator of a route without regeneration left and its render was
        /// given up.
        Abandoning,
        /// The creator left and the task ended the work.
        Closed,
    }
}

table! {
    /// The render slots of the policy when the event of a cell comes.
    enum Pool {
        /// The policy has one render slot, and nothing outside the work
        /// takes it before the event.
        Free,
        /// The policy has one render slot, and another work takes it before
        /// the event, unless it is already in use.
        HeldByAnotherWork,
        /// The policy has no render slot: a render limit of zero.
        WithoutSlots,
    }
}

impl Pool {
    /// Whether a work reaches `standing` under this pool. Without a render
    /// slot no render begins, so a work stands only where no render has
    /// begun.
    fn reaches(self, standing: Standing) -> bool {
        use Standing::*;
        match standing {
            Fresh | FreshForStartup | FreshForStartupWithARequest | Deserted | Closed => true,
            Resting
            | Offered
            | OfferedByAStartupPage
            | RefreshDue
            | AwaitingSlotForRefresh
            | AwaitingSlotGranted
            | AwaitingSlotForStartup
            | AwaitingSlotForStartupGranted
            | HandedTheSlotAndJoinedByARequest
            | HandedTheSlotForARequestThatJoined
            | HandedTheSlotAndLeftByTheRequestThatJoined
            | Rendering
            | RenderingAbandonable
            | Abandoning => self != Pool::WithoutSlots,
        }
    }
}

table! {
    /// The event of a cell: something a caller or the task does.
    enum Event {
        ARequestArrives,
        /// A page of startup generation arrives.
        AStartupPageArrives,
        /// A request arrives while other works hold every waiting unit.
        ARequestArrivesWithoutWaitingCapacity,
        /// A request arrives while other works hold every stream unit.
        ARequestArrivesWithoutStreamCapacity,
        /// A request arrives while other works hold every waiting unit and
        /// every stream unit.
        ARequestArrivesWithoutWaitingOrStreamCapacity,
        /// A request arrives on a thread without a request scope.
        ARequestArrivesWithoutAScope,
        /// A page of startup generation arrives on a thread without a request
        /// scope.
        AStartupPageArrivesWithoutAScope,
        /// A request arrives on a thread without a request scope while other
        /// works hold every waiting unit.
        ARequestArrivesWithoutAScopeOrWaitingCapacity,
        ItsCallersLeave,
        /// The request scope that owns the work closes.
        TheOwnerScopeCloses,
        TheTaskIsLost,
        /// Every installed regeneration stream ends.
        TheStreamsEnd,
        TheTaskWaitsForDemand,
        ASubscriptionFires,
        TheTaskBeginsARender,
        TheTaskChecksForAbandonment,
        TheGivenUpRenderIsDropped,
        ThePublicationTakesTheSlot,
        /// The task installs the one stream its route declares.
        TheTaskInstallsAStream,
        /// The route provides no parameters to its stream factories.
        TheTaskInstallsNoStream,
        TheTaskDeliversARender,
    }
}

/// Whether the task step of a cell belongs to another turn of the work:
/// such a step ends the work as interrupted. External events and the steps
/// of an ended work are never out of turn.
fn out_of_turn(standing: Standing, event: Event) -> bool {
    use Standing::*;
    let turn = match standing {
        Fresh
        | FreshForStartup
        | FreshForStartupWithARequest
        | Deserted
        | Resting
        | Offered
        | OfferedByAStartupPage
        | RefreshDue
        | HandedTheSlotAndJoinedByARequest
        | HandedTheSlotForARequestThatJoined
        | HandedTheSlotAndLeftByTheRequestThatJoined => Position::Idle,
        AwaitingSlotForRefresh
        | AwaitingSlotGranted
        | AwaitingSlotForStartup
        | AwaitingSlotForStartupGranted => Position::AwaitingSlot,
        Rendering | RenderingAbandonable => Position::Rendering,
        Abandoning => Position::Abandoning,
        Closed => return false,
    };
    let allowed: &[Position] = match event {
        Event::ARequestArrives
        | Event::AStartupPageArrives
        | Event::ARequestArrivesWithoutWaitingCapacity
        | Event::ARequestArrivesWithoutStreamCapacity
        | Event::ARequestArrivesWithoutWaitingOrStreamCapacity
        | Event::ARequestArrivesWithoutAScope
        | Event::AStartupPageArrivesWithoutAScope
        | Event::ARequestArrivesWithoutAScopeOrWaitingCapacity
        | Event::ItsCallersLeave
        | Event::TheOwnerScopeCloses
        | Event::TheTaskIsLost
        | Event::TheStreamsEnd => return false,
        Event::TheTaskWaitsForDemand | Event::ASubscriptionFires => &[Position::Idle],
        Event::TheTaskBeginsARender => &[Position::Idle, Position::AwaitingSlot],
        Event::TheTaskChecksForAbandonment
        | Event::ThePublicationTakesTheSlot
        | Event::TheTaskInstallsAStream
        | Event::TheTaskInstallsNoStream
        | Event::TheTaskDeliversARender => &[Position::Rendering],
        Event::TheGivenUpRenderIsDropped => &[Position::Abandoning],
    };
    !allowed.contains(&turn)
}

/// What an event returned.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    /// The caller started a new work.
    Started,
    /// The caller joined and its callbacks came back unused.
    Shared,
    /// The caller joined and offered its callbacks to the next render.
    Offered,
    /// The caller was refused with this error.
    Refused(PolicyErrorValue),
    /// The caller found no open work and had no request scope to own one.
    Unowned(RequestAccessError),
    Left,
    Lost,
    Ready,
    Pending,
    /// The task renders with the callbacks it holds.
    RenderWithItsCallbacks,
    /// The task renders with callbacks a caller offered.
    RenderWithOfferedCallbacks,
    Nothing,
    Done,
    SlotHandedOver,
    NoSlot,
    Closed,
}

/// What a cell shows after its event, and whether its work was open when
/// the event came.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    /// The work was open when the event came.
    was_open: bool,
    outcome: Outcome,
    /// What the callers of the cell received, in the order they arrived.
    delivered: Vec<Result<(), PolicyErrorValue>>,
    /// The callers of the cell whose result channel was dropped without a
    /// result.
    lost_channels: usize,
    position: Position,
    /// The records of admitted callers the work holds; none once it has
    /// ended.
    records: usize,
    /// The admitted callers the work holds whose receiver of the result
    /// still exists; none once the work has ended.
    callers: usize,
    /// The callers of the cell that still wait for a result of the work.
    waiting: usize,
    /// The callers of the cell that arrived as pages of startup generation
    /// and still wait for a result of the work.
    startup_waiting: usize,
    offered: bool,
    refresh_due: bool,
    /// An installed regeneration stream of the work has not ended.
    subscribed: bool,
    /// The work is in the registry.
    registered: bool,
    /// A render slot is in use once the slots the cell held outside the work
    /// returned: the work holds the slot, or the queue handed it to the
    /// work.
    slot_held: bool,
    /// The waiting units in use, once the values the event handed out are
    /// gone.
    waiting_units: u64,
    /// The stream units in use, once the values the event handed out are
    /// gone.
    stream_units: u64,
    /// Callbacks the event destroyed.
    discarded: usize,
}

/// One work driven by hand, with what its callers and its task hold.
struct Bench {
    root: crate::tests::support::root::TempRoot,
    runtime: Arc<StaticRuntime>,
    policy: StaticRoutePolicy,
    log: Arc<Mutex<Destroyed>>,
    work: Option<Arc<StaticWork>>,
    seat: Option<TaskSeat>,
    callers: Vec<StaticCaller>,
    /// The work and the number of each caller that arrived as a page of
    /// startup generation.
    startup_callers: Vec<(usize, u64)>,
    delivered: Vec<Result<(), PolicyErrorValue>>,
    /// The callers of the cell whose result channel was dropped without a
    /// result.
    lost_channels: usize,
    /// The callbacks the task renders with.
    task_callbacks: Option<RenderCallbacks>,
    /// Render slots held outside the work: by a publication or another work.
    slots: Vec<Permit>,
    /// Waiting and stream units held by other works.
    units: Vec<Permit>,
    /// The markers of the regeneration streams the task installed.
    streams: Vec<StreamEnd>,
    /// What an event handed out that the cell drops after it is seen.
    returned: Vec<Box<dyn std::any::Any>>,
    /// The request scope of the thread, which owns the works it starts.
    /// Dropped last, after every value the work handed out.
    scope: Option<crate::RequestScope>,
}

impl Bench {
    fn new(pool: Pool) -> Self {
        let root = crate::tests::support::root::TempRoot::new("work_cell");
        let renders = match pool {
            Pool::Free | Pool::HeldByAnotherWork => 1,
            Pool::WithoutSlots => 0,
        };
        let policy = futures::executor::block_on(StaticRoutePolicy::open(
            &*root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new()
                .with_renders(renders)
                .with_waiters(4)
                .with_subscriptions(2),
        ))
        .unwrap();
        Self {
            root,
            runtime: Arc::new(StaticRuntime::default()),
            policy,
            log: Arc::default(),
            work: None,
            seat: None,
            callers: Vec::new(),
            startup_callers: Vec::new(),
            delivered: Vec::new(),
            lost_channels: 0,
            task_callbacks: None,
            slots: Vec::new(),
            units: Vec::new(),
            streams: Vec::new(),
            returned: Vec::new(),
            scope: Some(crate::RequestScope::new()),
        }
    }

    fn capture(&self, panics: bool) -> Capture {
        Capture {
            log: self.log.clone(),
            runtime: Arc::downgrade(&self.runtime),
            panics,
        }
    }

    fn admit(&self, regenerates: bool, panics: bool) -> Admission {
        self.admit_owned_by(
            Demand::Request,
            regenerates,
            panics,
            crate::request::executor_scope(),
        )
    }

    fn admit_owned_by(
        &self,
        demand: Demand,
        regenerates: bool,
        panics: bool,
        owner: Result<crate::request::ScopeId, crate::RequestAccessError>,
    ) -> Admission {
        self.runtime.admit(Entry {
            key: StaticWorkKey::of(
                &crate::fs_boundary::SiteRoot::existing(&self.root).unwrap(),
                &crate::path::ArtifactPath::from("/cell").file().clone(),
                None,
            ),
            path: "/cell".into(),
            demand,
            policy: Some(self.policy.clone()),
            streams: usize::from(regenerates),
            owner,
            callbacks: callbacks(self.capture(panics)),
        })
    }

    fn seat(&self) -> &TaskSeat {
        self.seat.as_ref().unwrap()
    }

    fn start(&mut self, regenerates: bool) {
        self.start_for(Demand::Request, regenerates);
    }

    fn start_for(&mut self, demand: Demand, regenerates: bool) {
        let Admission::Started {
            caller,
            seat,
            callbacks,
        } = self.admit_owned_by(demand, regenerates, false, crate::request::executor_scope())
        else {
            panic!("the first caller starts a work");
        };
        self.work = Some(seat.work.clone());
        self.seat = Some(seat);
        self.hold(demand, caller);
        self.task_callbacks = Some(callbacks);
    }

    /// Keeps an admitted caller of the cell, and records whether it arrived
    /// as a page of startup generation.
    fn hold(&mut self, demand: Demand, caller: StaticCaller) {
        if demand == Demand::Startup {
            self.startup_callers
                .push((Arc::as_ptr(&caller.work).addr(), caller.id));
        }
        self.callers.push(caller);
    }

    fn begin(&mut self) {
        assert!(matches!(self.seat().poll_wanted(), Poll::Ready(Ok(()))));
        match self.seat().poll_begin() {
            Poll::Ready(Ok(Begin::Render { callbacks, .. })) => {
                if let Some(callbacks) = callbacks {
                    self.task_callbacks = Some(*callbacks);
                }
            }
            _ => panic!("the task begins a render"),
        }
    }

    /// Takes what the callers received; a caller that received its result
    /// leaves the cell. A caller whose result channel was dropped without a
    /// result is counted from the channel, and receives what the caller
    /// makes of that.
    fn collect(&mut self) {
        let mut waiting = Vec::new();
        for mut caller in std::mem::take(&mut self.callers) {
            let result = match poll(|cx| Pin::new(&mut caller.result).poll(cx)) {
                Poll::Ready(Ok(result)) => result,
                Poll::Ready(Err(oneshot::Canceled)) => {
                    self.lost_channels += 1;
                    // The channel stays dropped, so the caller reads it again.
                    let Poll::Ready(result) = poll(|cx| Pin::new(&mut caller).poll(cx)) else {
                        panic!("a dropped result channel is ready");
                    };
                    result
                }
                Poll::Pending => {
                    waiting.push(caller);
                    continue;
                }
            };
            self.delivered.push(
                result
                    .map(|_| ())
                    .map_err(|failure| PolicyErrorValue::of(&failure.error)),
            );
        }
        self.callers = waiting;
    }

    /// A work at `standing` under `pool`, which [`Pool::reaches`] must allow.
    fn reach(pool: Pool, standing: Standing) -> Self {
        let mut bench = Self::new(pool);
        match standing {
            Standing::Fresh => bench.start(true),
            Standing::Deserted => {
                bench.start(true);
                bench.callers.clear();
            }
            Standing::Resting
            | Standing::Offered
            | Standing::OfferedByAStartupPage
            | Standing::RefreshDue
            | Standing::AwaitingSlotForRefresh
            | Standing::AwaitingSlotGranted
            | Standing::HandedTheSlotAndJoinedByARequest => {
                bench.start(true);
                bench.begin();
                bench.streams = bench.seat().streams_installed().ok().unwrap();
                bench.seat().deliver(published()).ok().unwrap();
                bench.collect();
                match standing {
                    Standing::Offered => {
                        let Admission::Joined { caller, unused } = bench.admit(true, false) else {
                            panic!("a request joins a resting work");
                        };
                        assert!(unused.is_none(), "the request offers its callbacks");
                        bench.callers.push(caller);
                    }
                    Standing::OfferedByAStartupPage => {
                        let Admission::Joined { caller, unused } = bench.admit_owned_by(
                            Demand::Startup,
                            true,
                            false,
                            crate::request::executor_scope(),
                        ) else {
                            panic!("a startup page joins a resting work");
                        };
                        assert!(unused.is_none(), "the startup page offers its callbacks");
                        bench.hold(Demand::Startup, caller);
                    }
                    Standing::RefreshDue => {
                        bench.seat().subscription_fired().ok().unwrap();
                    }
                    Standing::AwaitingSlotForRefresh
                    | Standing::AwaitingSlotGranted
                    | Standing::HandedTheSlotAndJoinedByARequest => {
                        bench.slots.push(bench.policy.render().unwrap());
                        bench.seat().subscription_fired().ok().unwrap();
                        assert!(bench.seat().poll_begin().is_pending());
                        if standing != Standing::AwaitingSlotForRefresh {
                            bench.slots.clear();
                        }
                        if standing == Standing::HandedTheSlotAndJoinedByARequest {
                            let Admission::Joined { caller, unused } = bench.admit(true, false)
                            else {
                                panic!("a request joins a work handed the slot it awaits");
                            };
                            assert!(unused.is_none(), "the request offers its callbacks");
                            bench.callers.push(caller);
                        }
                    }
                    _ => {}
                }
            }
            Standing::FreshForStartup => bench.start_for(Demand::Startup, true),
            Standing::FreshForStartupWithARequest => {
                bench.start_for(Demand::Startup, true);
                let Admission::Joined { caller, .. } = bench.admit(true, false) else {
                    panic!("a request joins a fresh work");
                };
                bench.callers.push(caller);
            }
            Standing::AwaitingSlotForStartup
            | Standing::AwaitingSlotForStartupGranted
            | Standing::HandedTheSlotForARequestThatJoined
            | Standing::HandedTheSlotAndLeftByTheRequestThatJoined => {
                bench.start_for(Demand::Startup, true);
                bench.slots.push(bench.policy.render().unwrap());
                assert!(matches!(bench.seat().poll_wanted(), Poll::Ready(Ok(()))));
                assert!(bench.seat().poll_begin().is_pending());
                if standing != Standing::AwaitingSlotForStartup {
                    bench.slots.clear();
                }
                if standing != Standing::AwaitingSlotForStartup
                    && standing != Standing::AwaitingSlotForStartupGranted
                {
                    let Admission::Joined { caller, .. } = bench.admit(true, false) else {
                        panic!("a request joins a work handed the slot it awaits");
                    };
                    // The page of startup generation that created the work
                    // leaves; the request waits alone.
                    bench.callers.remove(0);
                    bench.callers.push(caller);
                    if standing == Standing::HandedTheSlotAndLeftByTheRequestThatJoined {
                        bench.callers.clear();
                    }
                }
            }
            Standing::Rendering => {
                bench.start(true);
                bench.begin();
            }
            Standing::RenderingAbandonable | Standing::Abandoning => {
                bench.start(false);
                bench.begin();
                if standing == Standing::Abandoning {
                    bench.callers.clear();
                    assert!(matches!(bench.seat().poll_abandoned(), Poll::Ready(Ok(()))));
                }
            }
            Standing::Closed => {
                bench.start(true);
                bench.callers.clear();
                assert!(matches!(bench.seat().poll_wanted(), Poll::Ready(Err(_))));
            }
        }
        if pool == Pool::HeldByAnotherWork {
            bench.slots.extend(bench.policy.render().ok());
        }
        bench.delivered.clear();
        bench.lost_channels = 0;
        *bench.log.lock().unwrap() = Destroyed::default();
        bench
    }

    /// A caller that asks for `demand` arrives on a thread whose outermost
    /// request scope is `owner`.
    fn arrive(
        &mut self,
        demand: Demand,
        owner: Result<crate::request::ScopeId, crate::RequestAccessError>,
    ) -> Outcome {
        match self.admit_owned_by(demand, true, false, owner) {
            Admission::Started {
                caller,
                seat,
                callbacks,
            } => {
                self.hold(demand, caller);
                self.returned.push(Box::new(seat));
                self.returned.push(Box::new(callbacks));
                Outcome::Started
            }
            Admission::Joined { caller, unused } => {
                self.hold(demand, caller);
                let outcome = if unused.is_some() {
                    Outcome::Shared
                } else {
                    Outcome::Offered
                };
                self.returned.push(Box::new(unused));
                outcome
            }
            Admission::Refused { refusal, unused } => {
                self.returned.push(Box::new(unused));
                Outcome::Refused(PolicyErrorValue::of(
                    &self.runtime.not_admitted(&"/cell".into(), refusal),
                ))
            }
            Admission::Unowned { error, unused } => {
                self.returned.push(Box::new(unused));
                Outcome::Unowned(error)
            }
        }
    }

    fn apply(&mut self, event: Event) -> Outcome {
        match event {
            Event::ARequestArrives => {
                self.arrive(Demand::Request, crate::request::executor_scope())
            }
            Event::AStartupPageArrives => {
                self.arrive(Demand::Startup, crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutWaitingCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.waiter().ok()));
                self.arrive(Demand::Request, crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutStreamCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.subscribe(1).ok()));
                self.arrive(Demand::Request, crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutWaitingOrStreamCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.waiter().ok()));
                self.units
                    .extend(std::iter::from_fn(|| self.policy.subscribe(1).ok()));
                self.arrive(Demand::Request, crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutAScope => self.arrive(
                Demand::Request,
                Err(crate::RequestAccessError::MissingScope),
            ),
            Event::AStartupPageArrivesWithoutAScope => self.arrive(
                Demand::Startup,
                Err(crate::RequestAccessError::MissingScope),
            ),
            Event::ARequestArrivesWithoutAScopeOrWaitingCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.waiter().ok()));
                self.arrive(
                    Demand::Request,
                    Err(crate::RequestAccessError::MissingScope),
                )
            }
            Event::ItsCallersLeave => {
                self.callers.clear();
                Outcome::Left
            }
            Event::TheOwnerScopeCloses => {
                self.scope = None;
                Outcome::Done
            }
            Event::TheTaskIsLost => {
                self.seat = None;
                Outcome::Lost
            }
            Event::TheTaskWaitsForDemand => match self.seat().poll_wanted() {
                Poll::Ready(Ok(())) => Outcome::Ready,
                Poll::Ready(Err(_)) => Outcome::Closed,
                Poll::Pending => Outcome::Pending,
            },
            Event::ASubscriptionFires => done(self.seat().subscription_fired()),
            Event::TheStreamsEnd => {
                self.streams.clear();
                Outcome::Done
            }
            Event::TheTaskBeginsARender => self.begin_a_render(),
            Event::TheTaskChecksForAbandonment => match self.seat().poll_abandoned() {
                Poll::Ready(Ok(())) => Outcome::Ready,
                Poll::Ready(Err(_)) => Outcome::Closed,
                Poll::Pending => Outcome::Pending,
            },
            Event::TheGivenUpRenderIsDropped => done(self.seat().render_dropped()),
            Event::ThePublicationTakesTheSlot => match self.seat().take_render_slot() {
                Ok(slot) => {
                    let outcome = if slot.is_some() {
                        Outcome::SlotHandedOver
                    } else {
                        Outcome::NoSlot
                    };
                    self.slots.extend(slot);
                    outcome
                }
                Err(_) => Outcome::Closed,
            },
            Event::TheTaskInstallsAStream => match self.seat().streams_installed() {
                Ok(streams) => {
                    self.streams.extend(streams);
                    Outcome::Done
                }
                Err(_) => Outcome::Closed,
            },
            Event::TheTaskInstallsNoStream => done(self.seat().no_streams_installed()),
            Event::TheTaskDeliversARender => done(self.seat().deliver(published())),
        }
    }

    fn begin_a_render(&mut self) -> Outcome {
        match self.seat().poll_begin() {
            Poll::Ready(Ok(Begin::Render { callbacks, .. })) => {
                let outcome = if callbacks.is_some() {
                    Outcome::RenderWithOfferedCallbacks
                } else {
                    Outcome::RenderWithItsCallbacks
                };
                self.returned.push(Box::new(callbacks));
                outcome
            }
            Poll::Ready(Ok(Begin::Nothing)) => Outcome::Nothing,
            Poll::Ready(Err(_)) => Outcome::Closed,
            Poll::Pending => Outcome::Pending,
        }
    }

    fn is_open(&self) -> bool {
        self.work
            .as_ref()
            .unwrap()
            .visit((), |_, _, ()| ())
            .0
            .is_ok()
    }

    fn see(&mut self, was_open: bool, outcome: Outcome, discarded: usize) -> Seen {
        self.collect();
        let work = self.work.as_ref().unwrap();
        let (position, records, callers, offered, refresh_due, subscribed) = work
            .visit((), |open, _, ()| {
                let position = match open.turn {
                    Turn::Idle => Position::Idle,
                    Turn::AwaitingSlot { .. } => Position::AwaitingSlot,
                    Turn::Rendering => Position::Rendering,
                    Turn::Abandoning => Position::Abandoning,
                };
                (
                    position,
                    open.callers.records(),
                    open.callers.reachable(),
                    open.offered.is_held(),
                    open.refresh_due,
                    open.streams.any_live(),
                )
            })
            .0
            .unwrap_or((Position::Closed, 0, 0, false, false, false));
        let address = Arc::as_ptr(work).addr();
        let waiting = self
            .callers
            .iter()
            .filter(|caller| Arc::ptr_eq(&caller.work, work))
            .count();
        let startup_waiting = self
            .callers
            .iter()
            .filter(|caller| {
                Arc::ptr_eq(&caller.work, work)
                    && self.startup_callers.contains(&(address, caller.id))
            })
            .count();
        let registered = self
            .runtime
            .snapshot()
            .iter()
            .any(|row| row.work == address);
        self.returned.clear();
        self.units.clear();
        self.slots.clear();
        let slot_held = self.policy.renders_in_use() > 0;
        let (waiting_units, stream_units) = self.policy.units_in_use();
        Seen {
            was_open,
            outcome,
            delivered: self.delivered.clone(),
            lost_channels: self.lost_channels,
            position,
            records,
            callers,
            waiting,
            startup_waiting,
            offered,
            refresh_due,
            subscribed,
            registered,
            slot_held,
            waiting_units,
            stream_units,
            discarded,
        }
    }
}

fn done(step: Result<(), Closed>) -> Outcome {
    match step {
        Ok(()) => Outcome::Done,
        Err(_) => Outcome::Closed,
    }
}

fn poll<T>(f: impl FnOnce(&mut Context<'_>) -> Poll<T>) -> Poll<T> {
    f(&mut Context::from_waker(std::task::Waker::noop()))
}

/// The bench of a cell after its event, with what the cell shows.
fn reached(pool: Pool, standing: Standing, event: Event) -> (Bench, Seen) {
    let mut bench = Bench::reach(pool, standing);
    let was_open = bench.is_open();
    let outcome = bench.apply(event);
    let discarded = {
        let log = bench.log.lock().unwrap();
        log.under_a_lock + log.outside_the_locks
    };
    let seen = bench.see(was_open, outcome, discarded);
    (bench, seen)
}

/// What a cell shows, and where its callbacks were destroyed once every
/// value of the cell is gone.
fn cell(pool: Pool, standing: Standing, event: Event) -> (Seen, Destroyed) {
    let (bench, seen) = reached(pool, standing, event);
    let log = bench.log.clone();
    drop(bench);
    let destroyed = std::mem::take(&mut *log.lock().unwrap());
    (seen, destroyed)
}

fn after(pool: Pool, standing: Standing, event: Event) -> Seen {
    cell(pool, standing, event).0
}

/// The lines that `faults` gives for each event at each standing that a
/// pool reaches, each after the name of its cell; `panicked` for a cell where
/// `faults` panics.
fn every_cell(faults: impl Fn(Pool, Standing, Event) -> Vec<String>) -> Vec<String> {
    let mut found = Vec::new();
    for &pool in Pool::ALL {
        for &standing in Standing::ALL {
            if !pool.reaches(standing) {
                continue;
            }
            for &event in Event::ALL {
                let cell = format!("{pool:?} x {standing:?} x {event:?}");
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    faults(pool, standing, event)
                })) {
                    Ok(lines) => {
                        found.extend(lines.into_iter().map(|line| format!("{cell}: {line}")))
                    }
                    Err(_) => found.push(format!("{cell}: panicked")),
                }
            }
        }
    }
    found
}

/// The cells that `violates` names a fault for.
fn violations(
    violates: impl Fn(Standing, Event, &Seen, &Destroyed) -> Option<&'static str>,
) -> Vec<String> {
    every_cell(|pool, standing, event| {
        let (seen, destroyed) = cell(pool, standing, event);
        violates(standing, event, &seen, &destroyed)
            .map(str::to_owned)
            .into_iter()
            .collect()
    })
}

/// The orders in which `callers` callers leave one by one, each the
/// positions of the callers in turn.
fn orders(callers: usize) -> Vec<Vec<usize>> {
    if callers == 0 {
        return vec![Vec::new()];
    }
    let mut found = Vec::new();
    for first in 0..callers {
        for rest in orders(callers - 1) {
            let mut order = vec![first];
            order.extend(
                rest.into_iter()
                    .map(|at| if at < first { at } else { at + 1 }),
            );
            found.push(order);
        }
    }
    found
}

/// What `bench` shows after each departure of the callers at the positions
/// of `order` in [`Bench::callers`], one by one, after `seen`.
fn leave_in(bench: &mut Bench, seen: &Seen, order: &[usize]) -> Vec<Seen> {
    let name = |caller: &StaticCaller| (Arc::as_ptr(&caller.work).addr(), caller.id);
    let leaving: Vec<_> = order.iter().map(|&at| name(&bench.callers[at])).collect();
    leaving
        .into_iter()
        .map(|leaving| {
            bench.callers.retain(|caller| name(caller) != leaving);
            bench.see(seen.was_open, seen.outcome.clone(), seen.discarded)
        })
        .collect()
}

/// A broken invariant of what a cell shows: an ended work still holds the
/// render slot, a stream unit or a registry entry, the waiting units in use
/// differ in number from the callers the work holds, the work holds the
/// record of a caller whose receiver of the result is gone, a caller of an
/// ended work still waits, the callers that wait on an open work differ in
/// number from the callers it holds, a caller lost its result channel
/// without a result, callbacks are offered while nobody waits, or the work
/// waits for a slot while neither a refresh is due nor a page of startup
/// generation waits.
fn fault(seen: &Seen) -> Option<&'static str> {
    if seen.position == Position::Closed && seen.slot_held {
        Some("an ended work holds the render slot")
    } else if seen.position == Position::Closed && seen.stream_units > 0 {
        Some("an ended work holds stream units")
    } else if seen.waiting_units != seen.callers as u64 {
        Some("the waiting units in use differ in number from the callers the work holds")
    } else if seen.records != seen.callers {
        Some("the work holds the record of a caller whose receiver of the result is gone")
    } else if seen.position == Position::Closed && seen.registered {
        Some("an ended work stays registered")
    } else if seen.position == Position::Closed && seen.waiting > 0 {
        Some("a caller of an ended work still waits")
    } else if seen.position != Position::Closed && seen.waiting != seen.callers {
        Some("the callers that wait differ in number from the callers the work holds")
    } else if seen.lost_channels > 0 {
        Some("a caller lost its result channel without a result")
    } else if seen.offered && seen.callers == 0 {
        Some("callbacks are offered while nobody waits")
    } else if seen.position == Position::AwaitingSlot
        && !seen.refresh_due
        && seen.startup_waiting == 0
    {
        Some("the work waits for a slot without a due refresh or a waiting startup page")
    } else {
        None
    }
}

/// The cells with a [`fault`] after their event or after a departure of the
/// callers the cell then holds, one by one, in each order.
fn broken_invariants() -> Vec<String> {
    every_cell(|pool, standing, event| {
        let mut faults = Vec::new();
        let (bench, seen) = reached(pool, standing, event);
        faults.extend(fault(&seen).map(str::to_owned));
        let orders = orders(bench.callers.len());
        // A later order starts from a bench of its own, built once the one
        // before it, with its request scope, is gone.
        let mut first = Some((bench, seen));
        for order in orders {
            let (mut bench, seen) = first
                .take()
                .unwrap_or_else(|| reached(pool, standing, event));
            let departures = leave_in(&mut bench, &seen, &order);
            for (left, after) in departures.iter().enumerate() {
                faults.extend(fault(after).map(|fault| {
                    format!(
                        "the callers leaving in the order {order:?}, once {} left: {fault}",
                        left + 1
                    )
                }));
            }
        }
        faults
    })
}

/// The cells whose callbacks were destroyed under a lock, until every value
/// of the cell is gone.
fn values_destroyed_under_a_lock() -> Vec<String> {
    violations(|_, _, _, destroyed| {
        (destroyed.under_a_lock > 0).then_some("callbacks destroyed under a lock")
    })
}

/// The cells where a request or a page of startup generation on a thread
/// without a request scope is unowned although its work was open when it
/// arrived, or is answered otherwise although its work was not open.
fn misread_missing_scopes() -> Vec<String> {
    violations(|_, event, seen, _| {
        let without_a_scope = matches!(
            event,
            Event::ARequestArrivesWithoutAScope
                | Event::AStartupPageArrivesWithoutAScope
                | Event::ARequestArrivesWithoutAScopeOrWaitingCapacity
        );
        let unowned = matches!(seen.outcome, Outcome::Unowned(_));
        if !without_a_scope || seen.was_open != unowned {
            None
        } else if unowned {
            Some("unowned although its work was open")
        } else {
            Some("not unowned although its work was not open")
        }
    })
}

/// The cells whose step is out of turn, and how each ended the work.
fn interrupted_steps() -> Vec<String> {
    violations(|standing, event, seen, _| {
        if !out_of_turn(standing, event) {
            None
        } else if seen.outcome != Outcome::Closed || seen.position != Position::Closed {
            Some("the work did not end")
        } else if seen.slot_held {
            Some("the render slot was not returned")
        } else if seen.delivered.iter().any(|delivered| {
            delivered
                != &Err(PolicyErrorValue::Render(
                    "static generation was interrupted".to_owned(),
                ))
        }) {
            Some("a caller did not receive the interruption")
        } else {
            None
        }
    })
}

/// What [`panicking_destructor`] observes.
#[derive(Debug, PartialEq)]
struct AfterTheLoss {
    /// Whether the loss panicked.
    panicked: bool,
    /// Whether the ended work stayed registered.
    registered: bool,
    /// What the arrival of the next caller returns.
    next_arrival: Outcome,
}

/// A caller arrives at a resting work with callbacks whose destructor
/// panics, and the task is lost. Whether the loss panicked, whether the
/// ended work stayed registered, and what the arrival of the next caller
/// returns.
fn panicking_destructor() -> AfterTheLoss {
    let mut bench = Bench::reach(Pool::Free, Standing::Resting);
    let Admission::Joined { caller, .. } = bench.admit(true, true) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let seat = bench.seat.take();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(seat))).is_err();
    let registered = !bench.runtime.snapshot().is_empty();
    let outcome = bench.apply(Event::ARequestArrives);
    AfterTheLoss {
        panicked,
        registered,
        next_arrival: outcome,
    }
}

/// The scope of the bench owns two works: a resting one, at which a caller
/// offered callbacks whose destructor panics, then a fresh one of another
/// page. The scope closes. Whether closing it panicked, and how many registry
/// entries are left.
fn scope_closing_over_a_panicking_destructor() -> (bool, usize) {
    let mut bench = Bench::reach(Pool::Free, Standing::Resting);
    let Admission::Joined { caller, .. } = bench.admit(true, true) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let Admission::Started { caller, seat, .. } = bench.runtime.admit(Entry {
        key: StaticWorkKey::of(
            &crate::fs_boundary::SiteRoot::existing(&bench.root).unwrap(),
            &crate::path::ArtifactPath::from("/other").file().clone(),
            None,
        ),
        path: "/other".into(),
        demand: Demand::Request,
        policy: Some(bench.policy.clone()),
        streams: 0,
        owner: crate::request::executor_scope(),
        callbacks: callbacks(bench.capture(false)),
    }) else {
        panic!("the first caller of another page starts a work");
    };
    let scope = bench.scope.take();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(scope))).is_err();
    let entries = bench.runtime.snapshot().len();
    drop((caller, seat));
    (panicked, entries)
}

/// Whether the destructor of the callbacks that a caller offered panics.
#[derive(Clone, Copy, Debug)]
enum Destructor {
    Returns,
    Panics,
}

/// What closing the scope of the bench reported.
#[derive(Debug)]
struct Closing {
    /// The lines the static runtime wrote while the scope closed.
    lines: Vec<String>,
    /// The scopes whose ended works are still to be reported.
    unreported_scopes: usize,
}

/// The scope of the bench owns two works, a caller waiting for each: a
/// resting one, at which the caller offered callbacks whose destructor
/// returns or panics as `destructor` says, then a fresh one of another page.
/// The scope closes.
fn closing_reports(destructor: Destructor) -> Closing {
    let mut bench = Bench::reach(Pool::Free, Standing::Resting);
    let panics = matches!(destructor, Destructor::Panics);
    let Admission::Joined { caller, .. } = bench.admit(true, panics) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let Admission::Started { caller, seat, .. } = bench.runtime.admit(Entry {
        key: StaticWorkKey::of(
            &crate::fs_boundary::SiteRoot::existing(&bench.root).unwrap(),
            &crate::path::ArtifactPath::from("/other").file().clone(),
            None,
        ),
        path: "/other".into(),
        demand: Demand::Request,
        policy: Some(bench.policy.clone()),
        streams: 0,
        owner: crate::request::executor_scope(),
        callbacks: callbacks(bench.capture(false)),
    }) else {
        panic!("the first caller of another page starts a work");
    };
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &bench.runtime);
    let scope = bench.scope.take();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(scope)));
    let closing = Closing {
        lines: reports.notes(),
        unreported_scopes: bench.runtime.registry().ended.len(),
    };
    drop((caller, seat));
    closing
}

/// What the owner scope of a work did with it when it closed.
#[derive(Debug, PartialEq)]
struct TornDown {
    /// The work ended.
    ended: bool,
    /// The lines the static runtime wrote while the scope closed.
    lines: Vec<String>,
    /// How many captures of application callbacks were destroyed while the
    /// scope closed.
    callbacks_destroyed: usize,
    /// The task of the work was destroyed while the scope closed.
    task_destroyed: bool,
}

/// Sends on its channel when it is destroyed.
struct SendsOnDrop(std::sync::mpsc::Sender<()>);
impl Drop for SendsOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// The scope of the bench owns a resting work, whose task waits, and at
/// which a waiting caller offered callbacks. The static runtime is told that
/// the scope closed as [`ScopeEnd::Returned`] with `teardown`.
fn torn_down(teardown: Teardown) -> TornDown {
    let mut bench = Bench::reach(Pool::Free, Standing::Resting);
    let Admission::Joined { caller, .. } = bench.admit(true, false) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let seat = bench.seat.take().unwrap();
    let (gone, gone_rx) = std::sync::mpsc::channel();
    let guard = SendsOnDrop(gone);
    let task = WhileOpen::new(seat, move |seat| async move {
        let _seat = seat;
        let _guard = guard;
        std::future::pending::<Closed>().await
    });
    let destroyed = |bench: &Bench| {
        let log = bench.log.lock().unwrap();
        log.under_a_lock + log.outside_the_locks
    };
    let before = destroyed(&bench);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &bench.runtime);
    let scope = bench.scope.as_ref().unwrap().id();
    bench
        .runtime
        .scope_closed(scope, ScopeEnd::Returned, teardown);
    let torn_down = TornDown {
        ended: bench.work.as_ref().unwrap().is_closed(),
        lines: reports.notes(),
        callbacks_destroyed: destroyed(&bench) - before,
        task_destroyed: gone_rx.try_recv().is_ok(),
    };
    drop(task);
    torn_down
}

/// The order in which the waiting caller of a work and the task of that work
/// are destroyed, as a runtime that stops destroys its tasks.
#[derive(Clone, Copy, Debug)]
enum Departure {
    CallerThenTask,
    TaskThenCaller,
    /// The caller, then a poll of the task, then the task.
    CallerThenAPollThenTask,
}

/// The lines that the owner scope of a fresh work writes when it closes as
/// [`ScopeEnd::Returned`], once its one waiting caller and its task, which
/// waits, were destroyed in the order that `departure` names.
fn lines_after(departure: Departure) -> Vec<String> {
    let mut bench = Bench::reach(Pool::Free, Standing::Fresh);
    let caller = bench.callers.pop().unwrap();
    let seat = bench.seat.take().unwrap();
    let mut task = Box::pin(WhileOpen::new(seat, move |seat| async move {
        let _seat = seat;
        std::future::pending::<Closed>().await
    }));
    match departure {
        Departure::CallerThenTask => {
            drop(caller);
            drop(task);
        }
        Departure::TaskThenCaller => {
            drop(task);
            drop(caller);
        }
        Departure::CallerThenAPollThenTask => {
            drop(caller);
            assert!(poll(|cx| task.as_mut().poll(cx)).is_pending());
            drop(task);
        }
    }
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &bench.runtime);
    let scope = bench.scope.as_ref().unwrap().id();
    bench
        .runtime
        .scope_closed(scope, ScopeEnd::Returned, Teardown::Destroy);
    reports.notes()
}

/// What the task of a work waits for while its callers leave.
#[derive(Clone, Copy, Debug)]
enum Awaiting {
    /// A step of its seat: it renders and waits until the render is given up.
    ItsSeat,
    /// A future of its own, as the write of a publication.
    AnotherFuture,
}

/// How the callers of a fresh work leave, after its task was first polled.
#[derive(Clone, Copy, Debug)]
enum Leaving {
    /// Its one caller leaves.
    Alone,
    /// A second caller joins and leaves, then the first leaves.
    SecondThenFirst,
    /// A second caller joins, the first leaves, then the second.
    FirstThenSecond,
}

/// Counts the wakes of a task.
#[derive(Default)]
struct Wakes(std::sync::atomic::AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Polls a task as a running runtime does: once when it is spawned, then
/// once after each wake, until it is ready.
struct Polled {
    task: Pin<Box<WhileOpen>>,
    wakes: Arc<Wakes>,
    seen: Option<usize>,
    ready: bool,
}

impl Polled {
    fn spawned(task: WhileOpen) -> Self {
        let mut polled = Self {
            task: Box::pin(task),
            wakes: Arc::default(),
            seen: None,
            ready: false,
        };
        polled.run_woken();
        polled
    }

    fn run_woken(&mut self) {
        loop {
            let wakes = self.wakes.0.load(Ordering::SeqCst);
            if self.ready || self.seen == Some(wakes) {
                return;
            }
            self.seen = Some(wakes);
            let waker = std::task::Waker::from(self.wakes.clone());
            self.ready = self
                .task
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_ready();
        }
    }
}

/// The lines that the owner scope of a fresh work writes when it closes as
/// [`ScopeEnd::Returned`] after its callers left as `leaving` says, while
/// its task, polled on each wake, waited as `awaiting` says, and then the
/// task was destroyed.
fn lines_once_its_callers_left(awaiting: Awaiting, leaving: Leaving) -> Vec<String> {
    let mut bench = Bench::reach(Pool::Free, Standing::Fresh);
    let first = bench.callers.pop().unwrap();
    let seat = bench.seat.take().unwrap();
    let mut task = Polled::spawned(WhileOpen::new(seat, move |seat| async move {
        match awaiting {
            Awaiting::ItsSeat => {
                let given_up = async {
                    std::future::poll_fn(|_| seat.poll_wanted()).await?;
                    drop(std::future::poll_fn(|_| seat.poll_begin()).await?);
                    std::future::poll_fn(|_| seat.poll_abandoned()).await
                };
                match given_up.await {
                    Err(closed) => closed,
                    Ok(()) => std::future::pending().await,
                }
            }
            Awaiting::AnotherFuture => {
                let _seat = seat;
                std::future::pending().await
            }
        }
    }));
    let join = |bench: &Bench| {
        let Admission::Joined { caller, .. } = bench.admit(true, false) else {
            panic!("a request joins an open work");
        };
        caller
    };
    match leaving {
        Leaving::Alone => {
            drop(first);
            task.run_woken();
        }
        Leaving::SecondThenFirst => {
            let second = join(&bench);
            task.run_woken();
            drop(second);
            task.run_woken();
            drop(first);
            task.run_woken();
        }
        Leaving::FirstThenSecond => {
            let second = join(&bench);
            task.run_woken();
            drop(first);
            task.run_woken();
            drop(second);
            task.run_woken();
        }
    }
    drop(task);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &bench.runtime);
    let scope = bench.scope.as_ref().unwrap().id();
    bench
        .runtime
        .scope_closed(scope, ScopeEnd::Returned, Teardown::Destroy);
    reports.notes()
}

/// The first wait of the task and way of leaving at which
/// [`lines_once_its_callers_left`] writes a line, with its lines; `None`
/// when none does.
fn lines_once_the_callers_left_a_task_polled_on_each_wake() -> Option<String> {
    for awaiting in [Awaiting::ItsSeat, Awaiting::AnotherFuture] {
        for leaving in [
            Leaving::Alone,
            Leaving::SecondThenFirst,
            Leaving::FirstThenSecond,
        ] {
            let lines = lines_once_its_callers_left(awaiting, leaving);
            if !lines.is_empty() {
                return Some(format!("{awaiting:?}, {leaving:?}: {lines:?}"));
            }
        }
    }
    None
}

/// A destructor that panics.
struct PanicsOnDrop;
impl Drop for PanicsOnDrop {
    fn drop(&mut self) {
        // Unwinds without the panic hook, so that the output of a run shows
        // only the panics a specification does not expect.
        std::panic::resume_unwind(Box::new("a destructor of the task panics"));
    }
}

/// The task of a work, whose destructor panics, is destroyed while its
/// thread unwinds from another panic. A panic that leaves a destructor during
/// an unwind aborts the process, so the task is destroyed in a child process
/// of the leaf, which observes `survived` after it; `Err` with why the child
/// did not exit with status 0 and that observation.
fn task_destroyed_while_unwinding() -> Result<String, String> {
    use crate::tests::support::process;
    process::play(|_| {
        let mut bench = Bench::reach(Pool::Free, Standing::Fresh);
        let seat = bench.seat.take().unwrap();
        let destructor = PanicsOnDrop;
        let task = WhileOpen::new(seat, move |seat| async move {
            let _seat = seat;
            let _destructor = destructor;
            std::future::pending::<Closed>().await
        });
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _task = task;
            std::panic::resume_unwind(Box::new("the thread unwinds"));
        }));
        process::observed(format_args!("survived"));
    });
    process::answered(
        &process::this_test(),
        "a task destroyed while its thread unwinds",
    )
    .map(|report| report.observation)
}

/// What a render of a page produced.
#[derive(Clone, Copy, Debug)]
enum RenderResult {
    Published,
    /// An error render, returned inline, with the status `404`.
    ErrorRender,
    /// A pool of the policy refused the render.
    RefusedForWorkCapacity,
    /// The storage limits refused the publication.
    RefusedForStorageCapacity,
    /// The render or its publication failed.
    Failed,
}

/// What a render of `/cell` that produced `result` reports, when the page is
/// on disk after it or not, when the look at the stored page after it could
/// not read the page or not, and when the regeneration it was to install was
/// unavailable or not.
fn render_report(
    result: RenderResult,
    page_published: bool,
    page_unread: bool,
    regeneration_unavailable: bool,
) -> Vec<String> {
    let result = match result {
        RenderResult::Published => Ok(StaticOutcome::Published),
        RenderResult::ErrorRender => Ok(StaticOutcome::Inline(RenderedPage::new(
            String::new(),
            StatusCode::NOT_FOUND,
            crate::response::ResponseParts::default(),
        ))),
        RenderResult::RefusedForWorkCapacity => Err(StaticPolicyError::WorkCapacity {
            resource: "renders",
            limit: 1,
        }),
        RenderResult::RefusedForStorageCapacity => Err(StaticPolicyError::Storage(
            crate::static_routes::StaticStorageError::LimitExceeded {
                resource: "bytes",
                limit: 8,
                required: 9,
            },
        )),
        RenderResult::Failed => Err(StaticPolicyError::Render("the render failed".to_owned())),
    };
    reports_for(
        &"/cell".into(),
        &Rendered {
            result: result.map_err(Into::into),
            page_published,
            page_unread: page_unread.then(|| "the stored page cannot be read".to_owned()),
            regeneration_unavailable,
        },
    )
    .iter()
    .map(ToString::to_string)
    .collect()
}

/// Who reports the end of the work of `/cell` that ended as `ended`.
fn end_report(ended: Ended) -> String {
    match reports_for_end(&"/cell".into(), ended) {
        Told::Nobody => "nobody".to_owned(),
        Told::Now(report) => report.to_string(),
        Told::Owner => "its owner scope".to_owned(),
    }
}

/// What a scope that closed as `end` reports about `generations` works it
/// owned that ended unreported, one of which a caller waited for when
/// `waited` says so.
fn closing_report(end: ScopeEnd, generations: usize, waited: bool) -> Option<String> {
    scope_report(
        end,
        Unreported {
            generations,
            waited,
        },
    )
    .map(|report| report.to_string())
}

/// Why a caller of `/cell` was not admitted.
#[derive(Clone, Copy, Debug)]
enum Refused {
    InvalidPath,
    Fault,
    NoScope,
    /// A pool refused it: the first refusal since a unit returned, or a
    /// later one, as `opens_episode` says.
    Capacity {
        opens_episode: bool,
    },
}

/// What a refusal of a caller of `/cell` before admission reports.
fn refusal_report(refused: Refused) -> Option<String> {
    let refusal = match refused {
        Refused::InvalidPath => NotAdmitted::InvalidPath,
        Refused::Fault => NotAdmitted::Fault(StaticPolicyError::Blocking {
            step: "static work key lookup",
        }),
        Refused::NoScope => NotAdmitted::NoScope(RequestAccessError::MissingScope),
        Refused::Capacity { opens_episode } => {
            let policy = futures::executor::block_on(StaticRoutePolicy::open(
                &*crate::tests::support::root::TempRoot::new("work_cell_refusal"),
                StaticStorageLimits::new(),
                StaticWorkLimits::new().with_waiters(0),
            ))
            .unwrap();
            let first = policy.waiter().unwrap_err();
            if opens_episode {
                NotAdmitted::Capacity(first)
            } else {
                NotAdmitted::Capacity(policy.waiter().unwrap_err())
            }
        }
    };
    admission_report(&"/cell".into(), &refusal).map(|report| report.to_string())
}

/// The refusal of a caller for want of a unit of `resource`, of which the
/// policy allows `limit`.
fn exhausted(resource: &'static str, limit: u64) -> PolicyErrorValue {
    PolicyErrorValue::WorkCapacity { resource, limit }
}

lets_expect! {
    expect(after(pool, standing, event)) as a_static_work {
        let pool = Pool::Free;
        let standing = Standing::Fresh;
        let event = Event::ARequestArrives;

        when fresh {
            when a_request_arrives {
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
                to holds_a_waiting_unit_for_each_caller { have(waiting_units) equal(2) }
                to holds_a_stream_unit_for_the_stream_its_route_declares { have(stream_units) equal(1) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused(exhausted("waiters", 4))) }
            }
            when a_request_arrives_without_stream_capacity {
                let event = Event::ARequestArrivesWithoutStreamCapacity;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
            when its_callers_leave {
                let event = Event::ItsCallersLeave;
                to stays_registered_until_the_task_looks { have(registered) equal(true) }
                to returns_their_waiting_units { have(waiting_units) equal(0) }
            }
            when the_task_waits_for_demand {
                let event = Event::TheTaskWaitsForDemand;
                to is_ready_to_render { have(outcome) equal(Outcome::Ready) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_callbacks_of_its_creator { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
                when another_work_holds_the_render_slot {
                    let pool = Pool::HeldByAnotherWork;
                    to begins_nothing { have(outcome) equal(Outcome::Nothing) }
                    to does_not_wait_for_a_slot { have(position) equal(Position::Idle) }
                    to refuses_its_creator_for_the_render_slot { have(delivered) equal(vec![Err(exhausted("renders", 1))]) }
                }
                when the_policy_has_no_render_slot {
                    let pool = Pool::WithoutSlots;
                    to begins_nothing { have(outcome) equal(Outcome::Nothing) }
                    to does_not_wait_for_a_slot { have(position) equal(Position::Idle) }
                    to refuses_its_creator_for_the_render_slot { have(delivered) equal(vec![Err(exhausted("renders", 0))]) }
                }
            }
            when the_task_is_lost {
                let event = Event::TheTaskIsLost;
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(PolicyErrorValue::Render("static render task ended before completion".to_owned()))]) }
                to leaves_the_registry { have(registered) equal(false) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to ends { have(position) equal(Position::Closed) }
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(PolicyErrorValue::Request(RequestAccessError::Closed))]) }
                to leaves_the_registry { have(registered) equal(false) }
                to returns_the_waiting_unit_of_the_creator { have(waiting_units) equal(0) }
                to returns_the_stream_unit_it_reserved { have(stream_units) equal(0) }
            }
            when a_request_arrives_without_a_scope {
                let event = Event::ARequestArrivesWithoutAScope;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
        }
        when fresh_for_startup {
            let standing = Standing::FreshForStartup;
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_callbacks_of_its_creator { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
                when another_work_holds_the_render_slot {
                    let pool = Pool::HeldByAnotherWork;
                    to waits_for_the_slot { have(position) equal(Position::AwaitingSlot) }
                    to keeps_its_creator_waiting { have(startup_waiting) equal(1) }
                    to answers_nobody { have(delivered) equal(Vec::<Result<(), PolicyErrorValue>>::new()) }
                    to is_handed_the_slot_once_it_returns { have(slot_held) equal(true) }
                }
                when the_policy_has_no_render_slot {
                    let pool = Pool::WithoutSlots;
                    to begins_nothing { have(outcome) equal(Outcome::Nothing) }
                    to does_not_wait_for_a_slot { have(position) equal(Position::Idle) }
                    to refuses_its_creator_for_the_render_slot { have(delivered) equal(vec![Err(exhausted("renders", 0))]) }
                }
            }
        }
        when fresh_for_startup_with_a_request {
            let standing = Standing::FreshForStartupWithARequest;
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_callbacks_of_its_creator { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to keeps_both_callers_waiting_for_the_render { have(waiting) equal(2) }
                when another_work_holds_the_render_slot {
                    let pool = Pool::HeldByAnotherWork;
                    to waits_for_the_slot { have(position) equal(Position::AwaitingSlot) }
                    to refuses_the_request_for_the_render_slot { have(delivered) equal(vec![Err(exhausted("renders", 1))]) }
                    to keeps_the_startup_page_waiting { have(startup_waiting) equal(1) }
                    to returns_the_waiting_unit_of_the_request { have(waiting_units) equal(1) }
                }
                when the_policy_has_no_render_slot {
                    let pool = Pool::WithoutSlots;
                    to does_not_wait_for_a_slot { have(position) equal(Position::Idle) }
                    to refuses_both_callers_for_the_render_slot { have(delivered) equal(vec![Err(exhausted("renders", 0)); 2]) }
                }
            }
        }
        when deserted {
            let standing = Standing::Deserted;
            when the_task_waits_for_demand {
                let event = Event::TheTaskWaitsForDemand;
                to ends { have(position) equal(Position::Closed) }
                to leaves_the_registry { have(registered) equal(false) }
            }
            when a_request_arrives {
                to offers_its_callbacks { have(offered) equal(true) }
            }
        }
        when resting {
            let standing = Standing::Resting;
            when a_request_arrives {
                to offers_its_callbacks { have(outcome) equal(Outcome::Offered) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to offers_its_callbacks { have(outcome) equal(Outcome::Offered) }
            }
            when a_subscription_fires {
                let event = Event::ASubscriptionFires;
                to makes_a_refresh_due { have(refresh_due) equal(true) }
            }
            when the_task_waits_for_demand {
                let event = Event::TheTaskWaitsForDemand;
                to waits { have(outcome) equal(Outcome::Pending) }
            }
            when the_streams_end {
                let event = Event::TheStreamsEnd;
                to is_no_longer_subscribed { have(subscribed) equal(false) }
                to returns_their_stream_units { have(stream_units) equal(0) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to ends { have(position) equal(Position::Closed) }
                to returns_the_stream_units_of_streams_still_installed { have(stream_units) equal(0) }
            }
        }
        when offered {
            let standing = Standing::Offered;
            when its_callers_leave {
                let event = Event::ItsCallersLeave;
                to withdraws_the_offered_callbacks { have(offered) equal(false) }
                to destroys_them { have(discarded) equal(1) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_offered_callbacks { have(outcome) equal(Outcome::RenderWithOfferedCallbacks) }
            }
        }
        when offered_by_a_startup_page {
            let standing = Standing::OfferedByAStartupPage;
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_offered_callbacks { have(outcome) equal(Outcome::RenderWithOfferedCallbacks) }
                when another_work_holds_the_render_slot {
                    let pool = Pool::HeldByAnotherWork;
                    to waits_for_the_slot { have(position) equal(Position::AwaitingSlot) }
                    to keeps_the_offered_callbacks { have(offered) equal(true) }
                }
            }
        }
        when a_refresh_is_due {
            let standing = Standing::RefreshDue;
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_its_callbacks { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
                when another_work_holds_the_render_slot {
                    let pool = Pool::HeldByAnotherWork;
                    to waits_for_the_slot { have(position) equal(Position::AwaitingSlot) }
                    to is_handed_the_slot_once_it_returns { have(slot_held) equal(true) }
                }
            }
        }
        when awaiting_a_slot_for_a_refresh {
            let standing = Standing::AwaitingSlotForRefresh;
            when a_request_arrives {
                to is_refused_for_the_render_slot { have(outcome) equal(Outcome::Refused(exhausted("renders", 1))) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_the_render_slot { have(outcome) equal(Outcome::Refused(exhausted("renders", 1))) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to offers_its_callbacks_and_waits { have(outcome) equal(Outcome::Offered) }
                to keeps_waiting_for_the_slot { have(position) equal(Position::AwaitingSlot) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to keeps_waiting { have(outcome) equal(Outcome::Pending) }
                to is_handed_the_slot_held_elsewhere_once_it_returns { have(slot_held) equal(true) }
            }
            when the_task_is_lost {
                let event = Event::TheTaskIsLost;
                to ends { have(position) equal(Position::Closed) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to ends { have(position) equal(Position::Closed) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
        }
        when handed_the_slot_it_awaits {
            let standing = Standing::AwaitingSlotGranted;
            when a_request_arrives {
                to offers_its_callbacks { have(outcome) equal(Outcome::Offered) }
                to stops_waiting_for_the_slot { have(position) equal(Position::Idle) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused(exhausted("waiters", 4))) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to offers_its_callbacks { have(outcome) equal(Outcome::Offered) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_its_callbacks { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when the_task_is_lost {
                let event = Event::TheTaskIsLost;
                to ends { have(position) equal(Position::Closed) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to ends { have(position) equal(Position::Closed) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
        }
        when awaiting_a_slot_for_startup {
            let standing = Standing::AwaitingSlotForStartup;
            when a_request_arrives {
                to is_refused_for_the_render_slot { have(outcome) equal(Outcome::Refused(exhausted("renders", 1))) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
                to keeps_waiting_for_the_slot { have(position) equal(Position::AwaitingSlot) }
            }
            when its_callers_leave {
                let event = Event::ItsCallersLeave;
                to stops_waiting_for_the_slot { have(position) equal(Position::Idle) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to keeps_waiting { have(outcome) equal(Outcome::Pending) }
                to is_handed_the_slot_held_elsewhere_once_it_returns { have(slot_held) equal(true) }
            }
            when the_task_is_lost {
                let event = Event::TheTaskIsLost;
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(PolicyErrorValue::Render("static render task ended before completion".to_owned()))]) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(PolicyErrorValue::Request(RequestAccessError::Closed))]) }
                to leaves_the_slot_reusable { have(slot_held) equal(false) }
            }
        }
        when handed_the_slot_it_awaits_for_startup {
            let standing = Standing::AwaitingSlotForStartupGranted;
            when a_request_arrives {
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
                to stops_waiting_for_the_slot { have(position) equal(Position::Idle) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused(exhausted("waiters", 4))) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
            when its_callers_leave {
                let event = Event::ItsCallersLeave;
                to stops_waiting_for_the_slot { have(position) equal(Position::Idle) }
                to returns_the_slot_handed_to_it { have(slot_held) equal(false) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_callbacks_of_its_creator { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
        }
        when handed_the_slot_it_awaits_and_joined_by_a_request {
            let standing = Standing::HandedTheSlotAndJoinedByARequest;
            when a_request_arrives {
                to shares_the_render_of_the_request_that_joined { have(outcome) equal(Outcome::Shared) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_offered_callbacks { have(outcome) equal(Outcome::RenderWithOfferedCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
        }
        when handed_the_slot_it_awaits_for_a_request_that_joined {
            let standing = Standing::HandedTheSlotForARequestThatJoined;
            when a_request_arrives {
                to shares_the_render_of_the_request_that_joined { have(outcome) equal(Outcome::Shared) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_the_callbacks_of_its_creator { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
        }
        when handed_the_slot_after_the_request_that_joined_left {
            let standing = Standing::HandedTheSlotAndLeftByTheRequestThatJoined;
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to begins_nothing { have(outcome) equal(Outcome::Nothing) }
                to returns_the_slot_handed_to_it { have(slot_held) equal(false) }
            }
        }
        when rendering {
            let standing = Standing::Rendering;
            when a_request_arrives {
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
            }
            when the_task_checks_for_abandonment {
                let event = Event::TheTaskChecksForAbandonment;
                to keeps_rendering { have(outcome) equal(Outcome::Pending) }
            }
            when its_callers_leave {
                let event = Event::ItsCallersLeave;
                to keeps_rendering { have(position) equal(Position::Rendering) }
            }
            when the_task_delivers_a_render {
                let event = Event::TheTaskDeliversARender;
                to answers_the_callers { have(delivered) equal(vec![Ok(())]) }
                to returns_the_render_slot { have(slot_held) equal(false) }
                to returns_the_waiting_units_of_the_callers { have(waiting_units) equal(0) }
                to becomes_idle { have(position) equal(Position::Idle) }
            }
            when the_task_installs_a_stream {
                let event = Event::TheTaskInstallsAStream;
                to is_subscribed { have(subscribed) equal(true) }
                to holds_a_stream_unit_for_it { have(stream_units) equal(1) }
            }
            when the_task_installs_no_stream {
                let event = Event::TheTaskInstallsNoStream;
                to is_not_subscribed { have(subscribed) equal(false) }
                to returns_the_reserved_stream_units { have(stream_units) equal(0) }
            }
            when the_publication_takes_the_slot {
                let event = Event::ThePublicationTakesTheSlot;
                to hands_the_slot_over { have(outcome) equal(Outcome::SlotHandedOver) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(PolicyErrorValue::Request(RequestAccessError::Closed))]) }
                to returns_the_render_slot { have(slot_held) equal(false) }
            }
        }
        when rendering_a_route_without_regeneration {
            let standing = Standing::RenderingAbandonable;
            when the_task_checks_for_abandonment {
                let event = Event::TheTaskChecksForAbandonment;
                to keeps_rendering_while_a_caller_waits { have(outcome) equal(Outcome::Pending) }
            }
        }
        when abandoning {
            let standing = Standing::Abandoning;
            when a_request_arrives {
                to is_rendered_with_its_own_callbacks { have(outcome) equal(Outcome::Offered) }
            }
            when the_given_up_render_is_dropped {
                let event = Event::TheGivenUpRenderIsDropped;
                to becomes_idle { have(position) equal(Position::Idle) }
                to keeps_the_render_slot { have(slot_held) equal(true) }
            }
        }
        when closed {
            let standing = Standing::Closed;
            to starts_a_new_work { have(outcome) equal(Outcome::Started) }
            when a_startup_page_arrives {
                let event = Event::AStartupPageArrives;
                to starts_a_new_work { have(outcome) equal(Outcome::Started) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused(exhausted("waiters", 4))) }
            }
            when a_request_arrives_without_stream_capacity {
                let event = Event::ARequestArrivesWithoutStreamCapacity;
                to is_refused_for_stream_capacity { have(outcome) equal(Outcome::Refused(exhausted("subscriptions", 2))) }
            }
            when a_request_arrives_without_waiting_or_stream_capacity {
                let event = Event::ARequestArrivesWithoutWaitingOrStreamCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused(exhausted("waiters", 4))) }
            }
            when a_request_arrives_without_a_scope {
                let event = Event::ARequestArrivesWithoutAScope;
                to is_refused_without_starting_a_work { have(outcome) equal(Outcome::Unowned(RequestAccessError::MissingScope)) }
            }
            when a_request_arrives_without_a_scope_or_waiting_capacity {
                let event = Event::ARequestArrivesWithoutAScopeOrWaitingCapacity;
                to is_refused_for_the_missing_scope { have(outcome) equal(Outcome::Unowned(RequestAccessError::MissingScope)) }
            }
        }
    }

    expect(broken_invariants()) as every_transition {
        to keeps_the_invariants { equal(Vec::<String>::new()) }
    }
    expect(values_destroyed_under_a_lock()) as every_transition_and_its_aftermath {
        to destroys_application_values_outside_the_locks { equal(Vec::<String>::new()) }
    }
    expect(misread_missing_scopes()) as a_caller_without_a_request_scope {
        to is_answered_by_an_open_work_and_unowned_without_one { equal(Vec::<String>::new()) }
    }
    expect(interrupted_steps()) as a_step_out_of_turn {
        to ends_the_work_as_interrupted { equal(Vec::<String>::new()) }
    }
    expect(panicking_destructor()) as a_panicking_destructor_of_offered_callbacks {
        to leaves_the_work_usable { equal(AfterTheLoss { panicked: true, registered: false, next_arrival: Outcome::Started }) }
    }
    expect(scope_closing_over_a_panicking_destructor()) as the_owner_scope_closing_over_a_panicking_destructor {
        to ends_every_work_it_owns { equal((true, 0)) }
    }
    expect(torn_down(teardown)) as the_owner_scope_closing_over_a_resting_work {
        let teardown = Teardown::Destroy;
        to ends_it { have(ended) equal(true) }
        to reports_the_generation_that_a_caller_waited_for { have(lines) equal(vec!["static generations ended with the request scope that ran them while callers waited: 1".to_owned()]) }
        to destroys_the_offered_callbacks { have(callbacks_destroyed) equal(1) }
        to destroys_its_task { have(task_destroyed) equal(true) }
        when the_scope_leaves_its_values {
            let teardown = Teardown::Forget;
            to ends_it { have(ended) equal(true) }
            to reports_the_generation_that_a_caller_waited_for { have(lines) equal(vec!["static generations ended with the request scope that ran them while callers waited: 1".to_owned()]) }
            to leaves_the_offered_callbacks { have(callbacks_destroyed) equal(0) }
            to leaves_its_task { have(task_destroyed) equal(false) }
        }
    }
    expect(lines_after(departure)) as the_owner_scope_closing_after_its_runtime_destroyed_a_waiting_caller_and_the_task {
        when the_caller_went_first {
            let departure = Departure::CallerThenTask;
            to reports_the_generation_that_the_caller_waited_for { equal(vec!["static generations ended with the request scope that ran them while callers waited: 1".to_owned()]) }
        }
        when the_task_went_first {
            let departure = Departure::TaskThenCaller;
            to reports_the_generation_that_the_caller_waited_for { equal(vec!["static generations ended with the request scope that ran them while callers waited: 1".to_owned()]) }
        }
        when the_task_was_polled_after_the_caller_left {
            let departure = Departure::CallerThenAPollThenTask;
            to reports_nothing { equal(Vec::<String>::new()) }
        }
    }
    expect(lines_once_the_callers_left_a_task_polled_on_each_wake()) as the_owner_scope_closing_after_its_runtime_destroyed_a_task_polled_since_its_callers_left {
        to reports_nothing_whatever_the_task_waited_for { equal(None) }
    }
    expect(task_destroyed_while_unwinding()) as a_task_with_a_panicking_destructor_destroyed_during_an_unwind {
        to keeps_the_process_running { equal(Ok("survived".to_owned())) }
    }
    expect(closing_reports(destructor)) as a_scope_that_closes_while_callers_wait {
        let destructor = Destructor::Returns;
        to reports_once_how_many_generations_ended { have(lines) equal(vec!["static generations ended with the request scope that ran them while callers waited: 2".to_owned()]) }
        to leaves_nothing_to_report { have(unreported_scopes) equal(0) }
        when a_destructor_of_offered_callbacks_panics {
            let destructor = Destructor::Panics;
            to reports_once_how_many_generations_ended { have(lines) equal(vec!["static generations ended with the request scope that ran them while callers waited: 2".to_owned()]) }
            to leaves_nothing_to_report { have(unreported_scopes) equal(0) }
        }
    }
}

lets_expect! {
    expect(render_report(result, page_published, page_unread, regeneration_unavailable)) as a_render_of_a_page {
        let page_published = false;
        let page_unread = false;
        let regeneration_unavailable = false;

        when it_is_published {
            let result = RenderResult::Published;
            let page_published = true;
            to reports_nothing { equal(Vec::<String>::new()) }
            when its_regeneration_is_unavailable {
                let regeneration_unavailable = true;
                to reports_that_regeneration_is_inactive { equal(vec!["static generation of /cell installed no regeneration: its render provided no route parameters to subscribe with".to_owned()]) }
            }
        }
        when it_is_an_error_render {
            let result = RenderResult::ErrorRender;
            to reports_nothing { equal(Vec::<String>::new()) }
            when the_look_at_the_stored_page_could_not_read_it {
                let page_unread = true;
                to reports_the_look { equal(vec!["static generation of /cell could not read the stored page: the stored page cannot be read; it proceeded as if no page were stored".to_owned()]) }
            }
            when the_page_is_on_disk {
                let page_published = true;
                to reports_that_the_published_page_stays { equal(vec!["static generation of /cell rendered the status 404 Not Found; the published page was not replaced".to_owned()]) }
                when its_regeneration_is_unavailable {
                    let regeneration_unavailable = true;
                    to reports_both_in_this_order { equal(vec![
                        "static generation of /cell rendered the status 404 Not Found; the published page was not replaced".to_owned(),
                        "static generation of /cell installed no regeneration: its render provided no route parameters to subscribe with".to_owned(),
                    ]) }
                }
            }
        }
        when a_pool_of_the_policy_refused_it {
            let result = RenderResult::RefusedForWorkCapacity;
            to leaves_the_report_to_the_pool { equal(Vec::<String>::new()) }
        }
        when the_storage_limits_refused_its_publication {
            let result = RenderResult::RefusedForStorageCapacity;
            to reports_the_failure { equal(vec!["static generation of /cell failed: static storage bytes limit 8 would require 9".to_owned()]) }
        }
        when it_failed {
            let result = RenderResult::Failed;
            to reports_the_failure { equal(vec!["static generation of /cell failed: the render failed".to_owned()]) }
            when the_page_is_on_disk {
                let page_published = true;
                to reports_the_failure { equal(vec!["static generation of /cell failed: the render failed".to_owned()]) }
            }
            when its_regeneration_is_unavailable {
                let regeneration_unavailable = true;
                to reports_both_in_this_order { equal(vec![
                    "static generation of /cell failed: the render failed".to_owned(),
                    "static generation of /cell installed no regeneration: its render provided no route parameters to subscribe with".to_owned(),
                ]) }
            }
            when the_look_at_the_stored_page_could_not_read_it {
                let page_unread = true;
                to reports_both_in_this_order { equal(vec![
                    "static generation of /cell failed: the render failed".to_owned(),
                    "static generation of /cell could not read the stored page: the stored page cannot be read; it proceeded as if no page were stored".to_owned(),
                ]) }
            }
        }
    }

    expect(end_report(ended)) as the_end_of_a_work {
        when nothing_is_wanted {
            let ended = Ended::Finished;
            to is_reported_by_nobody { equal("nobody".to_owned()) }
        }
        when a_poll_of_its_task_panics {
            let ended = Ended::TaskPanicked;
            to is_reported_now { equal("static generation of /cell ended before it completed".to_owned()) }
        }
        when its_runtime_destroys_its_task {
            let ended = Ended::TaskLost;
            to is_left_to_its_owner_scope { equal("its owner scope".to_owned()) }
        }
        when its_task_takes_a_step_out_of_turn {
            let ended = Ended::Fault;
            to is_reported_now { equal("static generation of /cell ended before it completed".to_owned()) }
        }
        when its_owner_scope_closes {
            let ended = Ended::OwnerStopped;
            to is_left_to_its_owner_scope { equal("its owner scope".to_owned()) }
        }
    }

    expect(closing_report(end, generations, waited)) as a_closing_scope {
        let generations = 2;
        let waited = false;

        when no_panic_closed_it {
            let end = ScopeEnd::Returned;
            to reports_nothing { equal(None) }
            when a_caller_waited {
                let waited = true;
                to reports_how_many_generations_ended { equal(Some("static generations ended with the request scope that ran them while callers waited: 2".to_owned())) }
            }
        }
        when a_panic_closed_it {
            let end = ScopeEnd::Unwound;
            to reports_how_many_generations_ended { equal(Some("static generations ended with the request scope that ran them, which a panic closed: 2".to_owned())) }
            when a_caller_waited {
                let waited = true;
                to reports_how_many_generations_ended { equal(Some("static generations ended with the request scope that ran them, which a panic closed: 2".to_owned())) }
            }
            when no_generation_ended {
                let generations = 0;
                to reports_nothing { equal(None) }
            }
        }
    }

    expect(refusal_report(refused)) as a_refusal_before_admission {
        when the_path_names_no_page {
            let refused = Refused::InvalidPath;
            to reports_the_path { equal(Some("static generation of /cell failed: invalid static route path".to_owned())) }
        }
        when blocking_work_before_admission_failed {
            let refused = Refused::Fault;
            to reports_the_path { equal(Some("static generation of /cell failed: static work key lookup did not complete: its blocking task panicked or its thread pool stopped".to_owned())) }
        }
        when no_request_scope_is_open {
            let refused = Refused::NoScope;
            to adds_no_line_for_the_path { equal(None) }
        }
        when a_pool_refuses_it_first {
            let refused = Refused::Capacity { opens_episode: true };
            to reports_the_episode { equal(Some("static waiters capacity exhausted (limit 0); further refusals are not reported until a unit of it returns and no waiting generation takes it".to_owned())) }
        }
        when a_pool_refuses_it_again {
            let refused = Refused::Capacity { opens_episode: false };
            to reports_nothing { equal(None) }
        }
    }

    expect(errors_of_each_end()) as the_error_of_a_work_for_the_callers_that_wait_when_it_ends {
        to is_the_close_of_the_request_scope_when_its_owner_closed_and_a_render_failure_otherwise {
            equal(vec![
                (Ended::Finished, r#"Render("static generation ended")"#.to_owned()),
                (Ended::TaskPanicked, r#"Render("static render task ended before completion")"#.to_owned()),
                (Ended::TaskLost, r#"Render("static render task ended before completion")"#.to_owned()),
                (Ended::Fault, r#"Render("static generation was interrupted")"#.to_owned()),
                (Ended::OwnerStopped, "Request(Closed)".to_owned()),
            ])
        }
    }
}

/// Each way a work ends. The match has no default arm, so that a new way does
/// not compile until it is here.
fn ends() -> Vec<Ended> {
    [
        Ended::Finished,
        Ended::TaskPanicked,
        Ended::TaskLost,
        Ended::Fault,
        Ended::OwnerStopped,
    ]
    .into_iter()
    .inspect(|ended| match ended {
        Ended::Finished
        | Ended::TaskPanicked
        | Ended::TaskLost
        | Ended::Fault
        | Ended::OwnerStopped => {}
    })
    .collect()
}

/// For each of [`ends`], the error, as `Debug` writes it, that the callers
/// still waiting on the work receive.
fn errors_of_each_end() -> Vec<(Ended, String)> {
    ends()
        .into_iter()
        .map(|ended| (ended, format!("{:?}", ended.error().error)))
        .collect()
}
