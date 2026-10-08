//! The state of one static work, driven step by step without a runtime: the
//! callers are real result channels, the callbacks are stubs that record
//! where they are destroyed, and the policy has real permit pools.

use super::*;
use crate::path::ArtifactPath;
use crate::static_routes::{StaticOutcome, StaticStorageLimits, StaticWorkLimits};
use leptos::config::LeptosOptions;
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

fn callbacks(capture: Capture) -> RenderTemplate {
    RenderTemplate {
        options: LeptosOptions::builder().output_name("work_cell").build(),
        artifact: ArtifactPath::from("/cell"),
        render: Box::new(move || {
            let _capture = &capture;
            Box::pin(async { Err("the cell does not render".into()) })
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
        /// Its creator waits; the task has not run.
        Fresh,
        /// Its creator left before the task ran.
        Deserted,
        /// A render was published and subscribed; nobody waits.
        Resting,
        /// Resting, and a caller arrived and offered its callbacks.
        Offered,
        /// Resting, and a subscription fired.
        RefreshDue,
        /// Resting, a subscription fired and another work holds the only
        /// render slot.
        AwaitingSlotForRefresh,
        /// Awaiting a slot for a refresh, and the slot the other work held
        /// returned; the task has not looked for it yet.
        AwaitingSlotGranted,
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
    /// The event of a cell: something a caller or the task does.
    enum Event {
        ARequestArrives,
        /// A request arrives while other works hold every waiting unit.
        ARequestArrivesWithoutWaitingCapacity,
        /// A request arrives while other works hold every stream unit.
        ARequestArrivesWithoutStreamCapacity,
        /// A request arrives on a thread without a request scope.
        ARequestArrivesWithoutAScope,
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
        /// The task begins a render while another work holds the only render
        /// slot.
        TheTaskBeginsARenderWhileAnotherWorkRenders,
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
        Fresh | Deserted | Resting | Offered | RefreshDue => Position::Idle,
        AwaitingSlotForRefresh | AwaitingSlotGranted => Position::AwaitingSlot,
        Rendering | RenderingAbandonable => Position::Rendering,
        Abandoning => Position::Abandoning,
        Closed => return false,
    };
    let allowed: &[Position] = match event {
        Event::ARequestArrives
        | Event::ARequestArrivesWithoutWaitingCapacity
        | Event::ARequestArrivesWithoutStreamCapacity
        | Event::ARequestArrivesWithoutAScope
        | Event::ARequestArrivesWithoutAScopeOrWaitingCapacity
        | Event::ItsCallersLeave
        | Event::TheOwnerScopeCloses
        | Event::TheTaskIsLost
        | Event::TheStreamsEnd => return false,
        Event::TheTaskWaitsForDemand | Event::ASubscriptionFires => &[Position::Idle],
        Event::TheTaskBeginsARender | Event::TheTaskBeginsARenderWhileAnotherWorkRenders => {
            &[Position::Idle, Position::AwaitingSlot]
        }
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
    Refused(String),
    /// The caller found no open work and had no request scope to own one.
    Unowned(String),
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
    delivered: Vec<Result<(), String>>,
    position: Position,
    /// The admitted callers the work holds; none once it has ended.
    callers: usize,
    /// The callers of the cell that still wait for a result of the work.
    waiting: usize,
    offered: bool,
    refresh_due: bool,
    /// An installed regeneration stream of the work has not ended.
    subscribed: bool,
    /// The work is in the registry.
    registered: bool,
    /// No render slot is free once the slots the cell held outside the work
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
    root: crate::tests::TempSiteRoot,
    runtime: Arc<StaticRuntime>,
    policy: StaticRoutePolicy,
    log: Arc<Mutex<Destroyed>>,
    work: Option<Arc<StaticWork>>,
    seat: Option<TaskSeat>,
    callers: Vec<StaticCaller>,
    delivered: Vec<Result<(), String>>,
    /// The callbacks the task renders with.
    task_callbacks: Option<RenderTemplate>,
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
    fn new() -> Self {
        let root = crate::tests::temp_site_root("work_cell");
        let policy = futures::executor::block_on(StaticRoutePolicy::open(
            &*root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new()
                .with_renders(1)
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
            delivered: Vec::new(),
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
        self.admit_owned_by(regenerates, panics, crate::request::executor_scope())
    }

    fn admit_owned_by(
        &self,
        regenerates: bool,
        panics: bool,
        owner: Result<crate::request::ScopeId, crate::RequestAccessError>,
    ) -> Admission {
        self.runtime.admit(Entry {
            key: StaticWorkKey {
                entry: self.root.join("cell.html"),
                published: None,
            },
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
        let Admission::Started {
            caller,
            seat,
            callbacks,
        } = self.admit(regenerates, false)
        else {
            panic!("the first caller starts a work");
        };
        self.work = Some(seat.work.clone());
        self.seat = Some(seat);
        self.callers.push(caller);
        self.task_callbacks = Some(callbacks);
    }

    fn begin(&mut self) {
        assert!(matches!(
            poll(|cx| self.seat().poll_wanted(cx)),
            Poll::Ready(Ok(()))
        ));
        match poll(|cx| self.seat().poll_begin(cx)) {
            Poll::Ready(Ok(Begin::Render { callbacks })) => {
                if let Some(callbacks) = callbacks {
                    self.task_callbacks = Some(*callbacks);
                }
            }
            _ => panic!("the task begins a render"),
        }
    }

    /// Takes what the callers received; a caller that received its result
    /// leaves the cell.
    fn collect(&mut self) {
        let mut waiting = Vec::new();
        for mut caller in std::mem::take(&mut self.callers) {
            match poll(|cx| Pin::new(&mut caller).poll(cx)) {
                Poll::Ready(result) => self
                    .delivered
                    .push(result.map(|_| ()).map_err(|error| error.to_string())),
                Poll::Pending => waiting.push(caller),
            }
        }
        self.callers = waiting;
    }

    fn reach(standing: Standing) -> Self {
        let mut bench = Self::new();
        match standing {
            Standing::Fresh => bench.start(true),
            Standing::Deserted => {
                bench.start(true);
                bench.callers.clear();
            }
            Standing::Resting
            | Standing::Offered
            | Standing::RefreshDue
            | Standing::AwaitingSlotForRefresh
            | Standing::AwaitingSlotGranted => {
                bench.start(true);
                bench.begin();
                bench.streams = bench.seat().streams_installed().ok().unwrap();
                bench
                    .seat()
                    .deliver(Ok(StaticOutcome::Published))
                    .ok()
                    .unwrap();
                bench.collect();
                match standing {
                    Standing::Offered => {
                        let Admission::Joined { caller, unused } = bench.admit(true, false) else {
                            panic!("a request joins a resting work");
                        };
                        assert!(unused.is_none(), "the request offers its callbacks");
                        bench.callers.push(caller);
                    }
                    Standing::RefreshDue => {
                        bench.seat().subscription_fired().ok().unwrap();
                    }
                    Standing::AwaitingSlotForRefresh | Standing::AwaitingSlotGranted => {
                        bench.slots.push(bench.policy.render().unwrap());
                        bench.seat().subscription_fired().ok().unwrap();
                        assert!(poll(|cx| bench.seat().poll_begin(cx)).is_pending());
                        if standing == Standing::AwaitingSlotGranted {
                            bench.slots.clear();
                        }
                    }
                    _ => {}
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
                    assert!(matches!(
                        poll(|cx| bench.seat().poll_abandoned(cx)),
                        Poll::Ready(Ok(()))
                    ));
                }
            }
            Standing::Closed => {
                bench.start(true);
                bench.callers.clear();
                assert!(matches!(
                    poll(|cx| bench.seat().poll_wanted(cx)),
                    Poll::Ready(Err(_))
                ));
            }
        }
        bench.delivered.clear();
        *bench.log.lock().unwrap() = Destroyed::default();
        bench
    }

    /// A request arrives on a thread whose outermost request scope is
    /// `owner`.
    fn arrive(
        &mut self,
        owner: Result<crate::request::ScopeId, crate::RequestAccessError>,
    ) -> Outcome {
        match self.admit_owned_by(true, false, owner) {
            Admission::Started {
                caller,
                seat,
                callbacks,
            } => {
                self.callers.push(caller);
                self.returned.push(Box::new(seat));
                self.returned.push(Box::new(callbacks));
                Outcome::Started
            }
            Admission::Joined { caller, unused } => {
                self.callers.push(caller);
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
                Outcome::Refused(refusal.to_string())
            }
            Admission::Unowned { error, unused } => {
                self.returned.push(Box::new(unused));
                Outcome::Unowned(error.to_string())
            }
        }
    }

    fn apply(&mut self, event: Event) -> Outcome {
        match event {
            Event::ARequestArrives => self.arrive(crate::request::executor_scope()),
            Event::ARequestArrivesWithoutWaitingCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.waiter().ok()));
                self.arrive(crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutStreamCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.subscribe(1).ok()));
                self.arrive(crate::request::executor_scope())
            }
            Event::ARequestArrivesWithoutAScope => {
                self.arrive(Err(crate::RequestAccessError::MissingScope))
            }
            Event::ARequestArrivesWithoutAScopeOrWaitingCapacity => {
                self.units
                    .extend(std::iter::from_fn(|| self.policy.waiter().ok()));
                self.arrive(Err(crate::RequestAccessError::MissingScope))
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
            Event::TheTaskWaitsForDemand => match poll(|cx| self.seat().poll_wanted(cx)) {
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
            Event::TheTaskBeginsARenderWhileAnotherWorkRenders => {
                self.slots.extend(self.policy.render().ok());
                self.begin_a_render()
            }
            Event::TheTaskChecksForAbandonment => match poll(|cx| self.seat().poll_abandoned(cx)) {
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
            Event::TheTaskDeliversARender => {
                done(self.seat().deliver(Ok(StaticOutcome::Published)))
            }
        }
    }

    fn begin_a_render(&mut self) -> Outcome {
        match poll(|cx| self.seat().poll_begin(cx)) {
            Poll::Ready(Ok(Begin::Render { callbacks })) => {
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
        let (position, callers, offered, refresh_due, subscribed) = work
            .visit((), |open, _, ()| {
                let position = match open.turn {
                    Turn::Idle => Position::Idle,
                    Turn::AwaitingSlot { .. } => Position::AwaitingSlot,
                    Turn::Rendering => Position::Rendering,
                    Turn::Abandoning => Position::Abandoning,
                };
                (
                    position,
                    open.callers.len(),
                    open.offered.is_held(),
                    open.refresh_due,
                    open.streams.any_live(),
                )
            })
            .0
            .unwrap_or((Position::Closed, 0, false, false, false));
        let waiting = self
            .callers
            .iter()
            .filter(|caller| Arc::ptr_eq(&caller.work, work))
            .count();
        let address = Arc::as_ptr(work).addr();
        let registered = self
            .runtime
            .snapshot()
            .iter()
            .any(|row| row.work == address);
        self.returned.clear();
        self.units.clear();
        self.slots.clear();
        let slot_held = self.policy.render().is_err();
        let (waiting_units, stream_units) = self.policy.units_in_use();
        Seen {
            was_open,
            outcome,
            delivered: self.delivered.clone(),
            position,
            callers,
            waiting,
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

/// What a cell shows, and where its callbacks were destroyed once every
/// value of the cell is gone.
fn cell(standing: Standing, event: Event) -> (Seen, Destroyed) {
    let mut bench = Bench::reach(standing);
    let was_open = bench.is_open();
    let outcome = bench.apply(event);
    let discarded = {
        let log = bench.log.lock().unwrap();
        log.under_a_lock + log.outside_the_locks
    };
    let seen = bench.see(was_open, outcome, discarded);
    let log = bench.log.clone();
    drop(bench);
    let destroyed = std::mem::take(&mut *log.lock().unwrap());
    (seen, destroyed)
}

fn after(standing: Standing, event: Event) -> Seen {
    cell(standing, event).0
}

/// The cells of the whole table that `violates` names a fault for.
fn violations(
    violates: impl Fn(Standing, Event, &Seen, &Destroyed) -> Option<&'static str>,
) -> Vec<String> {
    let mut found = Vec::new();
    for &standing in Standing::ALL {
        for &event in Event::ALL {
            match std::panic::catch_unwind(|| cell(standing, event)) {
                Ok((seen, destroyed)) => {
                    if let Some(fault) = violates(standing, event, &seen, &destroyed) {
                        found.push(format!("{standing:?} x {event:?}: {fault}"));
                    }
                }
                Err(_) => found.push(format!("{standing:?} x {event:?}: panicked")),
            }
        }
    }
    found
}

/// The cells where an ended work still holds the render slot, a stream
/// unit or a registry entry, where the waiting units in use differ in number
/// from the callers the work holds, where a caller of an ended work still
/// waits, where the callers that wait on an open work differ in number from
/// the callers it holds, where a caller lost its result channel without a
/// result, where callbacks are offered while nobody waits, or where the work
/// waits for a slot without a due refresh.
fn broken_invariants() -> Vec<String> {
    violations(|_, _, seen, _| {
        if seen.position == Position::Closed && seen.slot_held {
            Some("an ended work holds the render slot")
        } else if seen.position == Position::Closed && seen.stream_units > 0 {
            Some("an ended work holds stream units")
        } else if seen.waiting_units != seen.callers as u64 {
            Some("the waiting units in use differ in number from the callers the work holds")
        } else if seen.position == Position::Closed && seen.registered {
            Some("an ended work stays registered")
        } else if seen.position == Position::Closed && seen.waiting > 0 {
            Some("a caller of an ended work still waits")
        } else if seen.position != Position::Closed && seen.waiting != seen.callers {
            Some("the callers that wait differ in number from the callers the work holds")
        } else if seen
            .delivered
            .contains(&Err("static render was cancelled".to_owned()))
        {
            Some("a caller lost its result channel without a result")
        } else if seen.offered && seen.callers == 0 {
            Some("callbacks are offered while nobody waits")
        } else if seen.position == Position::AwaitingSlot && !seen.refresh_due {
            Some("the work waits for a slot without a due refresh")
        } else {
            None
        }
    })
}

/// The cells whose callbacks were destroyed under a lock, until every value
/// of the cell is gone.
fn values_destroyed_under_a_lock() -> Vec<String> {
    violations(|_, _, _, destroyed| {
        (destroyed.under_a_lock > 0).then_some("callbacks destroyed under a lock")
    })
}

/// The cells where a request on a thread without a request scope is
/// unowned although its work was open when it arrived, or is answered
/// otherwise although its work was not open.
fn misread_missing_scopes() -> Vec<String> {
    violations(|_, event, seen, _| {
        let without_a_scope = matches!(
            event,
            Event::ARequestArrivesWithoutAScope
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
        } else if seen
            .delivered
            .iter()
            .any(|delivered| delivered != &Err("static generation was interrupted".to_owned()))
        {
            Some("a caller did not receive the interruption")
        } else {
            None
        }
    })
}

/// A caller arrives at a resting work with callbacks whose destructor
/// panics, and the task is lost. Whether the loss panicked, whether the
/// ended work stayed registered, and what the arrival of the next caller
/// returns.
fn panicking_destructor() -> (bool, bool, Outcome) {
    let mut bench = Bench::reach(Standing::Resting);
    let Admission::Joined { caller, .. } = bench.admit(true, true) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let seat = bench.seat.take();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(seat))).is_err();
    let registered = !bench.runtime.snapshot().is_empty();
    let outcome = bench.apply(Event::ARequestArrives);
    (panicked, registered, outcome)
}

/// The scope of the bench owns two works: a resting one, at which a caller
/// offered callbacks whose destructor panics, then a fresh one of another
/// page. The scope closes. Whether closing it panicked, and how many registry
/// entries are left.
fn scope_closing_over_a_panicking_destructor() -> (bool, usize) {
    let mut bench = Bench::reach(Standing::Resting);
    let Admission::Joined { caller, .. } = bench.admit(true, true) else {
        panic!("a request joins a resting work");
    };
    bench.callers.push(caller);
    let Admission::Started { caller, seat, .. } = bench.runtime.admit(Entry {
        key: StaticWorkKey {
            entry: bench.root.join("other.html"),
            published: None,
        },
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

const UNWINDING_CHILD: &str = "LEPTOS_NTEX_WHILE_OPEN_UNWINDING_CHILD";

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
/// that re-executes this binary for the selected leaf; returns the exit code
/// of the child, `None` when a signal ended it.
fn task_destroyed_while_unwinding() -> Option<i32> {
    if std::env::var_os(UNWINDING_CHILD).is_some() {
        let mut bench = Bench::reach(Standing::Fresh);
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
        std::process::exit(0);
    }
    let leaf = std::thread::current().name().unwrap().to_owned();
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--test-threads=1"])
        .env(UNWINDING_CHILD, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .code()
}

const LOST: &str = "static render task ended before completion";
const OWNER_STOPPED: &str = "static generation ended with the request scope that ran it";

lets_expect! {
    expect(after(standing, event)) as a_static_work {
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
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused("static waiters capacity exhausted (limit 4)".to_owned())) }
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
            }
            when the_task_begins_a_render_while_another_work_renders {
                let event = Event::TheTaskBeginsARenderWhileAnotherWorkRenders;
                to begins_nothing { have(outcome) equal(Outcome::Nothing) }
                to refuses_its_creator_for_the_render_slot { have(delivered) equal(vec![Err("static renders capacity exhausted (limit 1)".to_owned())]) }
            }
            when the_task_is_lost {
                let event = Event::TheTaskIsLost;
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(LOST.to_owned())]) }
                to leaves_the_registry { have(registered) equal(false) }
            }
            when the_owner_scope_closes {
                let event = Event::TheOwnerScopeCloses;
                to ends { have(position) equal(Position::Closed) }
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(OWNER_STOPPED.to_owned())]) }
                to leaves_the_registry { have(registered) equal(false) }
                to returns_the_waiting_unit_of_the_creator { have(waiting_units) equal(0) }
                to returns_the_stream_unit_it_reserved { have(stream_units) equal(0) }
            }
            when a_request_arrives_without_a_scope {
                let event = Event::ARequestArrivesWithoutAScope;
                to shares_the_render_of_its_creator { have(outcome) equal(Outcome::Shared) }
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
        when a_refresh_is_due {
            let standing = Standing::RefreshDue;
            when the_task_begins_a_render {
                let event = Event::TheTaskBeginsARender;
                to renders_with_its_callbacks { have(outcome) equal(Outcome::RenderWithItsCallbacks) }
                to holds_the_render_slot { have(slot_held) equal(true) }
            }
            when the_task_begins_a_render_while_another_work_renders {
                let event = Event::TheTaskBeginsARenderWhileAnotherWorkRenders;
                to waits_for_the_slot { have(position) equal(Position::AwaitingSlot) }
                to is_handed_the_slot_once_it_returns { have(slot_held) equal(true) }
            }
        }
        when awaiting_a_slot_for_a_refresh {
            let standing = Standing::AwaitingSlotForRefresh;
            when a_request_arrives {
                to is_refused_with_the_stored_refusal { have(outcome) equal(Outcome::Refused("static renders capacity exhausted (limit 1)".to_owned())) }
            }
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_with_the_stored_refusal { have(outcome) equal(Outcome::Refused("static renders capacity exhausted (limit 1)".to_owned())) }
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
                to is_refused_with_the_stored_refusal { have(outcome) equal(Outcome::Refused("static renders capacity exhausted (limit 1)".to_owned())) }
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
        when rendering {
            let standing = Standing::Rendering;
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
                to answers_the_creator_with_an_error { have(delivered) equal(vec![Err(OWNER_STOPPED.to_owned())]) }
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
            when a_request_arrives_without_waiting_capacity {
                let event = Event::ARequestArrivesWithoutWaitingCapacity;
                to is_refused_for_waiting_capacity { have(outcome) equal(Outcome::Refused("static waiters capacity exhausted (limit 4)".to_owned())) }
            }
            when a_request_arrives_without_stream_capacity {
                let event = Event::ARequestArrivesWithoutStreamCapacity;
                to is_refused_for_stream_capacity { have(outcome) equal(Outcome::Refused("static subscriptions capacity exhausted (limit 2)".to_owned())) }
            }
            when a_request_arrives_without_a_scope {
                let event = Event::ARequestArrivesWithoutAScope;
                to is_refused_without_starting_a_work { have(outcome) equal(Outcome::Unowned("no active RequestScope on this thread".to_owned())) }
            }
            when a_request_arrives_without_a_scope_or_waiting_capacity {
                let event = Event::ARequestArrivesWithoutAScopeOrWaitingCapacity;
                to is_refused_for_the_missing_scope { have(outcome) equal(Outcome::Unowned("no active RequestScope on this thread".to_owned())) }
            }
        }
    }

    expect(broken_invariants()) as every_transition {
        to keeps_the_invariants { equal(Vec::<String>::new()) }
    }
    expect(values_destroyed_under_a_lock()) as every_transition_and_its_aftermath {
        to destroys_application_values_outside_the_locks { equal(Vec::<String>::new()) }
    }
    expect(misread_missing_scopes()) as a_request_without_a_request_scope {
        to is_answered_by_an_open_work_and_unowned_without_one { equal(Vec::<String>::new()) }
    }
    expect(interrupted_steps()) as a_step_out_of_turn {
        to ends_the_work_as_interrupted { equal(Vec::<String>::new()) }
    }
    expect(panicking_destructor()) as a_panicking_destructor_of_offered_callbacks {
        to leaves_the_work_usable { equal((true, false, Outcome::Started)) }
    }
    expect(scope_closing_over_a_panicking_destructor()) as the_owner_scope_closing_over_a_panicking_destructor {
        to ends_every_work_it_owns { equal((true, 0)) }
    }
    expect(task_destroyed_while_unwinding()) as a_task_with_a_panicking_destructor_destroyed_during_an_unwind {
        to keeps_the_process_running { equal(Some(0)) }
    }
}
