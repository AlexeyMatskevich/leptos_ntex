use super::*;
#[cfg(all(test, unix))]
use crate::static_routes::outcome_fixture::{Generated, IoValue, PolicyErrorValue};
use lets_expect::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a pool of `limit` units shows to a permit of `demand` units and to
/// a permit of `extra` units asked for while the first is held.
#[derive(Debug, PartialEq)]
struct Admission {
    /// Whether the permit of `demand` units was taken.
    accepted: bool,
    /// Whether the permit of `extra` units was taken while it was held.
    extra_accepted: bool,
    /// The units in use while the first permit is held.
    used_while_held: u64,
    /// The units in use after the first permit returned.
    used_after_the_return: u64,
}

fn admission(limit: Option<u64>, demand: u64, extra: u64) -> Admission {
    let pool = PermitPool::new("specimen", limit);
    let first = pool.acquire(demand);
    let accepted = first.is_ok();
    let extra_accepted = pool.acquire(extra).is_ok();
    let during = pool.state.lock().unwrap().used;
    drop(first);
    let after = pool.state.lock().unwrap().used;
    Admission {
        accepted,
        extra_accepted,
        used_while_held: during,
        used_after_the_return: after,
    }
}

#[derive(Default)]
struct WakeCount(AtomicUsize);
impl futures::task::ArcWake for WakeCount {
    fn wake_by_ref(wake: &Arc<Self>) {
        wake.0.fetch_add(1, Ordering::SeqCst);
    }
}
/// A caller of a pool of render slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Caller {
    A,
    B,
}

/// What callers do at a pool of render slots. The pool has a limit of one
/// slot, held by a permit, unless a variant says otherwise.
#[derive(Clone, Copy)]
enum Queueing {
    /// The held slot returns, then A asks.
    AskingAfterTheReturn,
    /// A asks while the slot is held.
    AskingWhileHeld,
    /// A asks while the slot is held, and looks for it again before it
    /// returns.
    AskingAgainBeforeTheReturn,
    /// A waits, and the held slot returns.
    WaitingForTheReturn,
    /// Under a limit of two, A waits while one permit holds both slots, and
    /// that permit returns.
    WaitingForAReturnOfTwoSlots,
    /// A waits, and a permit of no slots returns.
    WaitingWhileAPermitOfNoSlotsReturns,
    /// A waits and leaves the queue.
    LeavingTheQueue,
    /// A waits, leaves the queue, and the held slot returns.
    LeavingBeforeTheReturn,
    /// A waits, the held slot returns, and A leaves before it looks for the
    /// slot.
    LeavingAfterTheReturn,
    /// A, then B, wait; the held slot returns, and A leaves before it looks
    /// for the slot.
    LeavingAfterTheReturnWhileAnotherWaits,
    /// Under a limit of zero, A asks.
    AskingWithoutSlots,
}

/// What the callers of a pool of render slots received once each caller
/// still in the queue has looked for its slot.
#[derive(Debug, PartialEq)]
struct Queue {
    /// The callers that hold a slot, in the order they got it.
    served: Vec<Caller>,
    /// The callers refused without a place in the queue.
    refused: Vec<Caller>,
    /// The callers whose waker was woken.
    woken: Vec<Caller>,
    /// The slots in use.
    used: u64,
    /// The places in the queue.
    waiting: usize,
}

/// A pool of render slots and its callers, each with its own waker.
struct QueueBench {
    pool: Arc<PermitPool>,
    held: Option<Permit>,
    callers: Vec<(Caller, Arc<WakeCount>, Arc<futures::task::AtomicWaker>)>,
    tickets: Vec<(Caller, Ticket)>,
    served: Vec<(Caller, Permit)>,
    refused: Vec<Caller>,
}

impl QueueBench {
    /// A pool with `limit` slots, all of them held by one permit.
    fn held(limit: u64) -> Self {
        let pool = PermitPool::new("renders", Some(limit));
        let held = pool.acquire(limit).unwrap();
        let callers = [Caller::A, Caller::B]
            .into_iter()
            .map(|caller| {
                let count = Arc::new(WakeCount::default());
                let wake = Arc::new(futures::task::AtomicWaker::new());
                wake.register(&futures::task::waker(count.clone()));
                (caller, count, wake)
            })
            .collect();
        Self {
            pool,
            held: Some(held),
            callers,
            tickets: Vec::new(),
            served: Vec::new(),
            refused: Vec::new(),
        }
    }

    fn ask(&mut self, caller: Caller) {
        let (_, _, wake) = self
            .callers
            .iter()
            .find(|(asking, ..)| *asking == caller)
            .unwrap();
        match self.pool.take_or_queue(wake) {
            Taken::Permit(slot) => self.served.push((caller, slot)),
            Taken::Queued { ticket, .. } => self.tickets.push((caller, ticket)),
            Taken::Refused(_) => self.refused.push(caller),
        }
    }

    /// Each caller in the queue looks for its slot once.
    fn look(&mut self) {
        for (caller, ticket) in &mut self.tickets {
            if let Some(slot) = ticket.redeem() {
                self.served.push((*caller, slot));
            }
        }
    }

    fn leave(&mut self, caller: Caller) {
        self.tickets.retain(|(queued, _)| *queued != caller);
    }

    fn release(&mut self) {
        self.held = None;
    }

    fn see(mut self) -> Queue {
        self.look();
        let state = self.pool.lock();
        Queue {
            served: self.served.iter().map(|(caller, _)| *caller).collect(),
            refused: self.refused.clone(),
            woken: self
                .callers
                .iter()
                .filter(|(_, count, _)| count.0.load(Ordering::SeqCst) > 0)
                .map(|(caller, ..)| *caller)
                .collect(),
            used: state.used,
            waiting: state.queue.len(),
        }
    }
}

fn queueing(case: Queueing) -> Queue {
    let limit = match case {
        Queueing::WaitingForAReturnOfTwoSlots => 2,
        Queueing::AskingWithoutSlots => 0,
        _ => 1,
    };
    let mut bench = QueueBench::held(limit);
    match case {
        Queueing::AskingAfterTheReturn => {
            bench.release();
            bench.ask(Caller::A);
        }
        Queueing::AskingWhileHeld | Queueing::AskingWithoutSlots => bench.ask(Caller::A),
        Queueing::AskingAgainBeforeTheReturn => {
            bench.ask(Caller::A);
            bench.look();
        }
        Queueing::WaitingForTheReturn | Queueing::WaitingForAReturnOfTwoSlots => {
            bench.ask(Caller::A);
            bench.release();
        }
        Queueing::WaitingWhileAPermitOfNoSlotsReturns => {
            bench.ask(Caller::A);
            drop(bench.pool.acquire(0).unwrap());
        }
        Queueing::LeavingTheQueue => {
            bench.ask(Caller::A);
            bench.leave(Caller::A);
        }
        Queueing::LeavingBeforeTheReturn => {
            bench.ask(Caller::A);
            bench.leave(Caller::A);
            bench.release();
        }
        Queueing::LeavingAfterTheReturn => {
            bench.ask(Caller::A);
            bench.release();
            bench.leave(Caller::A);
        }
        Queueing::LeavingAfterTheReturnWhileAnotherWaits => {
            bench.ask(Caller::A);
            bench.ask(Caller::B);
            bench.release();
            bench.leave(Caller::A);
        }
    }
    bench.see()
}

/// Who of the callers of [`two_waiting_callers`] got the returned slot.
#[derive(Debug, PartialEq)]
struct ReturnedSlot {
    /// Whether the third caller, which does not wait, was refused.
    third_caller_refused: bool,
    /// Whether caller A was served.
    a_served: bool,
    /// Whether caller B was served.
    b_served: bool,
}

/// One render slot is held while caller A, then caller B, ask for it and
/// wait. The slot returns, a third caller asks for a slot without waiting,
/// then A and B look for theirs.
fn two_waiting_callers() -> ReturnedSlot {
    let mut bench = QueueBench::held(1);
    bench.ask(Caller::A);
    bench.ask(Caller::B);
    bench.release();
    let late = bench.pool.acquire(1);
    let queue = bench.see();
    ReturnedSlot {
        third_caller_refused: late.is_err(),
        a_served: queue.served.contains(&Caller::A),
        b_served: queue.served.contains(&Caller::B),
    }
}

/// Whether a unit is taken from a pool whose lock a panicking thread
/// poisoned, and the units in use after it returns; `Err` when the pool
/// panicked.
fn poisoned_pool() -> Result<(bool, u64), String> {
    let pool = PermitPool::new("renders", Some(1));
    let poisoner = pool.clone();
    let _ = std::thread::spawn(move || {
        let _state = poisoner.state.lock().unwrap();
        // Unwinds without the panic hook, so that the report of a run shows
        // only the panics a specification does not expect.
        std::panic::resume_unwind(Box::new("a panic while the pool lock is held"));
    })
    .join();
    assert!(
        pool.state.is_poisoned(),
        "the panicking thread poisons the lock"
    );
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let permit = pool.acquire(1);
        let taken = permit.is_ok();
        drop(permit);
        (taken, pool.lock().used)
    }))
    .map_err(|_| "the pool panicked".to_owned())
}

/// What the runtime holds for the site root before the call.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Before {
    Nothing,
    /// The handle of the root that the fixture opens first.
    TheHandle,
}
/// Whether the runtime started generating into the site root before the
/// call: under the handle that it holds, or without a policy.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Generation {
    NotStarted,
    Started,
}
/// The handle of the site root that the call supplies.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Supplied {
    /// The handle that the fixture opens first.
    TheFirstHandle,
    /// A handle that the fixture opens after it, at the same path.
    AnotherHandle,
    /// A handle that the fixture opens after it, through a symlink to the
    /// root.
    AnotherHandleThroughASymlink,
}
/// What the runtime does with another site root before the call.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Elsewhere {
    NoOtherRoot,
    /// It generates into it under a policy of that root.
    UnderItsPolicy,
    /// It generates into it without a policy.
    WithoutAPolicy,
}
/// The side of a route list call that a binding goes through.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Through {
    /// `configure_routes` with a listing.
    Listing,
    /// `configure_generator` with the generator.
    Generator,
}
/// The handle that a runtime holds for a site root after a binding.
#[cfg(all(test, unix))]
#[derive(Debug)]
enum Held {
    /// The handle of the root that the fixture opens first: the handle bound
    /// before the call where one is, and the handle supplied wherever
    /// another handle is not.
    This,
    /// A handle of the root that the fixture opens after it.
    Another,
    /// No entry for the root.
    Nothing,
    /// No handle: the runtime generates into the root without a policy.
    AGenerationWithoutAPolicy,
}
/// What a binding gave, and what the runtime then holds.
#[cfg(all(test, unix))]
#[derive(Debug)]
struct BindingOutcome {
    /// The outcome of the binding.
    result: Result<(), StaticPolicyError>,
    /// What the runtime holds for the root.
    held_for_the_root: Held,
    /// What the runtime holds for the other root, where there is one.
    held_for_the_other_root: Option<Held>,
}
/// The outcome of a binding of the handle that `supplied` names through
/// `through`, on a runtime that holds what `before` says for the root, has
/// started generating into it as `generation` says and does what
/// `elsewhere` says with another root; what the runtime then holds for the
/// root, and what it holds for the other root, where there is one.
#[cfg(all(test, unix))]
fn binding(
    before: Before,
    generation: Generation,
    supplied: Supplied,
    elsewhere: Elsewhere,
    through: Through,
) -> BindingOutcome {
    crate::tests::support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("static_policy_binding");
        let policy =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        let links = crate::tests::support::root::TempRoot::new("static_policy_binding_links");
        let other_path = match supplied {
            Supplied::AnotherHandleThroughASymlink => {
                std::os::unix::fs::symlink(&*root, links.join("alias")).unwrap();
                links.join("alias")
            }
            Supplied::TheFirstHandle | Supplied::AnotherHandle => root.to_path_buf(),
        };
        let other = StaticRoutePolicy::open(
            &other_path,
            StaticStorageLimits::new(),
            StaticWorkLimits::new(),
        )
        .await
        .unwrap();
        // A private runtime keeps this spec independent of the process runtime.
        let listing = crate::routes::NtexRouteListing {
            runtime: Arc::new(StaticRuntime::default()),
            ..Default::default()
        };
        let key = |root: &std::path::Path| {
            RootKey::of_root(&crate::fs_boundary::SiteRoot::existing(root).unwrap())
        };
        // The same runtime already generates into a different root.
        let other_root = match elsewhere {
            Elsewhere::NoOtherRoot => None,
            Elsewhere::UnderItsPolicy | Elsewhere::WithoutAPolicy => Some(
                crate::tests::support::root::TempRoot::new("static_policy_binding_other"),
            ),
        };
        let mut foreign = None;
        if let Some(other_root) = &other_root {
            if let Elsewhere::UnderItsPolicy = elsewhere {
                let policy = StaticRoutePolicy::open(
                    &**other_root,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .unwrap();
                policy
                    .configure_routes(std::slice::from_ref(&listing))
                    .unwrap();
                foreign = Some(policy);
            }
            listing
                .runtime
                .policy
                .lock()
                .unwrap()
                .start(&key(other_root))
                .unwrap();
        }
        if let Before::TheHandle = before {
            policy
                .configure_routes(std::slice::from_ref(&listing))
                .unwrap();
        }
        if let Generation::Started = generation {
            listing
                .runtime
                .policy
                .lock()
                .unwrap()
                .start(&key(&root))
                .unwrap();
        }
        let supplied = match supplied {
            Supplied::TheFirstHandle => &policy,
            Supplied::AnotherHandle | Supplied::AnotherHandleThroughASymlink => &other,
        };
        let result = match through {
            Through::Listing => supplied.configure_routes(std::slice::from_ref(&listing)),
            Through::Generator => {
                supplied.configure_generator(&crate::StaticRouteGenerator::with_runtime(
                    &leptos_router::RouteList::default(),
                    || (),
                    crate::environment::AppContext::new(|| {}),
                    listing.runtime.clone(),
                ))
            }
        };
        let held = |root: &std::path::Path, first: Option<&StaticRoutePolicy>| {
            let state = listing.runtime.policy.lock().unwrap();
            match state.roots.get(&key(root)) {
                None => Held::Nothing,
                Some(RootState::Unmanaged(_)) => Held::AGenerationWithoutAPolicy,
                Some(RootState::Bound(bound))
                    if first.is_some_and(|first| Arc::ptr_eq(&bound.0, &first.0)) =>
                {
                    Held::This
                }
                Some(RootState::Bound(_)) => Held::Another,
            }
        };
        BindingOutcome {
            result,
            held_for_the_root: held(&root, Some(&policy)),
            held_for_the_other_root: other_root
                .map(|other_root| held(&other_root, foreign.as_ref())),
        }
    })
}

/// Where the future of `StaticRoutePolicy::open` is awaited.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Awaited {
    /// Inside a running ntex System.
    InsideAnNtexSystem,
    /// By `futures::executor::block_on`, where no ntex System runs, as from a
    /// build step.
    WhereNoNtexSystemRuns,
}

/// What the open of the storage meets.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug)]
enum Installation {
    /// A root without a policy: the storage opens.
    Opens,
    /// A root whose installed policy has other limits.
    FindsAnotherPolicy,
    /// The open panics as it starts.
    Panics,
}

/// What `StaticRoutePolicy::open` gave its caller.
#[cfg(all(test, unix))]
#[derive(Debug, PartialEq, Eq)]
enum Opening {
    /// A policy.
    Opened,
    /// Another error.
    Refused(PolicyErrorValue),
    /// [`StaticPolicyError::Blocking`] of a step, with its message.
    Incomplete(&'static str, String),
    /// A panic that unwound out of the call that awaits the future.
    Unwound,
}

/// The thread on which the open of the storage started.
#[cfg(all(test, unix))]
#[derive(Debug, PartialEq, Eq)]
enum Ran {
    /// The thread that polled the future of `StaticRoutePolicy::open`.
    OnThePollingThread,
    /// Another thread.
    OnAnotherThread,
    /// The open did not start.
    Never,
}

/// Awaits `StaticRoutePolicy::open` where `awaited` says, for a fresh root
/// on which the open of the storage meets what `installation` says.
#[cfg(all(test, unix))]
fn opening(awaited: Awaited, installation: Installation) -> (Opening, Ran) {
    let root = crate::tests::support::root::TempRoot::new("static_policy_opening");
    let path = root.to_path_buf();
    if let Installation::FindsAnotherPolicy = installation {
        installed(
            &path,
            StaticStorageLimits::new().with_namespace_entries(1000),
            true,
        )
        .expect("the first policy installs");
    }
    let (started, starts) = std::sync::mpsc::channel();
    let _armed = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::PolicyStorageOpening,
        crate::checkpoint::Key::path(&path),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = started.send(std::thread::current().id());
            if let Installation::Panics = installation {
                // `resume_unwind` skips the panic hook, so the panic prints
                // nothing.
                std::panic::resume_unwind(Box::new("the open of the storage panics"));
            }
            Ok(())
        })),
    );
    let (polled, polling) = std::sync::mpsc::channel();
    let open = move || async move {
        let _ = polled.send(std::thread::current().id());
        StaticRoutePolicy::open(&path, StaticStorageLimits::new(), StaticWorkLimits::new())
            .await
            .map_or_else(
                |error| match error {
                    StaticPolicyError::Blocking { step } => {
                        Opening::Incomplete(step, error.to_string())
                    }
                    error => Opening::Refused(PolicyErrorValue::of(&error)),
                },
                |_| Opening::Opened,
            )
    };
    let opening = match awaited {
        Awaited::InsideAnNtexSystem => crate::tests::support::runtime::run(open),
        Awaited::WhereNoNtexSystemRuns => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                futures::executor::block_on(open())
            }))
            .unwrap_or(Opening::Unwound)
        }
    };
    let polling = polling.recv().expect("the future of the open is polled");
    let ran = match starts.try_recv() {
        Ok(thread) if thread == polling => Ran::OnThePollingThread,
        Ok(_) => Ran::OnAnotherThread,
        Err(_) => Ran::Never,
    };
    (opening, ran)
}

/// The message of the error of an installation that panicked.
#[cfg(all(test, unix))]
const PANICKED: &str = "static policy installation did not complete: its blocking task panicked or its thread pool stopped";

