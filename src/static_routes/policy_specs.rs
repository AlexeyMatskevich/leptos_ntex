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
/// The demand of a work that waits for a render slot.
#[derive(Clone, Copy)]
enum SlotWait {
    /// A unit is free when the work asks.
    Free,
    /// Every unit is held when the work asks.
    Held,
    /// Every unit is held and the work asks twice before one returns.
    HeldTwice,
    /// Every unit is held and the work is gone before one returns.
    HeldAndGone,
}
/// Whether the first request took a unit, the registrations after it,
/// whether the return of the held unit woke the work, whether a unit could
/// be taken after that return, and the registrations left.
fn slot_wait(case: SlotWait) -> (bool, usize, bool, bool, usize) {
    let pool = PermitPool::new("renders", Some(1));
    let held = match case {
        SlotWait::Free => None,
        SlotWait::Held | SlotWait::HeldTwice | SlotWait::HeldAndGone => {
            Some(pool.acquire(1).unwrap())
        }
    };
    let wakes = Arc::new(WakeCount::default());
    let waker = futures::task::waker(wakes.clone());
    let mut wake = Some(Arc::new(futures::task::AtomicWaker::new()));
    wake.as_ref().unwrap().register(&waker);
    let first = pool.acquire_or_wait(wake.as_ref().unwrap());
    if matches!(case, SlotWait::HeldTwice) {
        assert!(pool.acquire_or_wait(wake.as_ref().unwrap()).is_err());
    }
    let taken_at_once = first.is_ok();
    drop(first);
    let registered = pool.state.lock().unwrap().pending.len();
    if matches!(case, SlotWait::HeldAndGone) {
        wake = None;
    }
    drop(held);
    let woken = wakes.0.load(Ordering::SeqCst) > 0;
    let taken_after = match &wake {
        Some(wake) => pool.acquire_or_wait(wake).is_ok(),
        None => pool.acquire(1).is_ok(),
    };
    let left = pool.state.lock().unwrap().pending.len();
    (taken_at_once, registered, woken, taken_after, left)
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

#[cfg(unix)]
#[derive(Clone, Copy)]
enum Binding {
    Initial,
    Repeated,
    Conflict,
    Started,
    OtherRoot,
}
#[cfg(unix)]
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
            listing.runtime.policy.lock().unwrap().start(&elsewhere);
        } else if !matches!(mode, Binding::Initial) {
            policy
                .configure_routes(std::slice::from_ref(&listing))
                .unwrap();
        }
        if matches!(mode, Binding::Started) {
            listing.runtime.policy.lock().unwrap().start(&root);
        }
        let supplied = if matches!(mode, Binding::Conflict) {
            &other
        } else {
            &policy
        };
        let result = supplied.configure_routes(std::slice::from_ref(&listing));
        let bound = listing.runtime.policy.lock().unwrap().bound(&root);
        let preserved = bound.is_some_and(|bound| Arc::ptr_eq(&bound.0, &policy.0));
        let expected = match mode {
            Binding::Initial | Binding::Repeated | Binding::OtherRoot => result.is_ok(),
            Binding::Conflict => matches!(result, Err(StaticPolicyError::ConflictingPolicy)),
            Binding::Started => matches!(result, Err(StaticPolicyError::AlreadyStarted)),
        };
        (expected, preserved)
    })
}

/// A policy can be opened where no ntex System is running, for example from a
/// build step; the blocking installation then runs inline.
#[cfg(unix)]
fn opened_outside_a_system() -> Result<(), String> {
    let root = crate::tests::temp_site_root("static_policy_no_system");
    futures::executor::block_on(StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new(),
    ))
    .map(|_| ())
    .map_err(|error| error.to_string())
}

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
    expect(slot_wait(case)) as a_work_waiting_for_a_render_slot {
        let case = SlotWait::Free;
        to takes_a_free_unit_without_registering { equal((true, 0, false, true, 0)) }
        when every_unit_is_held {
            let case = SlotWait::Held;
            to is_woken_by_the_returned_unit_and_takes_it { equal((false, 1, true, true, 0)) }
            when the_work_asks_again_before_a_unit_returns {
                let case = SlotWait::HeldTwice;
                to is_registered_once { equal((false, 1, true, true, 0)) }
            }
            when the_work_is_gone_before_a_unit_returns {
                let case = SlotWait::HeldAndGone;
                to leaves_no_registration { equal((false, 1, false, true, 0)) }
            }
        }
    }
    expect(poisoned_pool()) as a_permit_pool_whose_lock_was_poisoned {
        to keeps_counting_its_units { equal(Ok((true, 0))) }
    }
}

#[cfg(unix)]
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

#[cfg(not(unix))]
fn unsupported_platform() -> (bool, usize) {
    crate::tests::run_ntex(async {
        let root = crate::tests::temp_site_root("unsupported_static_policy");
        let result =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await;
        (
            matches!(
                result,
                Err(StaticPolicyError::Storage(
                    StaticStorageError::UnsupportedPlatform
                ))
            ),
            std::fs::read_dir(&*root).unwrap().count(),
        )
    })
}
#[cfg(not(unix))]
lets_expect! {
    expect(unsupported_platform()) as static_policy_platform {
        when capability_identity_is_unsupported {
            to refuses_installation_without_creating_control_state { equal((true, 0)) }
        }
    }
}

#[cfg(unix)]
lets_expect! {
    expect(opened_outside_a_system()) as static_policy_without_a_system {
        to installs_inline { equal(Ok(())) }
    }
}
