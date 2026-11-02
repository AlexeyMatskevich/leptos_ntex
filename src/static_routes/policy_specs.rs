use super::*;
use lets_expect::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn admission(limit: Option<u64>, demand: u64, extra: u64) -> (bool, bool, u64, u64) {
    let pool = PermitPool::new("specimen", limit);
    let first = pool.acquire(demand);
    let accepted = first.is_ok();
    let extra_accepted = pool.acquire(extra).is_ok();
    let during = pool.state.lock().unwrap().used;
    drop(first);
    let after = pool.state.lock().unwrap().used;
    (accepted, extra_accepted, during, after)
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

/// One render slot is held while caller A, then caller B, ask for it and
/// wait. The slot returns, a third caller asks for a slot without waiting,
/// then A and B look for theirs. Whether the third caller was refused,
/// whether A was served, and whether B was served.
fn two_waiting_callers() -> (bool, bool, bool) {
    let mut bench = QueueBench::held(1);
    bench.ask(Caller::A);
    bench.ask(Caller::B);
    bench.release();
    let late = bench.pool.acquire(1);
    let queue = bench.see();
    (
        late.is_err(),
        queue.served.contains(&Caller::A),
        queue.served.contains(&Caller::B),
    )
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

#[cfg(all(test, unix))]
#[derive(Clone, Copy)]
enum Binding {
    Initial,
    Repeated,
    Conflict,
    Started,
    OtherRoot,
}
#[cfg(all(test, unix))]
fn binding(mode: Binding) -> (bool, bool) {
    crate::tests::run_ntex(async move {
        let root = crate::tests::temp_site_root("static_policy_binding");
        let policy =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        let other =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap();
        // A private runtime keeps this spec independent of the process runtime.
        let listing = crate::routes::NtexRouteListing {
            runtime: Arc::new(StaticRuntime::default()),
            ..Default::default()
        };
        if matches!(mode, Binding::OtherRoot) {
            // The same runtime already serves a different managed root.
            let elsewhere = crate::tests::temp_site_root("static_policy_binding_other");
            let foreign = StaticRoutePolicy::open(
                &*elsewhere,
                StaticStorageLimits::new(),
                StaticWorkLimits::new(),
            )
            .await
            .unwrap();
            foreign
                .configure_routes(std::slice::from_ref(&listing))
                .unwrap();
            listing
                .runtime
                .policy
                .lock()
                .unwrap()
                .start(&RootKey::of(&elsewhere).unwrap());
        } else if !matches!(mode, Binding::Initial) {
            policy
                .configure_routes(std::slice::from_ref(&listing))
                .unwrap();
        }
        if matches!(mode, Binding::Started) {
            listing
                .runtime
                .policy
                .lock()
                .unwrap()
                .start(&RootKey::of(&root).unwrap());
        }
        let supplied = if matches!(mode, Binding::Conflict) {
            &other
        } else {
            &policy
        };
        let result = supplied.configure_routes(std::slice::from_ref(&listing));
        let bound = listing
            .runtime
            .policy
            .lock()
            .unwrap()
            .bound(&RootKey::of(&root).unwrap());
        let preserved = bound.is_some_and(|bound| Arc::ptr_eq(&bound.0, &policy.0));
        let expected = match mode {
            Binding::Initial | Binding::Repeated | Binding::OtherRoot => result.is_ok(),
            Binding::Conflict => matches!(result, Err(StaticPolicyError::ConflictingPolicy)),
            Binding::Started => matches!(result, Err(StaticPolicyError::AlreadyStarted)),
        };
        (expected, preserved)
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
    /// An error, by its message.
    Refused(String),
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
    let root = crate::tests::temp_site_root("static_policy_opening");
    let path = root.to_path_buf();
    if let Installation::FindsAnotherPolicy = installation {
        storage::Storage::open(
            &path,
            StaticStorageLimits::new().with_namespace_entries(1000),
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
    let open = async move {
        let _ = polled.send(std::thread::current().id());
        StaticRoutePolicy::open(&path, StaticStorageLimits::new(), StaticWorkLimits::new())
            .await
            .map_or_else(
                |error| Opening::Refused(error.to_string()),
                |_| Opening::Opened,
            )
    };
    let opening = match awaited {
        Awaited::InsideAnNtexSystem => crate::tests::run_ntex(open),
        Awaited::WhereNoNtexSystemRuns => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                futures::executor::block_on(open)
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

/// The message of the error of a policy installed with other limits.
#[cfg(all(test, unix))]
const ANOTHER_POLICY: &str = "static storage policy does not match the installed policy";
/// The message of the error of an installation that panicked.
#[cfg(all(test, unix))]
const PANICKED: &str = "static policy installation did not complete: its blocking task panicked or its thread pool stopped";

lets_expect! {
    expect(admission(limit, demand, extra)) as static_permit_admission {
        let limit = None;
        let demand = 64;
        let extra = 1;
        to returns_unlimited_demand_on_drop { equal((true, true, 64, 0)) }
        when capacity_is_limited {
            let limit = Some(2);
            let demand = 2;
            to admits_the_exact_limit_and_refuses_additional_demand { equal((true, false, 2, 0)) }
            when capacity_is_zero {
                let limit = Some(0);
                let demand = 1;
                to refuses_positive_demand { equal((false, false, 0, 0)) }
                when demand_is_zero {
                    let demand = 0;
                    to admits_empty_demand { equal((true, false, 0, 0)) }
                }
            }
        }
        when accounting_would_overflow {
            let demand = u64::MAX;
            to refuses_without_changing_the_held_count { equal((true, false, u64::MAX, 0)) }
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
            to goes_to_the_longest_waiting_caller { equal((true, true, false)) }
        }
    }
    expect(poisoned_pool()) as a_permit_pool_whose_lock_was_poisoned {
        to keeps_counting_its_units { equal(Ok((true, 0))) }
    }
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(binding(mode)) as static_policy_binding {
        let mode = Binding::Initial;
        to binds_the_shared_runtime { equal((true, true)) }
        when the_same_handle_is_repeated {
            let mode = Binding::Repeated;
            to keeps_the_binding { equal((true, true)) }
        }
        when another_handle_is_supplied {
            let mode = Binding::Conflict;
            to refuses_and_preserves_the_original { equal((true, true)) }
        }
        when the_runtime_has_started {
            let mode = Binding::Started;
            to refuses_late_configuration { equal((true, true)) }
        }
        when the_runtime_already_serves_another_managed_root {
            let mode = Binding::OtherRoot;
            to binds_this_root_independently { equal((true, true)) }
        }
    }
}

fn error_chain() -> (bool, bool, bool) {
    let error = StaticPolicyError::Storage(StaticStorageError::from(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "controlled storage denial",
    )));
    let storage = std::error::Error::source(&error);
    let original = storage
        .and_then(std::error::Error::source)
        .and_then(|source| source.downcast_ref::<std::io::Error>());
    (
        storage.is_some_and(|source| source.is::<StaticStorageError>()),
        original.is_some_and(|source| source.kind() == std::io::ErrorKind::PermissionDenied),
        original.is_some_and(|source| source.to_string() == "controlled storage denial"),
    )
}
lets_expect! {
    expect(error_chain()) as static_policy_error {
        when storage_io_fails {
            to preserves_the_original_io_cause { equal((true, true, true)) }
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
                    equal((Opening::Refused(ANOTHER_POLICY.to_string()), Ran::OnAnotherThread))
                }
            }
            when the_installation_panics {
                let installation = Installation::Panics;
                to returns_an_error_that_names_the_installation {
                    equal((Opening::Refused(PANICKED.to_string()), Ran::OnAnotherThread))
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
                    equal((Opening::Refused(ANOTHER_POLICY.to_string()), Ran::OnThePollingThread))
                }
            }
            when the_installation_panics {
                let installation = Installation::Panics;
                to returns_an_error_that_names_the_installation {
                    equal((Opening::Refused(PANICKED.to_string()), Ran::OnThePollingThread))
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

/// For each pool that a policy bounds to one unit, while the unit is held:
/// whether a first and a second refusal open an episode, as `between` says
/// what happens between them.
fn episodes(between: Episode) -> Vec<(&'static str, bool, bool)> {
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
            (pool.resource, first.opens_episode, second.opens_episode)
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

/// A pool of two stream units, one of which is held, refuses a stream that
/// needs two while the other unit is free; a stream that needs one then takes
/// that unit, a stream that needs two is refused again, the unit taken in
/// between returns, and a stream that needs two is refused once more. Whether
/// each of the three refusals opens an episode, and whether the unit was
/// taken in between.
fn refusals_of_more_units_than_are_free() -> (bool, bool, bool, bool) {
    let pool = PermitPool::new("subscriptions", Some(2));
    let _held = pool.acquire(1).unwrap();
    let first = pool.acquire(2).unwrap_err();
    let between = pool.acquire(1);
    let second = pool.acquire(2).unwrap_err();
    let taken = between.is_ok();
    drop(between);
    let third = pool.acquire(2).unwrap_err();
    (
        first.opens_episode,
        taken,
        second.opens_episode,
        third.opens_episode,
    )
}

lets_expect! {
    expect(refusals_of_more_units_than_are_free()) as refusals_of_more_stream_units_than_are_free {
        to open_an_episode_while_a_unit_is_free_and_again_only_after_a_unit_returns {
            equal((true, true, false, true))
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
            equal(vec![("renders", true, false), ("subscriptions", true, false), ("waiters", true, false)])
        }
        when the_unit_returns_between_them {
            let between = Episode::Returned;
            to open_an_episode_each {
                equal(vec![("renders", true, true), ("subscriptions", true, true), ("waiters", true, true)])
            }
        }
        when the_returned_unit_goes_to_a_waiting_ticket {
            let between = Episode::HandedToATicket;
            to open_one_episode {
                equal(vec![("renders", true, false), ("subscriptions", true, false), ("waiters", true, false)])
            }
        }
    }
}

#[cfg(all(test, unix))]
mod start {
    use super::*;
    use crate::static_routes::work::Demand;
    use leptos::prelude::*;
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };
    use std::os::unix::fs::PermissionsExt;

    /// The `site_root` of the generation.
    #[derive(Clone, Copy, Debug)]
    enum Root {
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
        /// The completed renders, or the message of the error of the
        /// generation.
        generated: Result<usize, String>,
        /// The outcome of the binding, by the message of its error.
        bound: Option<Result<(), String>>,
        /// The renders of the page.
        renders: usize,
    }

    /// Gives the search permission back to a directory before the
    /// temporary directory of the fixture is removed.
    struct Searchable(std::path::PathBuf);
    impl Drop for Searchable {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    fn options(root: &Path) -> leptos::config::LeptosOptions {
        leptos::config::LeptosOptions::builder()
            .output_name("static_generation_start")
            .site_root(root.to_string_lossy().into_owned())
            .build()
    }

    /// Opens the policy of `root`, which allows no render, and binds it for
    /// the runtime of `routes`; the error of the open or of the binding.
    async fn bind(root: &Path, routes: &[crate::routes::NtexRouteListing]) -> Result<(), String> {
        StaticRoutePolicy::open(
            root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new().with_renders(0),
        )
        .await
        .and_then(|policy| policy.configure_routes(routes))
        .map_err(|error| error.to_string())
    }

    async fn start(root: Root, starter: Starter, binding: Binding) -> Start {
        let parent = crate::tests::temp_site_root("static_generation_start");
        let mut _searchable = None;
        let mut held = None;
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
                held = Some(crate::fs_boundary::SiteRoot::resolve(&site).unwrap());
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
                std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o0)).unwrap();
                _searchable = Some(Searchable(locked.clone()));
                let site = locked.join("site");
                (site.clone(), site)
            }
        };
        let renders = Arc::new(AtomicUsize::new(0));
        let app_fn = {
            let renders = renders.clone();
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
            }
        };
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
            bound = Some(bind(&policy_root, &routes).await);
        }
        if let Root::Repointed = root {
            std::fs::remove_file(&configured).unwrap();
            std::os::unix::fs::symlink(parent.join("second"), &configured).unwrap();
        }
        renders.store(0, Ordering::SeqCst);
        let generated = match generator {
            Some(generator) => generator
                .try_generate(&options(&configured))
                .await
                .map(|report| report.completed)
                .map_err(|error| error.failures()[0].1.to_string()),
            None => runtime
                .render(
                    Demand::Request,
                    options(&configured),
                    "/page".into(),
                    app_fn,
                    || {},
                    Vec::new(),
                )
                .await
                .map(|_| 1)
                .map_err(|failure| failure.error.to_string()),
        };
        let renders = renders.load(Ordering::SeqCst);
        if let Binding::AfterTheStart = binding {
            bound = Some(bind(&policy_root, &routes).await);
        }
        drop(held);
        Start {
            generated,
            bound,
            renders,
        }
    }

    const NO_RENDER: &str = "static renders capacity exhausted (limit 0)";
    const STARTED: &str = "static runtime has already started";

    fn governed() -> Start {
        Start {
            generated: Err(NO_RENDER.to_owned()),
            bound: Some(Ok(())),
            renders: 0,
        }
    }

    fn refused_late() -> Start {
        Start {
            generated: Ok(1),
            bound: Some(Err(STARTED.to_owned())),
            renders: 1,
        }
    }

    /// The generation and the open of the policy after it fail with
    /// `message`.
    fn unresolved(message: &str) -> Start {
        Start {
            generated: Err(message.to_owned()),
            bound: Some(Err(message.to_owned())),
            renders: 0,
        }
    }

    // The open of the policy fails at the root of the rows `BelowAFile` and
    // `BelowAnUnsearchableDirectory` before the start as after it, and for
    // the row `Missing` it makes the directory before the start, which is
    // the row `Present`; these rows bind after the start only.
    lets_expect! {
        expect(crate::tests::run_ntex(start(root, starter, binding))) as the_generation_start {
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
                    to fails_before_rendering { equal(unresolved("Not a directory (os error 20)")) }
                }
                when the_site_root_is_below_an_unsearchable_directory {
                    let root = Root::BelowAnUnsearchableDirectory;
                    to fails_before_rendering { equal(unresolved("Permission denied (os error 13)")) }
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
                    to fails_before_rendering { equal(unresolved("Not a directory (os error 20)")) }
                }
                when the_site_root_is_below_an_unsearchable_directory {
                    let root = Root::BelowAnUnsearchableDirectory;
                    to fails_before_rendering { equal(unresolved("Permission denied (os error 13)")) }
                }
            }
        }
    }
}