lets_expect! {
    expect(admission(limit, demand, extra)) as static_permit_admission {
        let limit = None;
        let demand = 64;
        let extra = 1;
        to returns_unlimited_demand_on_drop { equal(Admission { accepted: true, extra_accepted: true, used_while_held: 64, used_after_the_return: 0 }) }
        when capacity_is_limited {
            let limit = Some(2);
            let demand = 2;
            to admits_the_exact_limit_and_refuses_additional_demand { equal(Admission { accepted: true, extra_accepted: false, used_while_held: 2, used_after_the_return: 0 }) }
            when capacity_is_zero {
                let limit = Some(0);
                let demand = 1;
                to refuses_positive_demand { equal(Admission { accepted: false, extra_accepted: false, used_while_held: 0, used_after_the_return: 0 }) }
                when demand_is_zero {
                    let demand = 0;
                    to admits_empty_demand { equal(Admission { accepted: true, extra_accepted: false, used_while_held: 0, used_after_the_return: 0 }) }
                }
            }
        }
        when accounting_would_overflow {
            let demand = u64::MAX;
            to refuses_without_changing_the_held_count { equal(Admission { accepted: true, extra_accepted: false, used_while_held: u64::MAX, used_after_the_return: 0 }) }
        }
    }
    expect(queueing(case)) as a_render_slot_pool {
        let case = Queueing::AskingWhileHeld;

        when a_caller_asks_after_the_slot_was_released {
            let case = Queueing::AskingAfterTheReturn;
            to is_served_at_once { have(served) equal(vec![Caller::A]) }
            to queues_nobody { have(waiting) equal(0) }
        }
        when the_slot_is_held {
            to serves_nobody { have(served) equal(vec![]) }
            to queues_the_caller { have(waiting) equal(1) }
            to keeps_the_slot_in_use { have(used) equal(1) }
            when the_caller_looks_again_before_the_slot_returns {
                let case = Queueing::AskingAgainBeforeTheReturn;
                to keeps_one_place_for_it { have(waiting) equal(1) }
            }
            when the_slot_returns {
                let case = Queueing::WaitingForTheReturn;
                to wakes_the_waiting_caller { have(woken) equal(vec![Caller::A]) }
                to hands_it_the_slot { have(served) equal(vec![Caller::A]) }
                to keeps_the_slot_in_use { have(used) equal(1) }
                to empties_the_queue { have(waiting) equal(0) }
                when in_a_permit_of_two_slots {
                    let case = Queueing::WaitingForAReturnOfTwoSlots;
                    to hands_one_to_the_waiting_caller { have(served) equal(vec![Caller::A]) }
                    to frees_the_other { have(used) equal(1) }
                }
            }
            when a_permit_of_no_slots_returns {
                let case = Queueing::WaitingWhileAPermitOfNoSlotsReturns;
                to wakes_nobody { have(woken) equal(vec![]) }
                to keeps_the_caller_queued { have(waiting) equal(1) }
            }
            when a_waiting_ticket_is_dropped {
                let case = Queueing::LeavingTheQueue;
                to leaves_the_queue { have(waiting) equal(0) }
                when the_slot_returns {
                    let case = Queueing::LeavingBeforeTheReturn;
                    to frees_it { have(used) equal(0) }
                    to wakes_nobody { have(woken) equal(vec![]) }
                }
            }
            when a_granted_ticket_is_dropped {
                let case = Queueing::LeavingAfterTheReturn;
                to returns_the_slot { have(used) equal(0) }
                when another_caller_waits {
                    let case = Queueing::LeavingAfterTheReturnWhileAnotherWaits;
                    to hands_the_slot_to_it { have(served) equal(vec![Caller::B]) }
                    to keeps_the_slot_in_use { have(used) equal(1) }
                }
            }
        }
        when the_pool_has_no_slots {
            let case = Queueing::AskingWithoutSlots;
            to refuses_the_caller { have(refused) equal(vec![Caller::A]) }
            to queues_nobody { have(waiting) equal(0) }
        }
    }
    expect(two_waiting_callers()) as render_slot_queue {
        when a_slot_is_released_while_two_callers_wait {
            to goes_to_the_longest_waiting_caller { equal(ReturnedSlot { third_caller_refused: true, a_served: true, b_served: false }) }
        }
    }
    expect(poisoned_pool()) as a_permit_pool_whose_lock_was_poisoned {
        to keeps_counting_its_units { equal(Ok((true, 0))) }
    }
}

// An application binds a policy handle for its site root through a listing
// or the generator: the outcome of the call, and what the runtime then holds
// for the root and for another root it serves.
//
// What the runtime holds for the root, whether generation into it started
// and the handle supplied meet in the entry of the root in `PolicyState` and
// in the branch of `PolicyState::check`, so they are crossed in full; without
// a bound handle, another handle at the same path meets the state of the
// first one and is left out. The other root of the runtime and the side of
// the call are independent of them: the entries are keyed by their root, and
// both sides bind through one `bind`. Each of their states meets each state
// of the other levels in at least one leaf.
#[cfg(all(test, unix))]
lets_expect! {
    expect(binding(before, generation, supplied, elsewhere, through)) as static_policy_binding {
        let before = Before::Nothing;
        let generation = Generation::NotStarted;
        let supplied = Supplied::TheFirstHandle;
        let elsewhere = Elsewhere::NoOtherRoot;
        let through = Through::Listing;
        // Every leaf passes one listing of one runtime.
        to binds_the_shared_runtime { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
        when it_goes_through_the_generator {
            let through = Through::Generator;
            to binds_the_shared_runtime { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
        }
        when the_handle_was_opened_through_a_symlink_to_the_root {
            let supplied = Supplied::AnotherHandleThroughASymlink;
            to binds_it_for_the_root_that_the_symlink_names { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::Another, held_for_the_other_root: None }) }
        }
        when the_same_handle_is_repeated {
            let before = Before::TheHandle;
            to keeps_the_binding { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
            when it_goes_through_the_generator {
                let through = Through::Generator;
                to keeps_the_binding { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
            }
        }
        when another_handle_is_supplied {
            let before = Before::TheHandle;
            let supplied = Supplied::AnotherHandle;
            to refuses_and_preserves_the_original {
                match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
            }
            when it_goes_through_the_generator {
                let through = Through::Generator;
                to refuses_and_preserves_the_original {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
                }
            }
            when it_was_opened_through_a_symlink_to_the_root {
                let supplied = Supplied::AnotherHandleThroughASymlink;
                to refuses_and_preserves_the_original {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
                }
            }
            when the_runtime_generates_into_another_root_without_a_policy {
                let elsewhere = Elsewhere::WithoutAPolicy;
                to refuses_and_preserves_the_original_and_the_other_root {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::AGenerationWithoutAPolicy) })
                }
            }
        }
        when the_root_has_started_generating_under_the_handle {
            let before = Before::TheHandle;
            let generation = Generation::Started;
            to keeps_the_binding { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
            when it_goes_through_the_generator {
                let through = Through::Generator;
                to keeps_the_binding { match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: None }) }
            }
            when another_handle_is_supplied {
                let supplied = Supplied::AnotherHandle;
                to refuses_and_preserves_the_original {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
                }
                when it_goes_through_the_generator {
                    let through = Through::Generator;
                    to refuses_and_preserves_the_original {
                        match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
                    }
                }
                when the_runtime_already_serves_another_managed_root {
                    let elsewhere = Elsewhere::UnderItsPolicy;
                    to refuses_and_preserves_the_original_and_the_other_root {
                        match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::This) })
                    }
                }
                when it_was_opened_through_a_symlink_to_the_root {
                    let supplied = Supplied::AnotherHandleThroughASymlink;
                    to refuses_and_preserves_the_original {
                        match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: None })
                    }
                    when the_runtime_generates_into_another_root_without_a_policy {
                        let elsewhere = Elsewhere::WithoutAPolicy;
                        to refuses_and_preserves_the_original_and_the_other_root {
                            match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::AGenerationWithoutAPolicy) })
                        }
                        when it_goes_through_the_generator {
                            let through = Through::Generator;
                            to refuses_and_preserves_the_original_and_the_other_root {
                                match_pattern!(BindingOutcome { result: Err(StaticPolicyError::ConflictingPolicy), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::AGenerationWithoutAPolicy) })
                            }
                        }
                    }
                }
            }
        }
        when the_root_has_started_generating_without_a_policy {
            let generation = Generation::Started;
            to refuses_late_configuration_and_binds_nothing {
                match_pattern!(BindingOutcome { result: Err(StaticPolicyError::AlreadyStarted), held_for_the_root: Held::AGenerationWithoutAPolicy, held_for_the_other_root: None })
            }
            when it_goes_through_the_generator {
                let through = Through::Generator;
                to refuses_late_configuration_and_binds_nothing {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::AlreadyStarted), held_for_the_root: Held::AGenerationWithoutAPolicy, held_for_the_other_root: None })
                }
            }
            when the_handle_was_opened_through_a_symlink_to_the_root {
                let supplied = Supplied::AnotherHandleThroughASymlink;
                to refuses_late_configuration_and_binds_nothing {
                    match_pattern!(BindingOutcome { result: Err(StaticPolicyError::AlreadyStarted), held_for_the_root: Held::AGenerationWithoutAPolicy, held_for_the_other_root: None })
                }
                when the_runtime_already_serves_another_managed_root {
                    let elsewhere = Elsewhere::UnderItsPolicy;
                    to refuses_late_configuration_and_binds_nothing_for_this_root {
                        match_pattern!(BindingOutcome { result: Err(StaticPolicyError::AlreadyStarted), held_for_the_root: Held::AGenerationWithoutAPolicy, held_for_the_other_root: Some(Held::This) })
                    }
                }
            }
        }
        when the_runtime_already_serves_another_managed_root {
            let elsewhere = Elsewhere::UnderItsPolicy;
            to binds_this_root_independently {
                match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::This) })
            }
            when it_goes_through_the_generator {
                let through = Through::Generator;
                to binds_this_root_independently {
                    match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::This) })
                }
            }
        }
        when the_runtime_generates_into_another_root_without_a_policy {
            let elsewhere = Elsewhere::WithoutAPolicy;
            to binds_this_root_independently {
                match_pattern!(BindingOutcome { result: Ok(()), held_for_the_root: Held::This, held_for_the_other_root: Some(Held::AGenerationWithoutAPolicy) })
            }
        }
    }
}

#[cfg(all(test, unix))]
mod route_list {
    use super::*;
    use leptos::prelude::*;
    use leptos_router::{
        components::{Route, Router, Routes},
        path,
    };

    /// The routes of the app of a `generate_route_list*` call and the paths
    /// that the call excludes.
    #[derive(Clone, Copy, Debug)]
    enum Shape {
        /// The route `/page`; nothing is excluded.
        Routes,
        /// No router; nothing is excluded.
        NoRoutes,
        /// The route `/page`, which is excluded.
        EveryRouteExcluded,
        /// The routes `/page` and `/other`; `/other` is excluded.
        OneRouteExcluded,
        /// The route `/page`; `/elsewhere`, which is no route, is excluded.
        PathOfNoRouteExcluded,
    }

    impl Shape {
        fn app(self) -> impl Fn() -> AnyView + Clone + Send + 'static {
            move || match self {
                Shape::NoRoutes => view! { <h1>"no routes"</h1> }.into_any(),
                Shape::Routes | Shape::EveryRouteExcluded | Shape::PathOfNoRouteExcluded => view! {
                    <Router>
                        <Routes fallback=|| ()>
                            <Route path=path!("/page") view=|| "page"/>
                        </Routes>
                    </Router>
                }
                .into_any(),
                Shape::OneRouteExcluded => view! {
                    <Router>
                        <Routes fallback=|| ()>
                            <Route path=path!("/page") view=|| "page"/>
                            <Route path=path!("/other") view=|| "other"/>
                        </Routes>
                    </Router>
                }
                .into_any(),
            }
        }

        fn excluded(self) -> Option<Vec<String>> {
            match self {
                Shape::Routes | Shape::NoRoutes => None,
                Shape::EveryRouteExcluded => Some(vec!["/page".to_owned()]),
                Shape::OneRouteExcluded => Some(vec!["/other".to_owned()]),
                Shape::PathOfNoRouteExcluded => Some(vec!["/elsewhere".to_owned()]),
            }
        }
    }

    /// A listing of the call, by its path and whether it is excluded.
    #[derive(Clone, Copy, Debug)]
    struct Listing {
        path: &'static str,
        excluded: bool,
    }

    /// The side of the call that a policy is bound through first.
    #[derive(Clone, Copy, Debug)]
    enum Order {
        /// `configure_routes` with the listing, then `configure_generator`
        /// with the generator and another handle.
        ListingFirst,
        /// `configure_generator` with the generator, then `configure_routes`
        /// with the listing and another handle.
        GeneratorFirst,
    }

    /// The outcome of a binding.
    #[derive(Clone, Debug, PartialEq)]
    enum Outcome {
        Bound,
        Conflicting,
        Started,
        Refused(PolicyErrorValue),
    }

    fn outcome<T>(result: Result<T, StaticPolicyError>) -> Outcome {
        match result {
            Ok(_) => Outcome::Bound,
            Err(StaticPolicyError::ConflictingPolicy) => Outcome::Conflicting,
            Err(StaticPolicyError::AlreadyStarted) => Outcome::Started,
            Err(error) => Outcome::Refused(PolicyErrorValue::of(&error)),
        }
    }

    /// Opens two handles of a policy for a fresh site root, walks the app of
    /// `shape`, binds one handle through one side of the call by `order`
    /// and the other handle through the other side: the outcome of each
    /// binding, or what is missing.
    fn bindings(
        shape: Shape,
        listing: Listing,
        order: Order,
    ) -> Result<(Outcome, Outcome), String> {
        crate::tests::support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("route_list_runtime");
            let first = StaticRoutePolicy::open(
                &*root,
                StaticStorageLimits::new(),
                StaticWorkLimits::new(),
            )
            .await
            .map_err(|error| error.to_string())?;
            let other = StaticRoutePolicy::open(
                &*root,
                StaticStorageLimits::new(),
                StaticWorkLimits::new(),
            )
            .await
            .map_err(|error| error.to_string())?;
            let (routes, generator) =
                crate::generate_route_list_with_exclusions_and_ssg(shape.app(), shape.excluded());
            let found = routes
                .iter()
                .find(|route| route.path() == listing.path && route.exclude == listing.excluded)
                .ok_or_else(|| {
                    let listed = routes
                        .iter()
                        .map(|route| (route.path().to_owned(), route.exclude))
                        .collect::<Vec<_>>();
                    format!("no listing {listing:?} among {listed:?}")
                })?;
            let found = std::slice::from_ref(found);
            Ok(match order {
                Order::ListingFirst => (
                    outcome(first.configure_routes(found)),
                    outcome(other.configure_generator(&generator)),
                ),
                Order::GeneratorFirst => (
                    outcome(first.configure_generator(&generator)),
                    outcome(other.configure_routes(found)),
                ),
            })
        })
    }

    const PAGE: Listing = Listing {
        path: "/page",
        excluded: false,
    };

    lets_expect! {
        expect(bindings(shape, listing, order)) as a_policy_bound_through_one_side_of_a_route_list_call {
            let order = Order::ListingFirst;
            when the_app_has_a_route {
                let shape = Shape::Routes;
                let listing = PAGE;
                to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                when the_generator_is_bound_first {
                    let order = Order::GeneratorFirst;
                    to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                }
            }
            when the_app_has_no_routes {
                let shape = Shape::NoRoutes;
                let listing = Listing { path: "/", excluded: false };
                to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                when the_generator_is_bound_first {
                    let order = Order::GeneratorFirst;
                    to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                }
            }
            when every_route_is_excluded {
                let shape = Shape::EveryRouteExcluded;
                let listing = Listing { path: "/page", excluded: true };
                to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                when the_generator_is_bound_first {
                    let order = Order::GeneratorFirst;
                    to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                }
            }
            when one_of_two_routes_is_excluded {
                let shape = Shape::OneRouteExcluded;
                when the_listing_is_of_the_route_that_stays {
                    let listing = PAGE;
                    to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                    when the_generator_is_bound_first {
                        let order = Order::GeneratorFirst;
                        to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                    }
                }
                when the_listing_is_of_the_excluded_route {
                    let listing = Listing { path: "/other", excluded: true };
                    to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                    when the_generator_is_bound_first {
                        let order = Order::GeneratorFirst;
                        to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                    }
                }
            }
            when a_path_that_is_no_route_is_excluded {
                let shape = Shape::PathOfNoRouteExcluded;
                let listing = Listing { path: "/elsewhere", excluded: true };
                to refuses_another_handle_through_the_generator { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                when the_generator_is_bound_first {
                    let order = Order::GeneratorFirst;
                    to refuses_another_handle_through_the_listing { equal(Ok((Outcome::Bound, Outcome::Conflicting))) }
                }
            }
        }
    }

    /// Two handles of the policy of `root`, a site root into which no
    /// generation has started, or the error of an open.
    async fn two_handles(root: &Path) -> Result<(StaticRoutePolicy, StaticRoutePolicy), String> {
        let open =
            || StaticRoutePolicy::open(root, StaticStorageLimits::new(), StaticWorkLimits::new());
        let first = open().await.map_err(|error| error.to_string())?;
        let other = open().await.map_err(|error| error.to_string())?;
        Ok((first, other))
    }

    /// The listings and the generator of a `generate_route_list*` call for
    /// the app of `shape`, which share a runtime of their own.
    fn call(
        shape: Shape,
    ) -> (
        Vec<crate::routes::NtexRouteListing>,
        crate::StaticRouteGenerator,
    ) {
        crate::generate_route_list_with_exclusions_and_ssg(shape.app(), shape.excluded())
    }

    /// A binding that prepares a leaf, or its error.
    fn prepared(result: Result<(), StaticPolicyError>) -> Result<(), String> {
        result.map_err(|error| format!("a binding before the call: {error}"))
    }

    /// What a runtime holds for a site root, besides nothing and the handle
    /// that a leaf supplies.
    #[derive(Clone, Copy, Debug)]
    enum Holds {
        /// Another handle of the root.
        AnotherHandle,
        /// The generation into the root that it started without a policy.
        AGenerationWithoutAPolicy,
    }

    /// The runtime of the process that a leaf observes.
    #[derive(Clone, Copy, Debug)]
    enum Observed {
        /// The runtime of a `generate_route_list*` call.
        OfACall,
        /// The runtime that listings and generators composed by hand share.
        OfHandComposedListings,
    }

    /// Makes the runtime of `listings` and `generator` hold what `holds`
    /// says for `root`: binds `another` through `listings`, or starts
    /// generating into `root` through `generator`.
    async fn hold(
        holds: Holds,
        another: &StaticRoutePolicy,
        listings: &[crate::routes::NtexRouteListing],
        generator: crate::StaticRouteGenerator,
        root: &Path,
    ) -> Result<(), String> {
        match holds {
            Holds::AnotherHandle => prepared(another.configure_routes(listings)),
            Holds::AGenerationWithoutAPolicy => {
                let options = leptos::config::LeptosOptions::builder()
                    .output_name("route_list_runtime")
                    .site_root(root.to_string_lossy().into_owned())
                    .build();
                // The app has no static route; the start of the generation
                // is what matters, not its report.
                let _ = generator.try_generate(&options).await;
                Ok(())
            }
        }
    }

    /// What the slice of listings of a binding holds.
    #[derive(Clone, Copy, Debug)]
    enum Span {
        /// The two listings of one call, one of them of an excluded path.
        OneCall,
        /// The listings of two calls, those of one call apart: the first
        /// listing of the first call, the listing of the second, then the
        /// second listing of the first.
        TwoCalls,
        /// As `TwoCalls`, after the handle was bound through the generator
        /// of the first call.
        TwoCallsOneBound,
    }

    /// Binds a handle of a fresh site root through the listings of `span`,
    /// then another handle through the generator of each call: the outcome
    /// of the first binding and of each later one in the order of the
    /// calls, or what is missing, such as a first binding that has not
    /// returned.
    fn spanning(span: Span) -> Result<(Outcome, Vec<Outcome>), String> {
        crate::tests::support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("route_list_span");
            let (first, other) = two_handles(&root).await?;
            let (listings, generators) = match span {
                Span::OneCall => {
                    let (listings, generator) = call(Shape::OneRouteExcluded);
                    (listings, vec![generator])
                }
                Span::TwoCalls | Span::TwoCallsOneBound => {
                    let (a, generator_a) = call(Shape::OneRouteExcluded);
                    let (b, generator_b) = call(Shape::Routes);
                    if let Span::TwoCallsOneBound = span {
                        prepared(first.configure_generator(&generator_a))?;
                    }
                    let listings = vec![a[0].clone(), b[0].clone(), a[1].clone()];
                    (listings, vec![generator_a, generator_b])
                }
            };
            // A binding that locks a runtime twice waits without end.
            let bound = crate::tests::support::blocking::answered(
                "the binding through the listings returns",
                move || outcome(first.configure_routes(&listings)),
            )?;
            let later = generators
                .iter()
                .map(|generator| outcome(other.configure_generator(generator)))
                .collect();
            Ok((bound, later))
        })
    }

    /// What the runtime that does not refuse the supplied handle holds for
    /// the root.
    #[derive(Clone, Copy, Debug)]
    enum Accepting {
        /// Nothing.
        Free,
        /// The supplied handle.
        BoundToTheHandle,
    }

    /// The outcomes of the bindings of [`refused_by_one_of_two`] for one
    /// root.
    #[derive(Clone, Debug, PartialEq)]
    struct RefusedForARoot {
        /// The supplied handle through the listings of A and B.
        supplied_through_both_calls: Outcome,
        /// The other handle through the listings of the runtime that does
        /// not refuse.
        other_through_the_accepting_runtime: Outcome,
        /// The supplied handle through the listings of the runtime that
        /// refuses.
        supplied_through_the_refusing_runtime: Outcome,
    }

    /// Two calls A and B, and two fresh site roots P and Q, each with a
    /// supplied handle and another one. For P, the runtime of A holds what
    /// `refusal` says and that of B what `accepting` says; for Q, the other
    /// way round. For each root, in the order P, Q: the outcome of binding
    /// the supplied handle through the listings of A and B, then of binding
    /// the other handle through the listings of the runtime that does not
    /// refuse, then of binding the supplied handle through those of the
    /// runtime that refuses; or what is missing.
    fn refused_by_one_of_two(
        refusal: Holds,
        accepting: Accepting,
    ) -> Result<Vec<RefusedForARoot>, String> {
        crate::tests::support::runtime::run(move || async move {
            let roots = [
                crate::tests::support::root::TempRoot::new("route_list_refused_p"),
                crate::tests::support::root::TempRoot::new("route_list_refused_q"),
            ];
            let handles = [two_handles(&roots[0]).await?, two_handles(&roots[1]).await?];
            let (a, generator_a) = call(Shape::Routes);
            let (b, generator_b) = call(Shape::Routes);
            // Whatever the order of the runtimes in the binding, for one
            // of the roots the runtime that does not refuse comes first.
            let roles = [
                (&roots[0], &handles[0], (&a, generator_a), &b),
                (&roots[1], &handles[1], (&b, generator_b), &a),
            ];
            let mut cells = Vec::new();
            for (root, (supplied, another), (refusing, generator), accepted) in roles {
                if let Accepting::BoundToTheHandle = accepting {
                    prepared(supplied.configure_routes(accepted))?;
                }
                hold(refusal, another, refusing, generator, root).await?;
                cells.push((supplied, another, refusing, accepted));
            }
            let both = a.iter().chain(&b).cloned().collect::<Vec<_>>();
            Ok(cells
                .into_iter()
                .map(|(supplied, another, refusing, accepted)| RefusedForARoot {
                    supplied_through_both_calls: outcome(supplied.configure_routes(&both)),
                    other_through_the_accepting_runtime: outcome(
                        another.configure_routes(accepted),
                    ),
                    supplied_through_the_refusing_runtime: outcome(
                        supplied.configure_routes(refusing),
                    ),
                })
                .collect())
        })
    }

    /// The outcomes of the bindings of [`refused_by_both`].
    #[derive(Debug, PartialEq)]
    struct RefusedByBoth {
        /// The supplied handle through the listings of A and B.
        through_both_calls: Outcome,
        /// The supplied handle through the listings of A.
        through_a: Outcome,
        /// The supplied handle through the listings of B.
        through_b: Outcome,
    }

    /// Two calls A and B, and a fresh site root for which A holds another
    /// handle and B generates without a policy: the outcome of binding the
    /// supplied handle through the listings of A and B, then through those
    /// of A, then through those of B; or what is missing.
    fn refused_by_both() -> Result<RefusedByBoth, String> {
        crate::tests::support::runtime::run(|| async {
            let root = crate::tests::support::root::TempRoot::new("route_list_refused_twice");
            let (supplied, another) = two_handles(&root).await?;
            let (a, generator_a) = call(Shape::Routes);
            let (b, generator_b) = call(Shape::Routes);
            hold(Holds::AnotherHandle, &another, &a, generator_a, &root).await?;
            hold(
                Holds::AGenerationWithoutAPolicy,
                &another,
                &b,
                generator_b,
                &root,
            )
            .await?;
            let both = a.iter().chain(&b).cloned().collect::<Vec<_>>();
            Ok(RefusedByBoth {
                through_both_calls: outcome(supplied.configure_routes(&both)),
                through_a: outcome(supplied.configure_routes(&a)),
                through_b: outcome(supplied.configure_routes(&b)),
            })
        })
    }

    /// The outcomes of the bindings of [`beside`].
    #[derive(Debug, PartialEq)]
    struct Beside {
        /// A handle through the listings of B.
        first_through_the_listings_of_b: Outcome,
        /// Another handle through the generator of B.
        other_through_the_generator_of_b: Outcome,
        /// The first handle through the listings of A.
        first_through_the_listings_of_a: Outcome,
    }

    /// Two calls A and B, and a fresh site root for which A holds what
    /// `elsewhere` says: the outcome of binding a handle through the
    /// listings of B, then of binding another handle through the generator
    /// of B, then of binding the first handle through the listings of A;
    /// or what is missing.
    fn beside(elsewhere: Holds) -> Result<Beside, String> {
        crate::tests::support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("route_list_beside");
            let (first, other) = two_handles(&root).await?;
            let (a, generator_a) = call(Shape::Routes);
            let (b, generator_b) = call(Shape::Routes);
            hold(elsewhere, &other, &a, generator_a, &root).await?;
            Ok(Beside {
                first_through_the_listings_of_b: outcome(first.configure_routes(&b)),
                other_through_the_generator_of_b: outcome(other.configure_generator(&generator_b)),
                first_through_the_listings_of_a: outcome(first.configure_routes(&a)),
            })
        })
    }

    /// The outcomes of the bindings of [`through_no_listing`].
    #[derive(Debug, PartialEq)]
    struct ThroughNoListing {
        /// The supplied handle through no listing.
        supplied_through_no_listing: Outcome,
        /// Another handle through the listings of the runtime.
        other_through_the_runtime: Outcome,
        /// The supplied handle through the listings of the runtime.
        supplied_through_the_runtime: Outcome,
    }

    /// A fresh site root, and the runtime `observed` of the process, which
    /// holds for the root what `held` says, nothing for `None`: the outcome
    /// of binding the supplied handle through no listing, then of binding
    /// another handle through the listings of that runtime, then of binding
    /// the supplied handle through them; or what is missing.
    fn through_no_listing(
        observed: Observed,
        held: Option<Holds>,
    ) -> Result<ThroughNoListing, String> {
        crate::tests::support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("route_list_no_listing");
            let (supplied, another) = two_handles(&root).await?;
            let (a, generator_a) = match observed {
                Observed::OfACall => call(Shape::Routes),
                Observed::OfHandComposedListings => (
                    vec![crate::routes::NtexRouteListing::default()],
                    crate::StaticRouteGenerator::new(
                        &leptos_router::RouteList::default(),
                        || (),
                        || {},
                    ),
                ),
            };
            if let Some(held) = held {
                hold(held, &another, &a, generator_a, &root).await?;
            }
            Ok(ThroughNoListing {
                supplied_through_no_listing: outcome(supplied.configure_routes(&[])),
                other_through_the_runtime: outcome(another.configure_routes(&a)),
                supplied_through_the_runtime: outcome(supplied.configure_routes(&a)),
            })
        })
    }

    /// The outcome of binding `handle` through `listings` on a thread of
    /// its own, once the binding returns.
    fn binding_aside(
        handle: StaticRoutePolicy,
        listings: Vec<crate::routes::NtexRouteListing>,
    ) -> std::sync::mpsc::Receiver<Outcome> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(outcome(handle.configure_routes(&listings)));
        });
        receiver
    }

    /// The outcomes of the bindings of [`overlapping`].
    #[derive(Debug, PartialEq)]
    struct Overlapping {
        /// The binding of the first handle through the listings of A and B.
        first: Outcome,
        /// The binding of the other handle through the same listings.
        other: Outcome,
        /// The bindings of the other handle through the generator of each
        /// call, in the order of the calls.
        later: Vec<Outcome>,
    }

    /// Two calls A and B, and two handles of a fresh site root. The first
    /// handle is bound through the listings of A and B on a thread of its
    /// own and held after it locked one runtime and before it locks the
    /// other; the other handle is bound through the same listings, the
    /// runtime that is not locked first, on another thread, and the first
    /// binding goes on once the other reaches the runtime that the first
    /// has locked. Then the other handle is bound through the generator of
    /// each call. The outcome of the first binding and of the other, then
    /// of each later binding in the order of the calls; or what is missing,
    /// such as a binding that has not returned.
    fn overlapping() -> Result<Overlapping, String> {
        use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
        crate::tests::support::runtime::run(|| async {
            let root = crate::tests::support::root::TempRoot::new("route_list_overlap");
            let (first, other) = two_handles(&root).await?;
            let (a, generator_a) = call(Shape::Routes);
            let (b, generator_b) = call(Shape::Routes);
            let calls = [a[0].clone(), b[0].clone()];
            let locking = |index: usize| Key::address(&*calls[index].runtime);
            // The runtime that the first binding locks first, by its index
            // in `calls`; the binding is held before it locks the other.
            let locked = Arc::new(Mutex::new(None));
            let (mut held, pass) = crate::tests::support::gate::gate();
            let pass = Arc::new(Mutex::new(Some(pass)));
            let _held = [0, 1].map(|index| {
                let (locked, pass) = (locked.clone(), pass.clone());
                arm_blocking(
                    BlockingStep::PolicyRuntimeLocking,
                    locking(index),
                    BlockingAction::Run(Box::new(move || {
                        let mut locked = locked.lock().unwrap();
                        if locked.is_none() {
                            *locked = Some(index);
                            return Ok(());
                        }
                        drop(locked);
                        if let Some(pass) = pass.lock().unwrap().take() {
                            pass.through_blocking();
                        }
                        Ok(())
                    })),
                )
            });
            let first_returned = binding_aside(first, calls.to_vec());
            held.reached("the first binding has locked one runtime")
                .await;
            let locked_first = locked
                .lock()
                .unwrap()
                .expect("the first binding passed the place of a runtime");
            let (arrived, arrival) = futures::channel::oneshot::channel();
            let _arrival = arm_blocking(
                BlockingStep::PolicyRuntimeLocking,
                locking(locked_first),
                BlockingAction::Run(Box::new(move || {
                    let _ = arrived.send(());
                    Ok(())
                })),
            );
            let other_returned = binding_aside(
                other.clone(),
                vec![calls[1 - locked_first].clone(), calls[locked_first].clone()],
            );
            let _ = crate::tests::support::runtime::within(
                "the other binding reaches the runtime that the first has locked",
                arrival,
            )
            .await;
            held.open();
            // Bindings that wait for each other's lock never return.
            let deadline = crate::tests::step_deadline();
            let first_outcome = first_returned
                .recv_timeout(deadline)
                .map_err(|_| "the first binding has not returned".to_owned())?;
            let other_outcome = other_returned
                .recv_timeout(deadline)
                .map_err(|_| "the other binding has not returned".to_owned())?;
            let later = [generator_a, generator_b]
                .iter()
                .map(|generator| outcome(other.configure_generator(generator)))
                .collect();
            Ok(Overlapping {
                first: first_outcome,
                other: other_outcome,
                later,
            })
        })
    }

    // An application binds a policy handle for its site root on every
    // runtime behind a route list call, or on none of them: the outcome of
    // the call, and what each runtime of the process then holds for the
    // root, by the outcome of a later binding through it.
    lets_expect! {
        expect(spanning(span)) as a_policy_bound_through_the_listings_of_a_call {
            when they_are_the_listings_of_one_route_list_call {
                let span = Span::OneCall;
                to binds_the_runtime_of_the_call { equal(Ok((Outcome::Bound, vec![Outcome::Conflicting]))) }
            }
            when they_are_the_listings_of_two_route_list_calls {
                let span = Span::TwoCalls;
                to binds_the_runtime_of_each_call {
                    equal(Ok((Outcome::Bound, vec![Outcome::Conflicting, Outcome::Conflicting])))
                }
                when one_of_the_calls_is_already_bound_to_the_handle {
                    let span = Span::TwoCallsOneBound;
                    to binds_the_runtime_of_the_other_call_too {
                        equal(Ok((Outcome::Bound, vec![Outcome::Conflicting, Outcome::Conflicting])))
                    }
                }
            }
            // Not opened: a binding through a generator, which is of one call.
        }
        expect(through_no_listing(observed, held)) as a_policy_bound_through_no_listing {
            // Not opened: a runtime that holds the supplied handle, which no
            // runtime refuses.
            // Crossed in full with what the runtime holds: one check decides by both.
            let observed = Observed::OfACall;
            let held = None;
            to succeeds_and_binds_no_runtime {
                equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Bound, supplied_through_the_runtime: Outcome::Conflicting }))
            }
            when a_runtime_of_the_process_holds_another_handle_for_the_root {
                let held = Some(Holds::AnotherHandle);
                to succeeds_and_leaves_the_runtime {
                    equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Bound, supplied_through_the_runtime: Outcome::Conflicting }))
                }
            }
            when a_runtime_of_the_process_generates_into_the_root_without_a_policy {
                let held = Some(Holds::AGenerationWithoutAPolicy);
                to succeeds_and_leaves_the_runtime {
                    equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Started, supplied_through_the_runtime: Outcome::Started }))
                }
            }
            when the_runtime_is_the_one_of_hand_composed_listings {
                let observed = Observed::OfHandComposedListings;
                to succeeds_and_binds_no_runtime {
                    equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Bound, supplied_through_the_runtime: Outcome::Conflicting }))
                }
                when it_holds_another_handle_for_the_root {
                    let held = Some(Holds::AnotherHandle);
                    to succeeds_and_leaves_the_runtime {
                        equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Bound, supplied_through_the_runtime: Outcome::Conflicting }))
                    }
                }
                when it_generates_into_the_root_without_a_policy {
                    let held = Some(Holds::AGenerationWithoutAPolicy);
                    to succeeds_and_leaves_the_runtime {
                        equal(Ok(ThroughNoListing { supplied_through_no_listing: Outcome::Bound, other_through_the_runtime: Outcome::Started, supplied_through_the_runtime: Outcome::Started }))
                    }
                }
            }
        }
        expect(refused_by_one_of_two(refusal, accepting)) as a_policy_refused_by_one_of_two_runtimes {
            let accepting = Accepting::Free;
            when it_holds_another_handle_for_the_root {
                let refusal = Holds::AnotherHandle;
                to binds_neither_runtime {
                    equal(Ok(vec![RefusedForARoot { supplied_through_both_calls: Outcome::Conflicting, other_through_the_accepting_runtime: Outcome::Bound, supplied_through_the_refusing_runtime: Outcome::Conflicting }; 2]))
                }
                when the_other_runtime_is_already_bound_to_the_handle {
                    let accepting = Accepting::BoundToTheHandle;
                    to leaves_the_other_runtime_bound_to_it {
                        equal(Ok(vec![RefusedForARoot { supplied_through_both_calls: Outcome::Conflicting, other_through_the_accepting_runtime: Outcome::Conflicting, supplied_through_the_refusing_runtime: Outcome::Conflicting }; 2]))
                    }
                }
            }
            when it_has_started_generating_into_the_root_without_a_policy {
                let refusal = Holds::AGenerationWithoutAPolicy;
                to binds_neither_runtime {
                    equal(Ok(vec![RefusedForARoot { supplied_through_both_calls: Outcome::Started, other_through_the_accepting_runtime: Outcome::Bound, supplied_through_the_refusing_runtime: Outcome::Started }; 2]))
                }
                when the_other_runtime_is_already_bound_to_the_handle {
                    let accepting = Accepting::BoundToTheHandle;
                    to leaves_the_other_runtime_bound_to_it {
                        equal(Ok(vec![RefusedForARoot { supplied_through_both_calls: Outcome::Started, other_through_the_accepting_runtime: Outcome::Conflicting, supplied_through_the_refusing_runtime: Outcome::Started }; 2]))
                    }
                }
            }
        }
        expect(refused_by_both()) as a_policy_refused_by_two_runtimes_for_different_reasons {
            to refuses_with_one_of_the_reasons_and_binds_neither {
                match_pattern!(Ok(RefusedByBoth { through_both_calls: Outcome::Conflicting | Outcome::Started, through_a: Outcome::Conflicting, through_b: Outcome::Started }))
            }
        }
        expect(beside(elsewhere)) as a_policy_bound_while_another_runtime_of_the_process_uses_the_root {
            when it_holds_another_handle_for_the_root {
                let elsewhere = Holds::AnotherHandle;
                to binds_the_runtime_of_the_call_and_leaves_the_other {
                    equal(Ok(Beside { first_through_the_listings_of_b: Outcome::Bound, other_through_the_generator_of_b: Outcome::Conflicting, first_through_the_listings_of_a: Outcome::Conflicting }))
                }
            }
            when it_generates_into_the_root_without_a_policy {
                let elsewhere = Holds::AGenerationWithoutAPolicy;
                to binds_the_runtime_of_the_call_and_leaves_the_other {
                    equal(Ok(Beside { first_through_the_listings_of_b: Outcome::Bound, other_through_the_generator_of_b: Outcome::Conflicting, first_through_the_listings_of_a: Outcome::Started }))
                }
            }
        }
        expect(overlapping()) as a_binding_that_another_handle_overlaps_across_two_runtimes {
            to binds_both_runtimes_and_the_other_handle_is_refused {
                equal(Ok(Overlapping { first: Outcome::Bound, other: Outcome::Conflicting, later: vec![Outcome::Conflicting, Outcome::Conflicting] }))
            }
        }
    }
}

/// An error with a cause of its own, which an `io::Error` can wrap.
#[derive(Debug)]
struct Layered;
impl fmt::Display for Layered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the layer failed")
    }
}
impl std::error::Error for Layered {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&LayerCause)
    }
}
/// The cause of [`Layered`].
#[derive(Debug)]
struct LayerCause;
impl fmt::Display for LayerCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the cause of the layer")
    }
}
impl std::error::Error for LayerCause {}

/// An `io::Error` of each form: of a kind, of an OS code, with a message,
/// and wrapping an error with a cause of its own.
fn io_errors() -> Vec<io::Error> {
    vec![
        io::Error::from(io::ErrorKind::PermissionDenied),
        io::Error::from_raw_os_error(2),
        io::Error::new(io::ErrorKind::PermissionDenied, "controlled storage denial"),
        io::Error::other(Layered),
    ]
}

/// A value of each variant of [`StaticStorageError`], and of `Io` with each
/// of [`io_errors`]. The match has no default arm, so that a new variant
/// does not compile until it has a value here.
fn storage_errors() -> Vec<StaticStorageError> {
    [
        StaticStorageError::Busy,
        StaticStorageError::LimitExceeded {
            resource: "bytes",
            limit: 8,
            required: 9,
        },
        StaticStorageError::PolicyMismatch,
        StaticStorageError::PolicyNotInstalled,
        StaticStorageError::BindingRequired,
        StaticStorageError::InvalidPolicy,
        StaticStorageError::UnsupportedRoot,
        StaticStorageError::UnsupportedPlatform,
        StaticStorageError::Io(Arc::new(io::Error::from(io::ErrorKind::NotFound))),
        StaticStorageError::Overflow,
        StaticStorageError::MetadataTooLarge {
            limit: 4,
            required: 5,
        },
    ]
    .into_iter()
    .flat_map(|error| match error {
        StaticStorageError::Io(_) => io_errors()
            .into_iter()
            .map(StaticStorageError::from)
            .collect(),
        StaticStorageError::Busy
        | StaticStorageError::LimitExceeded { .. }
        | StaticStorageError::PolicyMismatch
        | StaticStorageError::PolicyNotInstalled
        | StaticStorageError::BindingRequired
        | StaticStorageError::InvalidPolicy
        | StaticStorageError::UnsupportedRoot
        | StaticStorageError::UnsupportedPlatform
        | StaticStorageError::Overflow
        | StaticStorageError::MetadataTooLarge { .. } => vec![error],
    })
    .collect()
}

/// A value of each variant of [`StaticPolicyError`]: `Storage` with each of
/// [`storage_errors`], `Request` with each `RequestAccessError`, and
/// `Blocking` with each step of the adapter that gives it. The match has no
/// default arm, so that a new variant does not compile until it has a value
/// here.
fn policy_errors() -> Vec<StaticPolicyError> {
    [
        StaticPolicyError::Storage(StaticStorageError::Busy),
        StaticPolicyError::WorkCapacity {
            resource: "renders",
            limit: 1,
        },
        StaticPolicyError::AlreadyStarted,
        StaticPolicyError::ConflictingPolicy,
        StaticPolicyError::Render("the render failed".to_owned()),
        StaticPolicyError::UnlistedRoute,
        StaticPolicyError::Request(RequestAccessError::MissingScope),
        StaticPolicyError::Blocking {
            step: "static work key lookup",
        },
        StaticPolicyError::InvalidPath,
    ]
    .into_iter()
    .flat_map(|error| match error {
        StaticPolicyError::Storage(_) => storage_errors()
            .into_iter()
            .map(StaticPolicyError::Storage)
            .collect(),
        StaticPolicyError::Request(_) => [
            RequestAccessError::MissingScope,
            RequestAccessError::WrongThread,
            RequestAccessError::Closed,
        ]
        .into_iter()
        .map(StaticPolicyError::Request)
        .collect(),
        StaticPolicyError::Blocking { .. } => [
            "static work key lookup",
            "static page publication",
            "static policy installation",
        ]
        .into_iter()
        .map(|step| StaticPolicyError::Blocking { step })
        .collect(),
        StaticPolicyError::WorkCapacity { .. }
        | StaticPolicyError::AlreadyStarted
        | StaticPolicyError::ConflictingPolicy
        | StaticPolicyError::Render(_)
        | StaticPolicyError::UnlistedRoute
        | StaticPolicyError::InvalidPath => vec![error],
    })
    .collect()
}

/// The text of `error`, then the text of each error of its chain of
/// `source`.
fn chain(error: &(dyn std::error::Error + 'static)) -> Vec<String> {
    std::iter::successors(Some(error), |error| error.source())
        .map(ToString::to_string)
        .collect()
}

/// The errors, as `Debug` writes them, whose chain has one text twice.
fn repeating<E: std::error::Error + 'static>(errors: Vec<E>) -> Vec<String> {
    errors
        .iter()
        .filter(|error| {
            let texts = chain(*error);
            texts
                .iter()
                .enumerate()
                .any(|(at, text)| texts[..at].contains(text))
        })
        .map(|error| format!("{error:?}"))
        .collect()
}

/// The errors, as `Debug` writes them, that clear on their own by
/// [`StaticPolicyError::is_admission`].
fn clearing_on_their_own(errors: Vec<StaticPolicyError>) -> Vec<String> {
    errors
        .iter()
        .filter(|error| error.is_admission())
        .map(|error| format!("{error:?}"))
        .collect()
}

/// The errors, as `Debug` writes them, that are not equal to themselves.
fn unequal_to_themselves(errors: Vec<StaticStorageError>) -> Vec<String> {
    errors
        .iter()
        .filter(|&error| *error != error.clone())
        .map(|error| format!("{error:?}"))
        .collect()
}

/// The pairs of errors of different variants, as `Debug` writes them, whose
/// `Display` writes one text.
fn sharing_a_text(errors: Vec<StaticStorageError>) -> Vec<(String, String)> {
    errors
        .iter()
        .enumerate()
        .flat_map(|(at, error)| {
            errors[..at]
                .iter()
                .filter(move |earlier| {
                    std::mem::discriminant(*earlier) != std::mem::discriminant(error)
                        && earlier.to_string() == error.to_string()
                })
                .map(move |earlier| (format!("{earlier:?}"), format!("{error:?}")))
        })
        .collect()
}

/// The message of the error of a publication under a policy into a site root
/// whose control file carries no policy record.
const NO_POLICY: &str = "no static storage policy is installed in the site root of the publication";

/// The kind and the text of the `io::Error` of `error`, which matching its
/// variants gives.
fn io_error_of(error: &StaticPolicyError) -> Option<(io::ErrorKind, String)> {
    match error {
        StaticPolicyError::Storage(StaticStorageError::Io(error)) => {
            Some((error.kind(), error.to_string()))
        }
        _ => None,
    }
}

/// Why the request of a static render was not entered.
#[derive(Clone, Copy)]
enum NotEntered {
    /// The owner of the render gave this error.
    Scope(RequestAccessError),
    /// The route of the page is not a target of a request.
    Target,
}

/// The error of a static render whose request was not entered as
/// `refusal` says.
fn not_entered(refusal: NotEntered) -> StaticPolicyError {
    match refusal {
        NotEntered::Scope(error) => crate::entry::NotEntered::Scope(error).into(),
        NotEntered::Target => crate::entry::NotEntered::Target.into(),
    }
}

lets_expect! {
    expect(not_entered(refusal)) as the_error_of_a_render_whose_request_was_not_entered {
        when the_owner_has_no_scope {
            let refusal = NotEntered::Scope(RequestAccessError::MissingScope);
            to is_the_error_of_the_scope {
                match_pattern!(StaticPolicyError::Request(RequestAccessError::MissingScope))
            }
        }
        when the_owner_is_on_another_thread {
            let refusal = NotEntered::Scope(RequestAccessError::WrongThread);
            to is_the_error_of_the_scope {
                match_pattern!(StaticPolicyError::Request(RequestAccessError::WrongThread))
            }
        }
        when the_owner_is_closed {
            let refusal = NotEntered::Scope(RequestAccessError::Closed);
            to is_the_error_of_the_scope {
                match_pattern!(StaticPolicyError::Request(RequestAccessError::Closed))
            }
        }
        when the_route_is_not_the_target_of_a_request {
            let refusal = NotEntered::Target;
            to is_an_invalid_path { match_pattern!(StaticPolicyError::InvalidPath) }
        }
    }

    expect(repeating(errors)) as the_chain_of_a_static_error {
        let errors = policy_errors();

        to repeats_no_text { equal(Vec::<String>::new()) }

        when it_is_an_error_of_the_storage {
            let errors = storage_errors();
            to repeats_no_text { equal(Vec::<String>::new()) }
        }
    }

    // For the handler of a static route, which answers 503 to it and 500
    // otherwise: whether an error of static work is the refusal of a
    // configured limit, which clears on its own.
    expect(clearing_on_their_own(errors)) as the_static_errors_that_clear_on_their_own {
        let errors = policy_errors();

        to are_the_refusals_of_a_limit_of_the_policy {
            equal(vec![
                "Storage(LimitExceeded { resource: \"bytes\", limit: 8, required: 9 })".to_owned(),
                "WorkCapacity { resource: \"renders\", limit: 1 }".to_owned(),
            ])
        }
    }

    expect(unequal_to_themselves(errors)) as the_equality_of_the_errors_of_the_storage {
        let errors = storage_errors();

        to holds_between_each_error_and_itself { equal(Vec::<String>::new()) }
    }

    expect(sharing_a_text(errors)) as the_messages_of_the_errors_of_the_storage {
        let errors = storage_errors();

        to differ_between_the_variants { equal(Vec::<(String, String)>::new()) }
    }

    expect(StaticStorageError::PolicyNotInstalled.to_string()) as the_message_of_a_publication_into_a_root_without_a_policy {
        to says_that_no_policy_is_installed { equal(NO_POLICY.to_owned()) }
    }

    expect(chain(&error)) as the_chain_of_an_io_error_of_the_storage {
        let error = StaticPolicyError::Storage(StaticStorageError::from(io::Error::other(Layered)));

        to is_the_text_of_the_wrapped_error_then_its_cause {
            equal(vec!["the layer failed".to_owned(), "the cause of the layer".to_owned()])
        }
    }

    expect(io_error_of(&error)) as the_io_error_of_the_storage {
        let error = StaticPolicyError::Storage(StaticStorageError::from(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "controlled storage denial",
        )));

        to keeps_its_kind_and_its_text {
            equal(Some((io::ErrorKind::PermissionDenied, "controlled storage denial".to_owned())))
        }
    }
}

/// The bounds that a [`StaticWorkLimits`] gives back, one per resource.
#[derive(Debug, PartialEq)]
struct WorkBounds {
    /// What `renders` gives.
    renders: Option<u64>,
    /// What `subscriptions` gives.
    subscriptions: Option<u64>,
    /// What `waiters` gives.
    waiters: Option<u64>,
}

fn bounds(limits: StaticWorkLimits) -> WorkBounds {
    WorkBounds {
        renders: limits.renders(),
        subscriptions: limits.subscriptions(),
        waiters: limits.waiters(),
    }
}

// Reading back the limits of a StaticWorkLimits, for the application author
// who builds them: gives, for each resource, the bound set for it, none when
// none was set.
lets_expect! {
    expect(bounds(limits)) as static_work_limits {
        let limits = StaticWorkLimits::new().with_renders(2).with_subscriptions(3).with_waiters(5);

        to gives_each_bound_under_its_own_name { equal(WorkBounds { renders: Some(2), subscriptions: Some(3), waiters: Some(5) }) }
        when no_bound_is_set {
            let limits = StaticWorkLimits::new();
            to gives_no_bound { equal(WorkBounds { renders: None, subscriptions: None, waiters: None }) }
        }
        when they_are_the_default_limits {
            let limits = StaticWorkLimits::default();
            to gives_no_bound { equal(WorkBounds { renders: None, subscriptions: None, waiters: None }) }
        }
        when only_the_renders_are_bounded {
            let limits = StaticWorkLimits::new().with_renders(2);
            to gives_only_the_render_bound { equal(WorkBounds { renders: Some(2), subscriptions: None, waiters: None }) }
        }
        when only_the_subscriptions_are_bounded {
            let limits = StaticWorkLimits::new().with_subscriptions(3);
            to gives_only_the_subscription_bound { equal(WorkBounds { renders: None, subscriptions: Some(3), waiters: None }) }
        }
        when only_the_waiters_are_bounded {
            let limits = StaticWorkLimits::new().with_waiters(5);
            to gives_only_the_waiter_bound { equal(WorkBounds { renders: None, subscriptions: None, waiters: Some(5) }) }
        }
        when the_bounds_are_zero {
            let limits = StaticWorkLimits::new().with_renders(0).with_subscriptions(0).with_waiters(0);
            to gives_zero_as_a_bound { equal(WorkBounds { renders: Some(0), subscriptions: Some(0), waiters: Some(0) }) }
        }
        when the_bounds_are_maximal {
            let limits = StaticWorkLimits::new()
                .with_renders(u64::MAX)
                .with_subscriptions(u64::MAX)
                .with_waiters(u64::MAX);
            to gives_the_integer_boundary { equal(WorkBounds { renders: Some(u64::MAX), subscriptions: Some(u64::MAX), waiters: Some(u64::MAX) }) }
        }
        when the_renders_are_set_again {
            let limits = StaticWorkLimits::new()
                .with_renders(7)
                .with_subscriptions(3)
                .with_waiters(5)
                .with_renders(2);
            to gives_the_bound_set_last_and_keeps_the_others { equal(WorkBounds { renders: Some(2), subscriptions: Some(3), waiters: Some(5) }) }
        }
        when the_subscriptions_are_set_again {
            let limits = StaticWorkLimits::new()
                .with_renders(2)
                .with_subscriptions(7)
                .with_waiters(5)
                .with_subscriptions(3);
            to gives_the_bound_set_last_and_keeps_the_others { equal(WorkBounds { renders: Some(2), subscriptions: Some(3), waiters: Some(5) }) }
        }
        when the_waiters_are_set_again {
            let limits = StaticWorkLimits::new()
                .with_renders(2)
                .with_subscriptions(3)
                .with_waiters(7)
                .with_waiters(5);
            to gives_the_bound_set_last_and_keeps_the_others { equal(WorkBounds { renders: Some(2), subscriptions: Some(3), waiters: Some(5) }) }
        }
    }
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(opening(awaited, installation)) as static_policy_opening {
        let installation = Installation::Opens;
        when awaited_inside_an_ntex_system {
            let awaited = Awaited::InsideAnNtexSystem;
            to opens_the_policy_off_the_polling_thread {
                equal((Opening::Opened, Ran::OnAnotherThread))
            }
            when the_root_has_a_policy_with_other_limits {
                let installation = Installation::FindsAnotherPolicy;
                to returns_the_error_of_the_storage {
                    equal((Opening::Refused(PolicyErrorValue::Storage(StaticStorageError::PolicyMismatch)), Ran::OnAnotherThread))
                }
            }
            when the_installation_panics {
                let installation = Installation::Panics;
                to returns_an_error_that_names_the_installation {
                    equal((Opening::Incomplete("static policy installation", PANICKED.to_string()), Ran::OnAnotherThread))
                }
            }
        }
        when awaited_where_no_ntex_system_runs {
            let awaited = Awaited::WhereNoNtexSystemRuns;
            to opens_the_policy_on_the_polling_thread {
                equal((Opening::Opened, Ran::OnThePollingThread))
            }
            when the_root_has_a_policy_with_other_limits {
                let installation = Installation::FindsAnotherPolicy;
                to returns_the_error_of_the_storage {
                    equal((Opening::Refused(PolicyErrorValue::Storage(StaticStorageError::PolicyMismatch)), Ran::OnThePollingThread))
                }
            }
            when the_installation_panics {
                let installation = Installation::Panics;
                to returns_an_error_that_names_the_installation {
                    equal((Opening::Incomplete("static policy installation", PANICKED.to_string()), Ran::OnThePollingThread))
                }
            }
        }
    }
}

/// What becomes of the held unit of a pool of one unit between two refusals.
#[derive(Clone, Copy, Debug)]
enum Episode {
    /// The held unit returns, and is taken again, before the second refusal.
    Returned,
    /// The held unit stays held.
    Held,
    /// A ticket queued while the unit was held, a caller that does not wait
    /// was refused, and the returned unit is handed to the ticket.
    HandedToATicket,
}

/// Whether two refusals of a pool open an episode.
#[derive(Debug, PartialEq)]
struct Refusals {
    /// The resource of the pool.
    resource: &'static str,
    /// Whether the first refusal opens an episode.
    first_opens_an_episode: bool,
    /// Whether the second refusal opens an episode.
    second_opens_an_episode: bool,
}

/// For each pool that a policy bounds to one unit, while the unit is held:
/// whether a first and a second refusal open an episode, as `between` says
/// what happens between them.
fn episodes(between: Episode) -> Vec<Refusals> {
    let pools = [
        PermitPool::new("renders", Some(1)),
        PermitPool::new("subscriptions", Some(1)),
        PermitPool::new("waiters", Some(1)),
    ];
    pools
        .iter()
        .map(|pool| {
            let mut held = pool.acquire(1).unwrap();
            let wake = Arc::new(AtomicWaker::new());
            let first = match between {
                Episode::HandedToATicket => match pool.take_or_queue(&wake) {
                    Taken::Queued { mut ticket } => {
                        // The queue refused nobody: the caller that does not
                        // wait meanwhile is the first refused.
                        let refusal = ticket
                            .redeem_or_refuse()
                            .expect_err("the held unit is not handed to the ticket yet");
                        drop(held);
                        held = ticket
                            .redeem()
                            .expect("the returned unit goes to the ticket");
                        refusal
                    }
                    other => panic!("a pool whose unit is held queues: {other:?}"),
                },
                Episode::Returned | Episode::Held => pool.acquire(1).unwrap_err(),
            };
            if let Episode::Returned = between {
                drop(held);
                held = pool.acquire(1).unwrap();
            }
            let second = pool.acquire(1).unwrap_err();
            drop(held);
            Refusals {
                resource: pool.resource,
                first_opens_an_episode: first.opens_episode,
                second_opens_an_episode: second.opens_episode,
            }
        })
        .collect()
}

/// Where a ticket of a pool of one render slot stands when it is redeemed
/// or refused.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// The held slot has not returned.
    Waiting,
    /// The held slot returned and the queue handed it to the ticket.
    Handed,
}

/// A ticket of a pool of one render slot, at `place`, is redeemed or
/// refused, and then a caller that does not wait asks for the slot. What the
/// ticket received, its slot or whether its refusal opened an episode, and
/// whether the refusal of the later caller opened one.
fn a_ticket_redeemed_or_refused(place: Place) -> (Result<(), bool>, bool) {
    let pool = PermitPool::new("renders", Some(1));
    let held = pool.acquire(1).unwrap();
    let wake = Arc::new(AtomicWaker::new());
    let Taken::Queued { mut ticket } = pool.take_or_queue(&wake) else {
        panic!("a pool whose slot is held queues");
    };
    let _held = match place {
        Place::Waiting => Some(held),
        Place::Handed => {
            drop(held);
            None
        }
    };
    let answer = ticket.redeem_or_refuse();
    let later = pool.acquire(1).unwrap_err();
    (
        answer.map(drop).map_err(|refusal| refusal.opens_episode),
        later.opens_episode,
    )
}

/// What [`refusals_of_more_units_than_are_free`] gave.
#[derive(Debug, PartialEq)]
struct RefusalsOfMoreUnits {
    /// Whether the first refusal opens an episode.
    first_opens_an_episode: bool,
    /// Whether the stream that needs one took the free unit.
    unit_taken_in_between: bool,
    /// Whether the second refusal opens an episode.
    second_opens_an_episode: bool,
    /// Whether the third refusal opens an episode.
    third_opens_an_episode: bool,
}

/// A pool of two stream units, one of which is held, refuses a stream that
/// needs two while the other unit is free; a stream that needs one then takes
/// that unit, a stream that needs two is refused again, the unit taken in
/// between returns, and a stream that needs two is refused once more. Whether
/// each of the three refusals opens an episode, and whether the unit was
/// taken in between.
fn refusals_of_more_units_than_are_free() -> RefusalsOfMoreUnits {
    let pool = PermitPool::new("subscriptions", Some(2));
    let _held = pool.acquire(1).unwrap();
    let first = pool.acquire(2).unwrap_err();
    let between = pool.acquire(1);
    let second = pool.acquire(2).unwrap_err();
    let taken = between.is_ok();
    drop(between);
    let third = pool.acquire(2).unwrap_err();
    RefusalsOfMoreUnits {
        first_opens_an_episode: first.opens_episode,
        unit_taken_in_between: taken,
        second_opens_an_episode: second.opens_episode,
        third_opens_an_episode: third.opens_episode,
    }
}

lets_expect! {
    expect(refusals_of_more_units_than_are_free()) as refusals_of_more_stream_units_than_are_free {
        to open_an_episode_while_a_unit_is_free_and_again_only_after_a_unit_returns {
            equal(RefusalsOfMoreUnits { first_opens_an_episode: true, unit_taken_in_between: true, second_opens_an_episode: false, third_opens_an_episode: true })
        }
    }

    expect(a_ticket_redeemed_or_refused(place)) as a_ticket_redeemed_or_refused {
        when the_queue_has_not_handed_it_the_slot {
            let place = Place::Waiting;
            to is_refused_and_opens_an_episode { equal((Err(true), false)) }
        }
        when the_queue_has_handed_it_the_slot {
            let place = Place::Handed;
            to yields_the_slot_and_opens_no_episode { equal((Ok(()), true)) }
        }
    }

    expect(episodes(between)) as refusals_of_a_pool_whose_unit_is_held {
        let between = Episode::Held;
        to open_one_episode {
            equal(vec![
                Refusals { resource: "renders", first_opens_an_episode: true, second_opens_an_episode: false },
                Refusals { resource: "subscriptions", first_opens_an_episode: true, second_opens_an_episode: false },
                Refusals { resource: "waiters", first_opens_an_episode: true, second_opens_an_episode: false },
            ])
        }
        when the_unit_returns_between_them {
            let between = Episode::Returned;
            to open_an_episode_each {
                equal(vec![
                    Refusals { resource: "renders", first_opens_an_episode: true, second_opens_an_episode: true },
                    Refusals { resource: "subscriptions", first_opens_an_episode: true, second_opens_an_episode: true },
                    Refusals { resource: "waiters", first_opens_an_episode: true, second_opens_an_episode: true },
                ])
            }
        }
        when the_returned_unit_goes_to_a_waiting_ticket {
            let between = Episode::HandedToATicket;
            to open_one_episode {
                equal(vec![
                    Refusals { resource: "renders", first_opens_an_episode: true, second_opens_an_episode: false },
                    Refusals { resource: "subscriptions", first_opens_an_episode: true, second_opens_an_episode: false },
                    Refusals { resource: "waiters", first_opens_an_episode: true, second_opens_an_episode: false },
                ])
            }
        }
    }
}

/// The site roots of the specifications of a generation and of the policy
/// opened for its root.
#[cfg(all(test, unix))]
mod site_root {
    use std::path::PathBuf;
    use std::sync::Arc;

    /// The `site_root` of the generation.
    #[derive(Clone, Copy, Debug)]
    pub(super) enum Root {
        /// A directory.
        Present,
        /// A path whose last two directories do not exist.
        Missing,
        /// The directory at which the policy is opened, spelled through a
        /// directory in it that does not exist and `..`.
        ThroughMissingDirectory,
        /// A symlink to the directory at which the policy is opened.
        Alias,
        /// A symlink to a directory, which a live
        /// [`SiteRoot`](crate::fs_boundary::SiteRoot) of the path holds, and
        /// which is re-pointed to another directory before the start.
        Repointed,
        /// A path below a regular file.
        BelowAFile,
        /// A path below a directory that its owner cannot search.
        BelowAnUnsearchableDirectory,
    }

    /// Gives the search permission back to a directory before the
    /// temporary directory of the fixture is removed.
    struct Searchable(PathBuf);
    impl Drop for Searchable {
        fn drop(&mut self) {
            let _ = crate::tests::support::mode::set(&self.0, 0o700);
        }
    }

    /// The paths of a [`Root`] in a temporary directory.
    pub(super) struct Layout {
        /// The `site_root` of the generation.
        pub(super) configured: PathBuf,
        /// The path at which the policy is opened.
        pub(super) policy_root: PathBuf,
        /// For [`Root::Repointed`], the directory that the held root keeps.
        pub(super) kept: Option<PathBuf>,
        /// For [`Root::Repointed`], the directory that [`Layout::repoint`]
        /// points the symlink to.
        repointed_to: Option<PathBuf>,
        _held: Option<Arc<crate::fs_boundary::SiteRoot>>,
        _searchable: Option<Searchable>,
        _parent: crate::tests::support::root::TempRoot,
    }

    impl Layout {
        pub(super) fn new(root: Root, name: &str) -> Self {
            let parent = crate::tests::support::root::TempRoot::new(name);
            let (mut kept, mut repointed_to, mut held, mut searchable) = (None, None, None, None);
            let (configured, policy_root) = match root {
                Root::Present => {
                    let site = parent.join("site");
                    std::fs::create_dir(&site).unwrap();
                    (site.clone(), site)
                }
                Root::Missing => {
                    let site = parent.join("new/site");
                    (site.clone(), site)
                }
                Root::ThroughMissingDirectory => {
                    let site = parent.join("site");
                    std::fs::create_dir(&site).unwrap();
                    (site.join("missing").join(".."), site)
                }
                Root::Alias => {
                    let site = parent.join("site");
                    std::fs::create_dir(&site).unwrap();
                    std::os::unix::fs::symlink(&site, parent.join("alias")).unwrap();
                    (parent.join("alias"), site)
                }
                Root::Repointed => {
                    let site = parent.join("site");
                    std::fs::create_dir(parent.join("first")).unwrap();
                    std::fs::create_dir(parent.join("second")).unwrap();
                    std::os::unix::fs::symlink(parent.join("first"), &site).unwrap();
                    held = Some(crate::fs_boundary::SiteRoot::existing(&site).unwrap());
                    kept = Some(parent.join("first"));
                    repointed_to = Some(parent.join("second"));
                    (site.clone(), site)
                }
                Root::BelowAFile => {
                    std::fs::write(parent.join("file"), "").unwrap();
                    let site = parent.join("file/site");
                    (site.clone(), site)
                }
                Root::BelowAnUnsearchableDirectory => {
                    let locked = parent.join("locked");
                    std::fs::create_dir_all(locked.join("site")).unwrap();
                    crate::tests::support::mode::set(&locked, 0o0).unwrap();
                    searchable = Some(Searchable(locked.clone()));
                    let site = locked.join("site");
                    (site.clone(), site)
                }
            };
            Self {
                configured,
                policy_root,
                kept,
                repointed_to,
                _held: held,
                _searchable: searchable,
                _parent: parent,
            }
        }

        /// For [`Root::Repointed`], points the symlink of the site root to
        /// another directory.
        pub(super) fn repoint(&self) {
            if let Some(target) = &self.repointed_to {
                std::fs::remove_file(&self.configured).unwrap();
                std::os::unix::fs::symlink(target, &self.configured).unwrap();
            }
        }
    }
}

/// What a cache miss of `page` gave, as [`Generated`] holds what
/// `try_generate` returns for that one page.
#[cfg(all(test, unix))]
fn missed<T>(page: &str, result: Result<T, crate::static_routes::Failure>) -> Generated {
    match result {
        Ok(_) => Generated::reported(1),
        Err(failure) => Generated::failed(
            0,
            vec![(page.to_owned(), PolicyErrorValue::of(&failure.error))],
        ),
    }
}

/// What `try_generate` of the one page `/page`, or a cache miss of it,
/// gives when `error` refuses the page.
#[cfg(all(test, unix))]
fn page_refused(error: PolicyErrorValue) -> Generated {
    Generated::failed(0, vec![("/page".to_owned(), error)])
}

#[cfg(all(test, unix))]
mod start {
    use super::site_root::{Layout, Root};
    use super::*;
    use crate::static_routes::render_fixture::render_case;
    use leptos::prelude::*;
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };

    /// What starts the generation.
    #[derive(Clone, Copy, Debug)]
    enum Starter {
        /// `try_generate` of a generator of the static route `/page`.
        TryGenerate,
        /// A cache miss of the page `/page`.
        CacheMiss,
    }

    /// When the policy, which allows no render, is bound for the root.
    #[derive(Clone, Copy, Debug)]
    enum Binding {
        BeforeTheStart,
        AfterTheStart,
    }

    /// What the start of the generation and the binding gave.
    #[derive(Debug, PartialEq)]
    struct Start {
        /// What the generation gave.
        generated: Generated,
        /// The outcome of the binding.
        bound: Option<Result<(), PolicyErrorValue>>,
        /// The renders of the page.
        renders: usize,
    }

    fn options(root: &Path) -> leptos::config::LeptosOptions {
        leptos::config::LeptosOptions::builder()
            .output_name("static_generation_start")
            .site_root(root.to_string_lossy().into_owned())
            .build()
    }

    /// Opens the policy of `root`, which allows no render, and binds it for
    /// the runtime of `routes`; the error of the open or of the binding.
    async fn bind(
        root: &Path,
        routes: &[crate::routes::NtexRouteListing],
    ) -> Result<(), PolicyErrorValue> {
        StaticRoutePolicy::open(
            root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new().with_renders(0),
        )
        .await
        .and_then(|policy| policy.configure_routes(routes))
        .map_err(|error| PolicyErrorValue::of(&error))
    }

    /// The app of the static route `/page`, whose renders count in `renders`.
    fn app(renders: Arc<AtomicUsize>) -> impl Fn() -> AnyView + Clone + Send + 'static {
        move || {
            let renders = renders.clone();
            view! {
                <Router>
                    <Routes fallback=|| ()>
                        <Route
                            path=path!("/page")
                            ssr=SsrMode::Static(StaticRoute::new())
                            view=move || {
                                renders.fetch_add(1, Ordering::SeqCst);
                                "page"
                            }
                        />
                    </Routes>
                </Router>
            }
            .into_any()
        }
    }

    async fn start(root: Root, starter: Starter, binding: Binding) -> Start {
        let layout = Layout::new(root, "static_generation_start");
        let (configured, policy_root) = (&layout.configured, &layout.policy_root);
        let renders = Arc::new(AtomicUsize::new(0));
        let app_fn = app(renders.clone());
        let (routes, generator) = match starter {
            Starter::TryGenerate => {
                let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
                (routes, Some(generator))
            }
            Starter::CacheMiss => (
                vec![crate::routes::NtexRouteListing {
                    runtime: Arc::new(StaticRuntime::default()),
                    ..Default::default()
                }],
                None,
            ),
        };
        let runtime = routes[0].runtime.clone();
        let mut bound = None;
        if let Binding::BeforeTheStart = binding {
            bound = Some(bind(policy_root, &routes).await);
        }
        layout.repoint();
        renders.store(0, Ordering::SeqCst);
        let generated = match generator {
            Some(generator) => Generated::of(&generator.try_generate(&options(configured)).await),
            None => missed(
                "/page",
                render_case(configured, "/page", app_fn).on(&runtime).await,
            ),
        };
        let renders = renders.load(Ordering::SeqCst);
        if let Binding::AfterTheStart = binding {
            bound = Some(bind(policy_root, &routes).await);
        }
        Start {
            generated,
            bound,
            renders,
        }
    }

    /// Binds a handle that allows no render through the listings of a
    /// route list call, then refuses another handle, which allows renders,
    /// through `through`, and generates with the generator of the call.
    async fn after_a_refusal(through: Through) -> Start {
        let root = crate::tests::support::root::TempRoot::new("static_generation_after_a_refusal");
        let first = StaticRoutePolicy::open(
            &*root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new().with_renders(0),
        )
        .await
        .unwrap();
        let other =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        let renders = Arc::new(AtomicUsize::new(0));
        let (routes, generator) = crate::generate_route_list_with_ssg(app(renders.clone()));
        first.configure_routes(&routes).unwrap();
        let refused = match through {
            Through::Generator => other.configure_generator(&generator),
            Through::Listing => other.configure_routes(&routes),
        };
        renders.store(0, Ordering::SeqCst);
        let generated = Generated::of(&generator.try_generate(&options(&root)).await);
        Start {
            generated,
            bound: Some(refused.map_err(|error| PolicyErrorValue::of(&error))),
            renders: renders.load(Ordering::SeqCst),
        }
    }

    /// The handle that is bound again after the generation.
    #[derive(Clone, Copy, Debug)]
    enum Rebound {
        /// The handle bound before the generation.
        TheSameHandle,
        /// Another handle of the same site root.
        AnotherHandle,
    }

    /// Binds a handle with the default limits through the listings of a
    /// route list call, generates with the generator of the call, then binds
    /// the handle that `handle` names through `through`.
    async fn rebinding_after_the_generation(handle: Rebound, through: Through) -> Start {
        let root = crate::tests::support::root::TempRoot::new("static_generation_rebinding");
        let first =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        let other =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        let renders = Arc::new(AtomicUsize::new(0));
        let (routes, generator) = crate::generate_route_list_with_ssg(app(renders.clone()));
        first.configure_routes(&routes).unwrap();
        // The generator is consumed by the generation; a generator of the
        // same runtime stands for it in the later binding.
        let later = crate::StaticRouteGenerator::with_runtime(
            &leptos_router::RouteList::default(),
            || (),
            crate::environment::AppContext::new(|| {}),
            routes[0].runtime.clone(),
        );
        renders.store(0, Ordering::SeqCst);
        let generated = Generated::of(&generator.try_generate(&options(&root)).await);
        let supplied = match handle {
            Rebound::TheSameHandle => &first,
            Rebound::AnotherHandle => &other,
        };
        let bound = match through {
            Through::Generator => supplied.configure_generator(&later),
            Through::Listing => supplied.configure_routes(&routes),
        };
        Start {
            generated,
            bound: Some(bound.map_err(|error| PolicyErrorValue::of(&error))),
            renders: renders.load(Ordering::SeqCst),
        }
    }

    /// The refusal of a render by a policy that allows none.
    const NO_RENDER: PolicyErrorValue = PolicyErrorValue::WorkCapacity {
        resource: "renders",
        limit: 0,
    };

    fn governed() -> Start {
        Start {
            generated: page_refused(NO_RENDER),
            bound: Some(Ok(())),
            renders: 0,
        }
    }

    /// The generation under the handle bound first, after the refusal of
    /// another handle.
    fn governed_after_the_refusal() -> Start {
        Start {
            generated: page_refused(NO_RENDER),
            bound: Some(Err(PolicyErrorValue::ConflictingPolicy)),
            renders: 0,
        }
    }

    /// The generation under the handle bound first, and the outcome of the
    /// binding after it.
    fn generated_then_bound(bound: Result<(), PolicyErrorValue>) -> Start {
        Start {
            generated: Generated::reported(1),
            bound: Some(bound),
            renders: 1,
        }
    }

    fn refused_late() -> Start {
        Start {
            generated: Generated::reported(1),
            bound: Some(Err(PolicyErrorValue::AlreadyStarted)),
            renders: 1,
        }
    }

    /// The generation and the open of the policy after it fail with the
    /// `io::Error` of the OS of `errno`.
    fn unresolved(errno: rustix::io::Errno) -> Start {
        Start {
            generated: page_refused(PolicyErrorValue::Io(IoValue::os(errno))),
            bound: Some(Err(PolicyErrorValue::Io(IoValue::os(errno)))),
            renders: 0,
        }
    }

    // The open of the policy fails at the root of the rows `BelowAFile` and
    // `BelowAnUnsearchableDirectory` before the start as after it, and for
    // the row `Missing` it makes the directory before the start, which is
    // the row `Present`; these rows bind after the start only.
    lets_expect! {
        expect(crate::tests::support::runtime::run(move || start(root, starter, binding))) as the_generation_start {
            let binding = Binding::AfterTheStart;
            when try_generate_starts_it {
                let starter = Starter::TryGenerate;
                when the_site_root_is_a_directory {
                    let root = Root::Present;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_does_not_exist {
                    let root = Root::Missing;
                    to refuses_a_later_binding { equal(refused_late()) }
                }
                when the_site_root_is_spelled_through_a_missing_directory_and_its_parent {
                    let root = Root::ThroughMissingDirectory;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_is_an_alias_of_the_policy_root {
                    let root = Root::Alias;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_symlink_is_repointed_while_its_root_is_held {
                    let root = Root::Repointed;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_is_below_a_file {
                    let root = Root::BelowAFile;
                    to fails_before_rendering { equal(unresolved(rustix::io::Errno::NOTDIR)) }
                }
                when the_site_root_is_below_an_unsearchable_directory {
                    let root = Root::BelowAnUnsearchableDirectory;
                    to fails_before_rendering { equal(unresolved(rustix::io::Errno::ACCESS)) }
                }
            }
            when a_cache_miss_starts_it {
                let starter = Starter::CacheMiss;
                when the_site_root_is_a_directory {
                    let root = Root::Present;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_does_not_exist {
                    let root = Root::Missing;
                    to refuses_a_later_binding { equal(refused_late()) }
                }
                when the_site_root_is_spelled_through_a_missing_directory_and_its_parent {
                    let root = Root::ThroughMissingDirectory;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_is_an_alias_of_the_policy_root {
                    let root = Root::Alias;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_symlink_is_repointed_while_its_root_is_held {
                    let root = Root::Repointed;
                    to refuses_a_later_binding { equal(refused_late()) }
                    when the_policy_is_bound_before { let binding = Binding::BeforeTheStart; to is_governed_by_it { equal(governed()) } }
                }
                when the_site_root_is_below_a_file {
                    let root = Root::BelowAFile;
                    to fails_before_rendering { equal(unresolved(rustix::io::Errno::NOTDIR)) }
                }
                when the_site_root_is_below_an_unsearchable_directory {
                    let root = Root::BelowAnUnsearchableDirectory;
                    to fails_before_rendering { equal(unresolved(rustix::io::Errno::ACCESS)) }
                }
            }
        }
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || after_a_refusal(through))) as the_generation_after_another_handle_is_refused {
            let through = Through::Generator;
            to is_governed_by_the_handle_bound_before { equal(governed_after_the_refusal()) }
            when it_is_refused_through_the_listings {
                let through = Through::Listing;
                to is_governed_by_the_handle_bound_before { equal(governed_after_the_refusal()) }
            }
        }
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || rebinding_after_the_generation(handle, through))) as a_binding_after_the_generation {
            let through = Through::Listing;
            when the_handle_that_governs_the_root_is_bound_again {
                let handle = Rebound::TheSameHandle;
                to succeeds { equal(generated_then_bound(Ok(()))) }
                when it_goes_through_the_generator {
                    let through = Through::Generator;
                    to succeeds { equal(generated_then_bound(Ok(()))) }
                }
            }
            when another_handle_is_bound {
                let handle = Rebound::AnotherHandle;
                to is_refused_as_conflicting { equal(generated_then_bound(Err(PolicyErrorValue::ConflictingPolicy))) }
                when it_goes_through_the_generator {
                    let through = Through::Generator;
                    to is_refused_as_conflicting { equal(generated_then_bound(Err(PolicyErrorValue::ConflictingPolicy))) }
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod installation {
    use super::site_root::{Layout, Root};
    use super::*;
    use crate::checkpoint::{
        AsyncAction, AsyncStep, BlockingAction, BlockingStep, Key, arm_async, arm_blocking,
    };
    use crate::static_routes::render_fixture::render_case;
    use crate::tests::support::gate::gate;
    use futures::future::BoxFuture;
    use leptos::prelude::*;
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };

    /// What starts a generation into the site root without a policy.
    #[derive(Clone, Copy, Debug)]
    enum Starter {
        /// `try_generate` of a generator of the static route `/page`.
        TryGenerate,
        /// A cache miss of the page `/page`.
        CacheMiss,
        /// A cache miss of the page `/page` on the runtime that listings
        /// composed by hand share, which lives as long as the process.
        SharedCacheMiss,
    }

    /// When the generation without a policy starts, as seen from
    /// `StaticRoutePolicy::open` of its site root, and what is left of it
    /// when the open runs.
    #[derive(Clone, Copy, Debug)]
    enum Moment {
        /// Before the open, which runs while the render of the generation
        /// has returned and its page is not published.
        BeforeWhileItRuns,
        /// Before the open, which runs after the generation ended, while
        /// the routes of its runtime live.
        BeforeAfterItEnded,
        /// Before the open, which runs after the generation ended and the
        /// routes of its runtime were dropped.
        BeforeItsRuntimeWasDropped,
        /// While the open has taken its site root and has not written the
        /// policy.
        DuringTheOpen,
        /// While the open has taken its site root and has not written the
        /// policy, with the page of the generation starting after the open
        /// returned.
        DuringTheOpenWithItsPageAfter,
        /// After the open returned.
        AfterTheOpen,
    }

    /// What the open, the generation and what follows them gave.
    #[derive(Debug, PartialEq)]
    struct Outcome {
        /// The outcome of the open.
        opened: Result<(), PolicyErrorValue>,
        /// Whether the control file of the directory into which the open
        /// installs the policy holds a policy record after the open and the
        /// generation.
        installed: bool,
        /// What the generation gave.
        generated: Generated,
        /// The renders of the page in the generation.
        renders: usize,
        /// The binding of the opened policy, which allows no render, for the
        /// runtime of the generation; `None` when the open failed or the
        /// routes of the runtime were dropped.
        bound: Option<Result<(), PolicyErrorValue>>,
        /// A cache miss of the page on the runtime of the generation after
        /// the binding, as [`missed`] gives it; `None` when its routes were
        /// dropped.
        again: Option<Generated>,
    }

    fn options(root: &Path) -> leptos::config::LeptosOptions {
        leptos::config::LeptosOptions::builder()
            .output_name("static_policy_installation")
            .site_root(root.to_string_lossy().into_owned())
            .build()
    }

    /// What the static parameters of `/page` await once, before they
    /// resolve to none.
    type Params = Arc<std::sync::Mutex<Option<BoxFuture<'static, ()>>>>;

    /// The text of the render of `/page` by [`app`].
    const PAGE_TEXT: &str = "Rendered for [/page]";

    fn app(
        renders: Arc<AtomicUsize>,
        params: Params,
    ) -> impl Fn() -> AnyView + Clone + Send + 'static {
        move || {
            let renders = renders.clone();
            let params = params.clone();
            let route = StaticRoute::new().prerender_params(move || {
                let first = params.lock().unwrap().take();
                async move {
                    if let Some(first) = first {
                        first.await;
                    }
                    leptos_router::static_routes::StaticParamsMap::new()
                }
            });
            view! {
                <Router>
                    <Routes fallback=|| ()>
                        <Route
                            path=path!("/page")
                            ssr=SsrMode::Static(route)
                            view=move || {
                                renders.fetch_add(1, Ordering::SeqCst);
                                PAGE_TEXT
                            }
                        />
                    </Routes>
                </Router>
            }
            .into_any()
        }
    }

    /// The routes of a runtime that no policy is bound for, and the
    /// generator of `try_generate` until its call.
    struct Unbound {
        routes: Vec<crate::routes::NtexRouteListing>,
        generator: Option<crate::StaticRouteGenerator>,
        renders: Arc<AtomicUsize>,
        params: Params,
    }

    impl Unbound {
        fn new(starter: Starter, renders: Arc<AtomicUsize>) -> Self {
            // A route of the adapter runs `process` when it is registered,
            // before a cache miss reaches its runtime.
            crate::entry::process();
            let params = Params::default();
            match starter {
                Starter::TryGenerate => {
                    let (routes, generator) =
                        crate::generate_route_list_with_ssg(app(renders.clone(), params.clone()));
                    Self {
                        routes,
                        generator: Some(generator),
                        renders,
                        params,
                    }
                }
                Starter::CacheMiss => Self {
                    routes: vec![crate::routes::NtexRouteListing {
                        runtime: Arc::new(StaticRuntime::default()),
                        ..Default::default()
                    }],
                    generator: None,
                    renders,
                    params,
                },
                Starter::SharedCacheMiss => Self {
                    routes: vec![crate::routes::NtexRouteListing {
                        runtime: StaticRuntime::shared(),
                        ..Default::default()
                    }],
                    generator: None,
                    renders,
                    params,
                },
            }
        }

        /// The generation that `Starter` names.
        async fn generate(&mut self, options: &leptos::config::LeptosOptions) -> Generated {
            match self.generator.take() {
                Some(generator) => Generated::of(&generator.try_generate(options).await),
                None => self.miss(options).await,
            }
        }

        /// A cache miss of `/page` on the runtime of the routes.
        async fn miss(&self, options: &leptos::config::LeptosOptions) -> Generated {
            missed(
                "/page",
                render_case(
                    Path::new(&*options.site_root),
                    "/page",
                    app(self.renders.clone(), self.params.clone()),
                )
                .on(&self.routes[0].runtime)
                .await,
            )
        }
    }

    async fn open(root: &Path) -> Result<StaticRoutePolicy, PolicyErrorValue> {
        StaticRoutePolicy::open(
            root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new().with_renders(0),
        )
        .await
        .map_err(|error| PolicyErrorValue::of(&error))
    }

    /// The directory into which the open at the path of the policy of
    /// `layout` installs the policy.
    fn installs_into(root: Root, layout: &Layout) -> &Path {
        match root {
            Root::Present | Root::Missing | Root::ThroughMissingDirectory | Root::Alias => {
                &layout.policy_root
            }
            Root::Repointed => layout.kept.as_deref().unwrap(),
            Root::BelowAFile | Root::BelowAnUnsearchableDirectory => {
                panic!("the table of the installation has no row for {root:?}: no lease is taken")
            }
        }
    }

    async fn installation(starter: Starter, moment: Moment, root: Root) -> Outcome {
        let layout = Layout::new(root, "static_policy_installation");
        let installs_into = installs_into(root, &layout);
        layout.repoint();
        let (configured, named) = (&layout.configured, &layout.policy_root);
        let options = options(configured);
        let renders = Arc::new(AtomicUsize::new(0));
        let mut unbound = Some(Unbound::new(starter, renders.clone()));
        let generation = unbound.as_mut().unwrap();
        let (opened, generated) = match moment {
            Moment::BeforeWhileItRuns => {
                let (mut held, pass) = gate();
                let _armed = arm_async(
                    AsyncStep::RenderReturned,
                    Key::path(configured),
                    AsyncAction::Hold(pass),
                );
                let opening = async {
                    held.reached("the render of the generation returns").await;
                    let opened = open(named).await;
                    held.open();
                    opened
                };
                let (generated, opened) = futures::join!(generation.generate(&options), opening);
                (opened, generated)
            }
            Moment::BeforeAfterItEnded => {
                let generated = generation.generate(&options).await;
                (open(named).await, generated)
            }
            Moment::BeforeItsRuntimeWasDropped => {
                let generated = generation.generate(&options).await;
                unbound = None;
                (open(named).await, generated)
            }
            Moment::DuringTheOpen => {
                let (mut held, pass) = gate();
                let _armed = arm_blocking(
                    BlockingStep::PolicyStorageOpening,
                    Key::path(named),
                    BlockingAction::Hold(pass),
                );
                let generating = async {
                    held.reached("the open of the storage starts").await;
                    let generated = generation.generate(&options).await;
                    held.open();
                    generated
                };
                futures::join!(open(named), generating)
            }
            Moment::DuringTheOpenWithItsPageAfter => {
                match starter {
                    Starter::TryGenerate => {}
                    // A cache miss starts generating in the render of its
                    // page (`StaticRuntime::render`), so its page cannot
                    // start after its start.
                    Starter::CacheMiss | Starter::SharedCacheMiss => {
                        panic!("{starter:?} has no page that starts after its start")
                    }
                }
                let (mut held, pass) = gate();
                let _armed = arm_blocking(
                    BlockingStep::PolicyStorageOpening,
                    Key::path(named),
                    BlockingAction::Hold(pass),
                );
                let (returned, open_returned) = futures::channel::oneshot::channel();
                let opening = async {
                    let opened = open(named).await;
                    let _ = returned.send(());
                    opened
                };
                let generating = async {
                    held.reached("the open of the storage starts").await;
                    // `try_generate` starts generating when it is first
                    // polled, and then resolves the static parameters of
                    // `/page`, which let the open write the policy and await
                    // its return before the page starts.
                    *generation.params.lock().unwrap() = Some(Box::pin(async move {
                        held.open();
                        let _ = open_returned.await;
                    }));
                    generation.generate(&options).await
                };
                futures::join!(opening, generating)
            }
            Moment::AfterTheOpen => {
                let opened = open(named).await;
                (opened, generation.generate(&options).await)
            }
        };
        outcome(
            opened,
            generated,
            &renders,
            installs_into,
            unbound.as_ref(),
            &options,
        )
        .await
    }

    /// The [`Outcome`] of an open and a generation that gave `opened` and
    /// `generated` with `renders` of its page, where the open installs into
    /// `installs_into` and `unbound` holds the routes of the generation.
    async fn outcome(
        opened: Result<StaticRoutePolicy, PolicyErrorValue>,
        generated: Generated,
        renders: &AtomicUsize,
        installs_into: &Path,
        unbound: Option<&Unbound>,
        options: &leptos::config::LeptosOptions,
    ) -> Outcome {
        let renders = renders.swap(0, Ordering::SeqCst);
        let installed = std::fs::read(installs_into.join(".leptos-static-policy.lock"))
            .is_ok_and(|record| !record.is_empty());
        let bound = match (&opened, unbound) {
            (Ok(policy), Some(unbound)) => Some(
                policy
                    .configure_routes(&unbound.routes)
                    .map_err(|error| PolicyErrorValue::of(&error)),
            ),
            _ => None,
        };
        let again = match unbound {
            Some(unbound) => Some(unbound.miss(options).await),
            None => None,
        };
        Outcome {
            opened: opened.map(drop),
            installed,
            generated,
            renders,
            bound,
            again,
        }
    }

    /// What changes the site root at the path of an open after the open
    /// took its installation lease, before the open writes the policy.
    #[derive(Clone, Copy, Debug)]
    enum Substitution {
        /// The symlink of the site root, whose root no live
        /// [`SiteRoot`](crate::fs_boundary::SiteRoot) holds, is re-pointed
        /// to another directory as the open of the storage starts.
        UnheldSymlinkRepointed,
        /// The symlink of the site root was re-pointed to another directory
        /// while a live [`SiteRoot`](crate::fs_boundary::SiteRoot) held the
        /// site root below its first target, and the last `Arc` of that root
        /// is dropped as the open of the storage starts.
        HeldRootReleased,
        /// The symlink of the site root, whose root no live
        /// [`SiteRoot`](crate::fs_boundary::SiteRoot) holds, is re-pointed
        /// to another directory after the open looked up the existing
        /// directories of the path and before it opens the directory.
        UnheldSymlinkRepointedAsTheRootOpens,
    }

    /// Where the symlink that a [`Substitution`] changes is on the path of
    /// the site root.
    #[derive(Clone, Copy, Debug)]
    enum Place {
        /// The symlink is the site root.
        TheSiteRoot,
        /// The symlink is the parent of the site root, and the last name of
        /// the path does not exist below its targets, except below the first
        /// target of [`Substitution::HeldRootReleased`], whose root is held
        /// there.
        AboveTheSiteRoot,
    }

    /// The paths of a [`Substitution`] at a [`Place`] in a temporary
    /// directory, and the change, which [`Swap::substitute`] makes.
    #[derive(Clone)]
    struct Swap {
        substitution: Substitution,
        /// The path of the site root and of the open.
        site: std::path::PathBuf,
        /// The symlink on the path of the site root.
        link: std::path::PathBuf,
        /// The directory that the symlink points to after the change.
        second: std::path::PathBuf,
        /// The directory at `site` after the change.
        target: std::path::PathBuf,
        /// The directory at `site` before the change.
        origin: std::path::PathBuf,
        held: Arc<std::sync::Mutex<Option<Arc<crate::fs_boundary::SiteRoot>>>>,
        _parent: crate::tests::support::root::TempRoot,
    }

    impl Swap {
        fn new(substitution: Substitution, place: Place) -> Self {
            let parent = crate::tests::support::root::TempRoot::new("static_policy_substitution");
            let (first, second) = (parent.join("first"), parent.join("second"));
            std::fs::create_dir(&first).unwrap();
            std::fs::create_dir(&second).unwrap();
            let (link, below) = match place {
                Place::TheSiteRoot => (parent.join("site"), None),
                Place::AboveTheSiteRoot => (parent.join("link"), Some("site")),
            };
            let below = |directory: &Path| match below {
                Some(name) => directory.join(name),
                None => directory.to_path_buf(),
            };
            let site = below(&link);
            let mut held = None;
            std::os::unix::fs::symlink(&first, &link).unwrap();
            if let Substitution::HeldRootReleased = substitution {
                std::fs::create_dir_all(below(&first)).unwrap();
                held = Some(crate::fs_boundary::SiteRoot::existing(&site).unwrap());
                std::fs::remove_file(&link).unwrap();
                std::os::unix::fs::symlink(&second, &link).unwrap();
            }
            Self {
                substitution,
                site,
                link,
                target: below(&second),
                origin: below(&first),
                second,
                held: Arc::new(std::sync::Mutex::new(held)),
                _parent: parent,
            }
        }

        /// The step of the open at which [`Swap::substitute`] runs.
        fn step(&self) -> BlockingStep {
            match self.substitution {
                Substitution::UnheldSymlinkRepointedAsTheRootOpens => BlockingStep::SiteRootOpening,
                Substitution::UnheldSymlinkRepointed | Substitution::HeldRootReleased => {
                    BlockingStep::PolicyStorageOpening
                }
            }
        }

        fn substitute(&self) {
            match self.substitution {
                Substitution::UnheldSymlinkRepointed
                | Substitution::UnheldSymlinkRepointedAsTheRootOpens => {
                    std::fs::remove_file(&self.link).unwrap();
                    std::os::unix::fs::symlink(&self.second, &self.link).unwrap();
                }
                Substitution::HeldRootReleased => drop(self.held.lock().unwrap().take()),
            }
        }

        /// Arms [`Swap::substitute`] at [`Swap::step`] of the open.
        fn armed(&self) -> crate::checkpoint::Armed {
            let swap = self.clone();
            arm_blocking(
                self.step(),
                Key::path(&self.site),
                BlockingAction::Run(Box::new(move || {
                    swap.substitute();
                    Ok(())
                })),
            )
        }
    }

    /// When a generation without a policy starts into the site root at the
    /// path of an open whose site root a [`Substitution`] changes.
    #[derive(Clone, Copy, Debug)]
    enum Conflict {
        /// After the change, at the step of the open where it is made, and
        /// the generation ends before the open goes on.
        BeforeTheOpenGoesOn,
        /// After the change, at the step of the open where it is made, and
        /// the render of the generation returns before the open goes on; its
        /// page is published after the open returned.
        BeforeTheOpenGoesOnWithItsPageAfter,
        /// As the open opens the site root, after it looked up the existing
        /// directories of the path and made the missing ones, and the
        /// generation ends before the open goes on.
        AsTheOpenOpensTheSiteRoot,
    }

    /// An open whose site root a [`Substitution`] at a [`Place`] changes,
    /// and a generation without a policy into the site root at the path of
    /// the open, which starts at a [`Conflict`]: their [`Outcome`], and
    /// whether the directory at the path of the site root exists when the
    /// open returns.
    async fn substituted(
        starter: Starter,
        substitution: Substitution,
        place: Place,
        conflict: Conflict,
    ) -> (Outcome, bool) {
        let swap = Swap::new(substitution, place);
        let options = options(&swap.site);
        let renders = Arc::new(AtomicUsize::new(0));
        let mut unbound = Unbound::new(starter, renders.clone());
        let generation = &mut unbound;
        let (mut held, pass) = gate();
        let opening = async {
            let opened = open(&swap.site).await;
            (opened, swap.target.is_dir())
        };
        let ((opened, present), generated) = match conflict {
            Conflict::BeforeTheOpenGoesOn => {
                let _armed = arm_blocking(
                    swap.step(),
                    Key::path(&swap.site),
                    BlockingAction::Hold(pass),
                );
                let generating = async {
                    held.reached("the open reaches the step of the change")
                        .await;
                    swap.substitute();
                    let generated = generation.generate(&options).await;
                    held.open();
                    generated
                };
                futures::join!(opening, generating)
            }
            Conflict::BeforeTheOpenGoesOnWithItsPageAfter => {
                let _armed = arm_blocking(
                    swap.step(),
                    Key::path(&swap.site),
                    BlockingAction::Hold(pass),
                );
                let (mut rendered, render_pass) = gate();
                let _rendered = arm_async(
                    AsyncStep::RenderReturned,
                    Key::path(&swap.site),
                    AsyncAction::Hold(render_pass),
                );
                let (returned, open_returned) = futures::channel::oneshot::channel();
                let opening = async {
                    let opened = opening.await;
                    let _ = returned.send(());
                    opened
                };
                let generating = async {
                    held.reached("the open reaches the step of the change")
                        .await;
                    swap.substitute();
                    let releasing = async {
                        rendered
                            .reached("the render of the generation returns")
                            .await;
                        held.open();
                        let _ = open_returned.await;
                        rendered.open();
                    };
                    futures::join!(generation.generate(&options), releasing).0
                };
                futures::join!(opening, generating)
            }
            Conflict::AsTheOpenOpensTheSiteRoot => {
                if let BlockingStep::SiteRootOpening = swap.step() {
                    // `checkpoint::blocking` runs one armed action at each
                    // pass of a step for a key, so a hold armed beside the
                    // change would stop the generation at its own
                    // `SiteRoot::of_with`; the change and the start at that
                    // step are the row `BeforeTheOpenGoesOn`.
                    panic!("{substitution:?} changes the site root as the open opens it")
                }
                let _substituted = swap.armed();
                let _armed = arm_blocking(
                    BlockingStep::SiteRootOpening,
                    Key::path(&swap.site),
                    BlockingAction::Hold(pass),
                );
                let generating = async {
                    held.reached("the open opens the site root").await;
                    let generated = generation.generate(&options).await;
                    held.open();
                    generated
                };
                futures::join!(opening, generating)
            }
        };
        let outcome = outcome(
            opened,
            generated,
            &renders,
            &swap.origin,
            Some(&unbound),
            &options,
        )
        .await;
        (outcome, present)
    }

    /// What [`after_a_panicking_installation`] gave.
    #[derive(Debug, PartialEq)]
    struct AfterAPanic {
        /// The outcome of the open.
        opened: Result<(), PolicyErrorValue>,
        /// What the generation gave.
        generated: Generated,
        /// What the file of the page holds once the generation returned;
        /// `None` when it does not read as a regular file.
        page: Option<PageFile>,
    }

    /// What the file of the page of `/page` holds.
    #[derive(Debug, PartialEq)]
    enum PageFile {
        /// Text that holds [`PAGE_TEXT`].
        TheRender,
        Other(String),
    }

    impl PageFile {
        /// The content of a file whose bytes are `bytes`.
        fn of(bytes: &[u8]) -> Self {
            match String::from_utf8_lossy(bytes).into_owned() {
                text if text.contains(PAGE_TEXT) => Self::TheRender,
                text => Self::Other(text),
            }
        }
    }

    /// An open whose installation panics as it starts, then a generation
    /// without a policy into the same site root: the outcome of each.
    async fn after_a_panicking_installation(starter: Starter) -> AfterAPanic {
        let parent = crate::tests::support::root::TempRoot::new("static_policy_installation_panic");
        let site = parent.join("site");
        std::fs::create_dir(&site).unwrap();
        let _armed = arm_blocking(
            BlockingStep::PolicyStorageOpening,
            Key::path(&site),
            BlockingAction::Run(Box::new(|| {
                // `resume_unwind` skips the panic hook, so the panic prints
                // nothing.
                std::panic::resume_unwind(Box::new("the installation panics"))
            })),
        );
        let opened = open(&site).await.map(drop);
        let mut unbound = Unbound::new(starter, Arc::default());
        let generated = unbound.generate(&options(&site)).await;
        AfterAPanic {
            opened,
            generated,
            page: std::fs::read(site.join("page.html"))
                .ok()
                .map(|bytes| PageFile::of(&bytes)),
        }
    }

    /// The refusal of a generation without a policy into a root whose
    /// policy is installed.
    const UNBOUND: PolicyErrorValue =
        PolicyErrorValue::Storage(StaticStorageError::BindingRequired);
    /// The refusal of a render by a policy that allows none.
    const NO_RENDER: PolicyErrorValue = PolicyErrorValue::WorkCapacity {
        resource: "renders",
        limit: 0,
    };

    /// The open fails and the generation publishes without a policy, then
    /// and on the next cache miss.
    fn open_refused() -> Outcome {
        Outcome {
            opened: Err(PolicyErrorValue::AlreadyStarted),
            installed: false,
            generated: Generated::reported(1),
            renders: 1,
            bound: None,
            again: Some(Generated::reported(1)),
        }
    }

    /// The open installs the policy after the generation, whose runtime is
    /// gone.
    fn installed_after_it() -> Outcome {
        Outcome {
            opened: Ok(()),
            installed: true,
            generated: Generated::reported(1),
            renders: 1,
            bound: None,
            again: None,
        }
    }

    /// The generation fails before its render; the runtime binds the policy
    /// afterwards and is governed by it.
    fn generation_refused() -> Outcome {
        Outcome {
            opened: Ok(()),
            installed: true,
            generated: page_refused(UNBOUND),
            renders: 0,
            bound: Some(Ok(())),
            again: Some(page_refused(NO_RENDER)),
        }
    }

    /// The generation renders and fails to publish without the installed
    /// policy, which its runtime can no longer bind.
    fn publication_refused() -> Outcome {
        Outcome {
            opened: Ok(()),
            installed: true,
            generated: page_refused(UNBOUND),
            renders: 1,
            bound: Some(Err(PolicyErrorValue::AlreadyStarted)),
            again: Some(page_refused(UNBOUND)),
        }
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || installation(starter, moment, root))) as policy_installation_and_unbound_generation {
            let root = Root::Present;
            when a_cache_miss_starts_the_generation {
                let starter = Starter::CacheMiss;
                when the_generation_starts_before_the_open {
                    when its_render_has_returned_and_its_page_is_not_published {
                        let moment = Moment::BeforeWhileItRuns;
                        to refuses_the_open { equal(open_refused()) }
                        when the_site_root_does_not_exist { let root = Root::Missing; to refuses_the_open { equal(open_refused()) } }
                        when the_site_root_is_spelled_through_a_missing_directory_and_its_parent { let root = Root::ThroughMissingDirectory; to refuses_the_open { equal(open_refused()) } }
                        when the_generation_names_the_site_root_through_a_symlink { let root = Root::Alias; to refuses_the_open { equal(open_refused()) } }
                        when the_site_root_symlink_is_repointed_while_its_root_is_held { let root = Root::Repointed; to refuses_the_open { equal(open_refused()) } }
                    }
                    when it_has_ended_and_its_routes_live {
                        let moment = Moment::BeforeAfterItEnded;
                        to refuses_the_open { equal(open_refused()) }
                    }
                    when it_has_ended_and_its_routes_were_dropped {
                        let moment = Moment::BeforeItsRuntimeWasDropped;
                        to installs_the_policy { equal(installed_after_it()) }
                    }
                }
                when the_generation_starts_while_the_open_has_not_written_the_policy {
                    let moment = Moment::DuringTheOpen;
                    to refuses_the_generation { equal(generation_refused()) }
                    when the_site_root_does_not_exist { let root = Root::Missing; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_is_spelled_through_a_missing_directory_and_its_parent { let root = Root::ThroughMissingDirectory; to refuses_the_generation { equal(generation_refused()) } }
                    when the_generation_names_the_site_root_through_a_symlink { let root = Root::Alias; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_symlink_is_repointed_while_its_root_is_held { let root = Root::Repointed; to refuses_the_generation { equal(generation_refused()) } }
                }
                when the_generation_starts_after_the_open {
                    let moment = Moment::AfterTheOpen;
                    to refuses_the_publication { equal(publication_refused()) }
                }
            }
            when a_cache_miss_on_the_shared_runtime_starts_the_generation {
                // The shared runtime is never dropped (`StaticRuntime::shared`
                // in src/static_routes.rs), so it has no row after its drop.
                let starter = Starter::SharedCacheMiss;
                when the_generation_starts_before_the_open {
                    when it_has_ended_and_its_routes_live {
                        let moment = Moment::BeforeAfterItEnded;
                        to refuses_the_open { equal(open_refused()) }
                    }
                }
                when the_generation_starts_while_the_open_has_not_written_the_policy {
                    let moment = Moment::DuringTheOpen;
                    to refuses_the_generation { equal(generation_refused()) }
                }
            }
            when try_generate_starts_the_generation {
                let starter = Starter::TryGenerate;
                when the_generation_starts_before_the_open {
                    when its_render_has_returned_and_its_page_is_not_published {
                        let moment = Moment::BeforeWhileItRuns;
                        to refuses_the_open { equal(open_refused()) }
                        when the_site_root_does_not_exist { let root = Root::Missing; to refuses_the_open { equal(open_refused()) } }
                        when the_site_root_is_spelled_through_a_missing_directory_and_its_parent { let root = Root::ThroughMissingDirectory; to refuses_the_open { equal(open_refused()) } }
                        when the_generation_names_the_site_root_through_a_symlink { let root = Root::Alias; to refuses_the_open { equal(open_refused()) } }
                        when the_site_root_symlink_is_repointed_while_its_root_is_held { let root = Root::Repointed; to refuses_the_open { equal(open_refused()) } }
                    }
                    when it_has_ended_and_its_routes_live {
                        let moment = Moment::BeforeAfterItEnded;
                        to refuses_the_open { equal(open_refused()) }
                    }
                    when it_has_ended_and_its_routes_were_dropped {
                        let moment = Moment::BeforeItsRuntimeWasDropped;
                        to installs_the_policy { equal(installed_after_it()) }
                    }
                }
                when the_generation_starts_while_the_open_has_not_written_the_policy {
                    let moment = Moment::DuringTheOpen;
                    to refuses_the_generation { equal(generation_refused()) }
                    when the_site_root_does_not_exist { let root = Root::Missing; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_is_spelled_through_a_missing_directory_and_its_parent { let root = Root::ThroughMissingDirectory; to refuses_the_generation { equal(generation_refused()) } }
                    when the_generation_names_the_site_root_through_a_symlink { let root = Root::Alias; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_symlink_is_repointed_while_its_root_is_held { let root = Root::Repointed; to refuses_the_generation { equal(generation_refused()) } }
                }
                when the_generation_starts_while_the_open_has_not_written_the_policy_and_its_page_starts_after_the_open {
                    let moment = Moment::DuringTheOpenWithItsPageAfter;
                    to refuses_the_generation { equal(generation_refused()) }
                    when the_site_root_does_not_exist { let root = Root::Missing; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_is_spelled_through_a_missing_directory_and_its_parent { let root = Root::ThroughMissingDirectory; to refuses_the_generation { equal(generation_refused()) } }
                    when the_generation_names_the_site_root_through_a_symlink { let root = Root::Alias; to refuses_the_generation { equal(generation_refused()) } }
                    when the_site_root_symlink_is_repointed_while_its_root_is_held { let root = Root::Repointed; to refuses_the_generation { equal(generation_refused()) } }
                }
                when the_generation_starts_after_the_open {
                    let moment = Moment::AfterTheOpen;
                    to refuses_the_publication { equal(publication_refused()) }
                }
            }
        }
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || substituted(starter, substitution, place, conflict))) as policy_installation_into_a_site_root_changed_after_its_lease {
        let place = Place::TheSiteRoot;
        when a_cache_miss_starts_the_generation {
            let starter = Starter::CacheMiss;
            when the_generation_starts_before_the_open_goes_on {
                let conflict = Conflict::BeforeTheOpenGoesOn;
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_last_root_held_for_the_repointed_symlink_of_the_site_root_is_released { let substitution = Substitution::HeldRootReleased; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_before_the_open_goes_on_and_its_page_after_the_open {
                let conflict = Conflict::BeforeTheOpenGoesOnWithItsPageAfter;
                // A change at `BlockingStep::PolicyStorageOpening` comes after
                // the open took its lease, so the generation that starts
                // there is refused before its render returns.
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_as_the_open_opens_the_site_root {
                let conflict = Conflict::AsTheOpenOpensTheSiteRoot;
                // The change of `UnheldSymlinkRepointedAsTheRootOpens` runs at this
                // step (`Swap::step`); its start there is the row
                // `the_generation_starts_before_the_open_goes_on`. The open
                // takes a held root without opening a directory, so
                // `HeldRootReleased` has no such step.
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), false)) } } }
            }
        }
        when a_cache_miss_on_the_shared_runtime_starts_the_generation {
            let starter = Starter::SharedCacheMiss;
            when the_generation_starts_before_the_open_goes_on {
                let conflict = Conflict::BeforeTheOpenGoesOn;
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_last_root_held_for_the_repointed_symlink_of_the_site_root_is_released { let substitution = Substitution::HeldRootReleased; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_before_the_open_goes_on_and_its_page_after_the_open {
                let conflict = Conflict::BeforeTheOpenGoesOnWithItsPageAfter;
                // A change at `BlockingStep::PolicyStorageOpening` comes after
                // the open took its lease, so the generation that starts
                // there is refused before its render returns.
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_as_the_open_opens_the_site_root {
                let conflict = Conflict::AsTheOpenOpensTheSiteRoot;
                // The change of `UnheldSymlinkRepointedAsTheRootOpens` runs at this
                // step (`Swap::step`); its start there is the row
                // `the_generation_starts_before_the_open_goes_on`. The open
                // takes a held root without opening a directory, so
                // `HeldRootReleased` has no such step.
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), false)) } } }
            }
        }
        when try_generate_starts_the_generation {
            let starter = Starter::TryGenerate;
            when the_generation_starts_before_the_open_goes_on {
                let conflict = Conflict::BeforeTheOpenGoesOn;
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_last_root_held_for_the_repointed_symlink_of_the_site_root_is_released { let substitution = Substitution::HeldRootReleased; to refuses_the_generation { equal((generation_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_generation { equal((generation_refused(), false)) } } }
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_before_the_open_goes_on_and_its_page_after_the_open {
                let conflict = Conflict::BeforeTheOpenGoesOnWithItsPageAfter;
                // A change at `BlockingStep::PolicyStorageOpening` comes after
                // the open took its lease, so the generation that starts
                // there is refused before its render returns.
                when the_unheld_symlink_of_the_site_root_is_repointed_as_the_open_opens_the_site_root { let substitution = Substitution::UnheldSymlinkRepointedAsTheRootOpens; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), true)) } } }
            }
            when the_generation_starts_as_the_open_opens_the_site_root {
                let conflict = Conflict::AsTheOpenOpensTheSiteRoot;
                // The change of `UnheldSymlinkRepointedAsTheRootOpens` runs at this
                // step (`Swap::step`); its start there is the row
                // `the_generation_starts_before_the_open_goes_on`. The open
                // takes a held root without opening a directory, so
                // `HeldRootReleased` has no such step.
                when the_unheld_symlink_of_the_site_root_is_repointed { let substitution = Substitution::UnheldSymlinkRepointed; to refuses_the_open { equal((open_refused(), true)) } when the_symlink_is_the_parent_of_the_site_root { let place = Place::AboveTheSiteRoot; to refuses_the_open { equal((open_refused(), false)) } } }
            }
        }
        }
    }

    /// The refusal of an open whose installation did not complete.
    const INSTALLATION_INCOMPLETE: PolicyErrorValue = PolicyErrorValue::Blocking {
        step: "static policy installation",
    };

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || after_a_panicking_installation(starter))) as an_unbound_generation_after_a_panicking_installation {
            when a_cache_miss_starts_it {
                let starter = Starter::CacheMiss;
                to publishes_its_page { equal(AfterAPanic { opened: Err(INSTALLATION_INCOMPLETE), generated: Generated::reported(1), page: Some(PageFile::TheRender) }) }
            }
            when try_generate_starts_it {
                let starter = Starter::TryGenerate;
                to publishes_its_page { equal(AfterAPanic { opened: Err(INSTALLATION_INCOMPLETE), generated: Generated::reported(1), page: Some(PageFile::TheRender) }) }
            }
        }
    }

    /// Which of the directories `first` and `second` holds the page of
    /// `/page`.
    #[derive(Debug, PartialEq)]
    enum Holder {
        First,
        Second,
        Both,
        Neither,
    }

    fn holder(first: &Path, second: &Path) -> Holder {
        match (
            first.join("page.html").is_file(),
            second.join("page.html").is_file(),
        ) {
            (true, true) => Holder::Both,
            (true, false) => Holder::First,
            (false, true) => Holder::Second,
            (false, false) => Holder::Neither,
        }
    }

    /// What [`repointed_before_its_publication`] gave.
    #[derive(Debug, PartialEq)]
    struct Repointed {
        /// What the generation gave.
        generated: Generated,
        /// The directory that holds the page after the generation.
        holds: Holder,
        /// The outcome of the open after the generation.
        opened: Result<(), PolicyErrorValue>,
        /// The cache miss after the open, as [`missed`] gives it.
        again: Generated,
    }

    /// A generation by `starter` without a policy into the site root at the
    /// symlink `site` to the directory `first`, which nothing holds before
    /// the generation starts, where `site` is re-pointed to the directory
    /// `second` after the render of the page returned and before the page
    /// is published: the outcome of the generation, the directory that holds
    /// the page then, the outcome of an open of a policy at `site` after the
    /// generation, and of a cache miss of the page on the runtime of the
    /// generation after the open.
    async fn repointed_before_its_publication(starter: Starter) -> Repointed {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_repointed");
        let (first, second, site) = (
            parent.join("first"),
            parent.join("second"),
            parent.join("site"),
        );
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::os::unix::fs::symlink(&first, &site).unwrap();
        let options = options(&site);
        let mut unbound = Unbound::new(starter, Arc::default());
        let (mut held, pass) = gate();
        let _armed = arm_async(
            AsyncStep::RenderReturned,
            Key::path(&site),
            AsyncAction::Hold(pass),
        );
        let repointing = async {
            held.reached("the render of the generation returns").await;
            std::fs::remove_file(&site).unwrap();
            std::os::unix::fs::symlink(&second, &site).unwrap();
            held.open();
        };
        let (generated, ()) = futures::join!(unbound.generate(&options), repointing);
        let holds = holder(&first, &second);
        let opened = open(&site).await.map(drop);
        let again = unbound.miss(&options).await;
        Repointed {
            generated,
            holds,
            opened,
            again,
        }
    }

    /// Which of the cache misses of [`two_site_roots`] starts first.
    #[derive(Clone, Copy, Debug)]
    enum Arrival {
        /// The miss through the symlink whose root is held.
        TheHeldRootFirst,
        /// The miss at the directory that the symlink points to now.
        TheNewTargetFirst,
    }

    /// What [`two_site_roots`] gave.
    #[derive(Debug, PartialEq)]
    struct TwoRoots {
        /// The miss by the root of the symlink, as [`missed`] gives it.
        through_the_link: Generated,
        /// The miss at the directory that the symlink points to now.
        at_the_target: Generated,
        /// The works that the runtime registered.
        started: usize,
        /// The directory that holds the page.
        holds: Holder,
    }

    /// Two cache misses of `/page` on one runtime: one with the site root
    /// at the symlink `site`, whose root a live
    /// [`SiteRoot`](crate::fs_boundary::SiteRoot) of `site` holds at the
    /// directory `first`, and one with the site root at the directory
    /// `second`, after `site` was re-pointed to `second`. The miss that
    /// `arrival` names waits after its render returned until the other
    /// returns or waits for its work: the outcome of each, by the root of
    /// `site` and then by `second`, the works that the runtime registered,
    /// and the directory that holds the page.
    async fn two_site_roots(arrival: Arrival) -> TwoRoots {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_two_listings");
        let (first, second, site) = (
            parent.join("first"),
            parent.join("second"),
            parent.join("site"),
        );
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::os::unix::fs::symlink(&first, &site).unwrap();
        let kept = crate::fs_boundary::SiteRoot::existing(&site).unwrap();
        std::fs::remove_file(&site).unwrap();
        std::os::unix::fs::symlink(&second, &site).unwrap();
        let unbound = Unbound::new(Starter::CacheMiss, Arc::default());
        let runtime = unbound.routes[0].runtime.clone();
        let (through_the_link, at_the_target) = (options(&site), options(&second));
        let (early, late) = match arrival {
            Arrival::TheHeldRootFirst => (&through_the_link, &at_the_target),
            Arrival::TheNewTargetFirst => (&at_the_target, &through_the_link),
        };
        let (mut held, pass) = gate();
        let _armed = arm_async(
            AsyncStep::RenderReturned,
            Key::path(Path::new(&*early.site_root)),
            AsyncAction::Hold(pass),
        );
        let releasing = async {
            held.reached("the render of the first miss returns").await;
            let late = std::pin::pin!(unbound.miss(late));
            let waiting = std::pin::pin!(runtime.until_waiting_callers(2));
            match futures::future::select(late, waiting).await {
                futures::future::Either::Left((late, _)) => {
                    held.open();
                    late
                }
                futures::future::Either::Right(((), late)) => {
                    held.open();
                    late.await
                }
            }
        };
        let (early, late) = futures::join!(unbound.miss(early), releasing);
        let started = runtime.started.load(Ordering::SeqCst);
        drop(kept);
        let (through_the_link, at_the_target) = match arrival {
            Arrival::TheHeldRootFirst => (early, late),
            Arrival::TheNewTargetFirst => (late, early),
        };
        TwoRoots {
            through_the_link,
            at_the_target,
            started,
            holds: holder(&first, &second),
        }
    }

    /// Whether a policy is bound for the site root of a generation.
    #[derive(Clone, Copy, Debug)]
    enum Bound {
        WithAPolicy,
        WithoutAPolicy,
    }

    /// What [`through_a_missing_directory`] gave.
    #[derive(Debug, PartialEq)]
    struct ThroughAMissingDirectory {
        /// What the generation gave.
        generated: Generated,
        /// `site` holds the page.
        published: bool,
        /// `site/missing` exists.
        missing_made: bool,
    }

    /// A generation by `starter` into the directory `site`, its site root
    /// spelled `site/missing/..`, under a policy opened at `site` that
    /// allows renders and is bound before the start when `bound` says so:
    /// the outcome of the generation, whether `site` holds the page, and
    /// whether `site/missing` exists.
    async fn through_a_missing_directory(
        starter: Starter,
        bound: Bound,
    ) -> ThroughAMissingDirectory {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_parent_dir");
        let site = parent.join("site");
        std::fs::create_dir(&site).unwrap();
        let mut unbound = Unbound::new(starter, Arc::default());
        let _policy = match bound {
            Bound::WithAPolicy => {
                let policy = StaticRoutePolicy::open(
                    &site,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .unwrap();
                policy.configure_routes(&unbound.routes).unwrap();
                Some(policy)
            }
            Bound::WithoutAPolicy => None,
        };
        let generated = unbound
            .generate(&options(&site.join("missing").join("..")))
            .await;
        ThroughAMissingDirectory {
            generated,
            published: site.join("page.html").is_file(),
            missing_made: site.join("missing").exists(),
        }
    }

    /// What [`opened_through_a_missing_directory`] gave.
    #[derive(Debug, PartialEq)]
    struct OpenedThroughAMissingDirectory {
        /// The outcome of the open.
        opened: Result<(), PolicyErrorValue>,
        /// `site/missing` exists.
        missing_made: bool,
    }

    /// A generation by `starter` without a policy into the directory
    /// `site`, then an open of a policy at `site/missing/..`: the outcome of
    /// the open and whether `site/missing` exists.
    async fn opened_through_a_missing_directory(
        starter: Starter,
    ) -> OpenedThroughAMissingDirectory {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_parent_dir_open");
        let site = parent.join("site");
        std::fs::create_dir(&site).unwrap();
        let mut unbound = Unbound::new(starter, Arc::default());
        let generated = unbound.generate(&options(&site)).await;
        assert_eq!(
            generated,
            Generated::reported(1),
            "the generation publishes its page"
        );
        let opened = open(&site.join("missing").join("..")).await.map(drop);
        OpenedThroughAMissingDirectory {
            opened,
            missing_made: site.join("missing").exists(),
        }
    }

    /// What [`below_a_managed_directory`] gave.
    #[derive(Debug, PartialEq)]
    struct BelowAManagedDirectory {
        /// What the generation gave.
        generated: Generated,
        /// The renders of its page.
        renders: usize,
        /// `parent/new` exists.
        made: bool,
    }

    /// A generation by `starter` without a policy into the site root
    /// `parent/new/site`, which does not exist, where a policy is installed
    /// in `parent`: the outcome of the generation, the renders of its page,
    /// and whether `parent/new` exists.
    async fn below_a_managed_directory(starter: Starter) -> BelowAManagedDirectory {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_managed_above");
        let _policy = open(&parent).await.unwrap();
        let renders = Arc::new(AtomicUsize::new(0));
        let mut unbound = Unbound::new(starter, renders.clone());
        let generated = unbound
            .generate(&options(&parent.join("new").join("site")))
            .await;
        BelowAManagedDirectory {
            generated,
            renders: renders.load(Ordering::SeqCst),
            made: parent.join("new").exists(),
        }
    }

    /// An open of a policy at a path below a regular file: its outcome.
    async fn opened_below_a_file() -> Result<(), PolicyErrorValue> {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_below_a_file");
        std::fs::write(parent.join("file"), "").unwrap();
        open(&parent.join("file").join("site")).await.map(drop)
    }

    /// Whether the site root of [`started_into`] exists before the call.
    #[derive(Clone, Copy, Debug)]
    enum Before {
        Present,
        Missing,
    }

    /// What the static route of the application of [`started_into`]
    /// renders.
    #[derive(Clone, Copy, Debug)]
    enum Pages {
        /// `/page`, with the status 200.
        APage,
        /// `/page`, with the status 404 that its view sets.
        ANotFoundPage,
        /// No static route.
        NoStaticRoute,
        /// `/docs/:slug`, with the values `index`, then `plain`.
        AnInvalidPathThenAPage,
    }

    /// The application of `pages`.
    fn pages(pages: Pages) -> impl Fn() -> AnyView + Clone + Send + 'static {
        move || {
            let ssr = match pages {
                Pages::APage | Pages::ANotFoundPage => SsrMode::Static(StaticRoute::new()),
                Pages::NoStaticRoute => SsrMode::default(),
                Pages::AnInvalidPathThenAPage => {
                    let slugs = StaticRoute::new().prerender_params(|| async {
                        let mut params = leptos_router::static_routes::StaticParamsMap::new();
                        params.insert("slug", vec!["index".to_owned(), "plain".to_owned()]);
                        params
                    });
                    return view! {
                        <Router>
                            <Routes fallback=|| ()>
                                <Route path=path!("/docs/:slug") ssr=SsrMode::Static(slugs) view=|| "page"/>
                            </Routes>
                        </Router>
                    }
                    .into_any();
                }
            };
            view! {
                <Router>
                    <Routes fallback=|| ()>
                        <Route
                            path=path!("/page")
                            ssr=ssr
                            view=move || {
                                if let Pages::ANotFoundPage = pages {
                                    expect_context::<crate::ResponseOptions>()
                                        .set_status(ntex::http::StatusCode::NOT_FOUND);
                                }
                                "page"
                            }
                        />
                    </Routes>
                </Router>
            }
            .into_any()
        }
    }

    /// What [`started_into`] gave.
    #[derive(Debug, PartialEq)]
    struct StartedInto {
        /// What `try_generate` gave.
        generated: Generated,
        /// The site root exists after it.
        exists: bool,
        /// The site root holds no entry after it.
        empty: bool,
        /// The outcome of the open.
        opened: Result<(), PolicyErrorValue>,
    }

    /// `try_generate` of the application of `pages` into the site root
    /// `parent/site`, which exists when `before` says so, then an open of a
    /// policy at the site root while the routes of the generation live: the
    /// outcome of the generation, whether the site root exists after it and
    /// holds no entry, and the outcome of the open.
    async fn started_into(before: Before, pages: Pages) -> StartedInto {
        let parent = crate::tests::support::root::TempRoot::new("static_site_root_start");
        let site = parent.join("site");
        if let Before::Present = before {
            std::fs::create_dir(&site).unwrap();
        }
        crate::entry::process();
        let (_routes, generator) = crate::generate_route_list_with_ssg(self::pages(pages));
        let generated = Generated::of(&generator.try_generate(&options(&site)).await);
        let empty = std::fs::read_dir(&site).is_ok_and(|mut entries| entries.next().is_none());
        let exists = site.is_dir();
        let opened = open(&site).await.map(drop);
        StartedInto {
            generated,
            exists,
            empty,
            opened,
        }
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || repointed_before_its_publication(starter))) as a_generation_whose_unheld_site_root_symlink_is_repointed_before_its_publication {
            when try_generate_starts_it {
                let starter = Starter::TryGenerate;
                to publishes_into_the_directory_that_it_started_into_and_keeps_the_open_out {
                    equal(Repointed { generated: Generated::reported(1), holds: Holder::First, opened: Err(PolicyErrorValue::AlreadyStarted), again: Generated::reported(1) })
                }
            }
            when a_cache_miss_starts_it {
                let starter = Starter::CacheMiss;
                to publishes_into_the_directory_that_it_started_into_and_keeps_the_open_out {
                    equal(Repointed { generated: Generated::reported(1), holds: Holder::First, opened: Err(PolicyErrorValue::AlreadyStarted), again: Generated::reported(1) })
                }
            }
        }

        expect(crate::tests::support::runtime::run(move || two_site_roots(arrival))) as two_cache_misses_on_one_runtime_through_a_held_root_and_the_new_target_of_its_symlink {
            when the_miss_through_the_held_root_comes_first {
                let arrival = Arrival::TheHeldRootFirst;
                to each_publish_into_their_own_directory { equal(TwoRoots { through_the_link: Generated::reported(1), at_the_target: Generated::reported(1), started: 2, holds: Holder::Both }) }
            }
            when the_miss_at_the_new_target_comes_first {
                let arrival = Arrival::TheNewTargetFirst;
                to each_publish_into_their_own_directory { equal(TwoRoots { through_the_link: Generated::reported(1), at_the_target: Generated::reported(1), started: 2, holds: Holder::Both }) }
            }
        }

        expect(crate::tests::support::runtime::run(move || through_a_missing_directory(starter, bound))) as a_generation_into_a_site_root_spelled_through_a_missing_directory_and_its_parent {
            let bound = Bound::WithoutAPolicy;
            when try_generate_starts_it {
                let starter = Starter::TryGenerate;
                to publishes_into_the_directory_above_without_making_the_missing_one { equal(ThroughAMissingDirectory { generated: Generated::reported(1), published: true, missing_made: false }) }
                when a_policy_of_that_directory_is_bound {
                    let bound = Bound::WithAPolicy;
                    to publishes_into_the_directory_above_without_making_the_missing_one { equal(ThroughAMissingDirectory { generated: Generated::reported(1), published: true, missing_made: false }) }
                }
            }
            when a_cache_miss_starts_it {
                let starter = Starter::CacheMiss;
                to publishes_into_the_directory_above_without_making_the_missing_one { equal(ThroughAMissingDirectory { generated: Generated::reported(1), published: true, missing_made: false }) }
                when a_policy_of_that_directory_is_bound {
                    let bound = Bound::WithAPolicy;
                    to publishes_into_the_directory_above_without_making_the_missing_one { equal(ThroughAMissingDirectory { generated: Generated::reported(1), published: true, missing_made: false }) }
                }
            }
        }

        expect(crate::tests::support::runtime::run(move || opened_through_a_missing_directory(starter))) as an_open_of_a_policy_through_a_missing_directory_and_its_parent_after_a_generation {
            when try_generate_started_the_generation {
                let starter = Starter::TryGenerate;
                to is_refused_without_making_the_missing_directory { equal(OpenedThroughAMissingDirectory { opened: Err(PolicyErrorValue::AlreadyStarted), missing_made: false }) }
            }
            when a_cache_miss_started_the_generation {
                let starter = Starter::CacheMiss;
                to is_refused_without_making_the_missing_directory { equal(OpenedThroughAMissingDirectory { opened: Err(PolicyErrorValue::AlreadyStarted), missing_made: false }) }
            }
        }

        expect(crate::tests::support::runtime::run(move || below_a_managed_directory(starter))) as a_generation_into_a_missing_site_root_below_a_managed_directory {
            when try_generate_starts_it {
                let starter = Starter::TryGenerate;
                to is_refused_before_its_render_without_making_a_directory { equal(BelowAManagedDirectory { generated: page_refused(UNBOUND), renders: 0, made: false }) }
            }
            when a_cache_miss_starts_it {
                let starter = Starter::CacheMiss;
                to is_refused_before_its_render_without_making_a_directory { equal(BelowAManagedDirectory { generated: page_refused(UNBOUND), renders: 0, made: false }) }
            }
        }

        expect(crate::tests::support::runtime::run(opened_below_a_file)) as an_open_of_a_policy_below_a_regular_file {
            to fails_with_the_error_of_the_path { equal(Err(PolicyErrorValue::Io(IoValue::os(rustix::io::Errno::NOTDIR)))) }
        }

        expect(crate::tests::support::runtime::run(move || started_into(before, pages))) as try_generate_into_a_site_root {
            let before = Before::Missing;
            let pages = Pages::APage;
            to makes_the_site_root_and_keeps_the_open_out { equal(StartedInto { generated: Generated::reported(1), exists: true, empty: false, opened: Err(PolicyErrorValue::AlreadyStarted) }) }
            when the_page_renders_the_status_404 {
                let pages = Pages::ANotFoundPage;
                to leaves_the_site_root_that_it_made_empty_and_keeps_the_open_out { equal(StartedInto { generated: Generated::reported(1), exists: true, empty: true, opened: Err(PolicyErrorValue::AlreadyStarted) }) }
            }
            when the_application_has_no_static_route {
                let pages = Pages::NoStaticRoute;
                to makes_no_site_root_and_lets_the_open_make_it { equal(StartedInto { generated: Generated::reported(0), exists: false, empty: false, opened: Ok(()) }) }
                when the_site_root_exists {
                    let before = Before::Present;
                    to keeps_the_open_out { equal(StartedInto { generated: Generated::reported(0), exists: true, empty: true, opened: Err(PolicyErrorValue::AlreadyStarted) }) }
                }
            }
            when an_invalid_path_comes_before_the_page {
                let pages = Pages::AnInvalidPathThenAPage;
                to lists_the_invalid_path_and_makes_the_site_root_for_the_page {
                    equal(StartedInto { generated: Generated::failed(1, vec![("/docs/index".to_owned(), PolicyErrorValue::InvalidPath)]), exists: true, empty: false, opened: Err(PolicyErrorValue::AlreadyStarted) })
                }
            }
        }
    }
}
