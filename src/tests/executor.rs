use super::*;
use lets_expect::lets_expect;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};

// ----- executor one-shot initialization: regression pins -----------
// The executor installation is process-global, and every test in this
// binary shares it, so the leaf pins a *stable result pair*, not the result
// of a fresh installation. `any_spawner::ExecutorError` derives no
// `PartialEq`, so the pair is matched with `match_pattern!`, not `equal`.

// Invariant: `try_init_executor()` is idempotent — two consecutive calls
// return the same outcome (both `Ok`, or both `AlreadySet`); they can
// never disagree. The subject is the ATOMIC pair, because the property
// is a relationship between the two calls and `lets_expect` re-runs the
// subject once per `to` block.
lets_expect! {
    expect((crate::try_init_executor(), crate::try_init_executor())) as repeated_executor_init {
        to produces_a_stable_result_pair {
            match_pattern!(
                (Ok(()), Ok(()))
                    | (
                        Err(any_spawner::ExecutorError::AlreadySet),
                        Err(any_spawner::ExecutorError::AlreadySet),
                    )
            ),
            not_match_pattern!((Ok(()), Err(_))),
            not_match_pattern!((Err(_), Ok(()))),
        }
    }
}

// ----- the route walk of `generate_route_list*` ------------------------

// An app that spawns no task.
#[component]
fn Empty() -> impl IntoView {
    provide_meta_context();
    view! { <h1>"empty"</h1> }
}

// Walks an app that spawns no task, two times. The test that `lets_expect!`
// generates is a plain `#[test]`, not `#[ntex::test]`, so no ntex runtime runs
// on its thread.
fn generate_routes_without_a_ntex_runtime() {
    let _routes = gen_route_list(Empty);
    let _routes2 = gen_route_list(Empty);
}

lets_expect! {
    expect(generate_routes_without_a_ntex_runtime()) as route_generation_without_a_ntex_runtime {
        to not_panic
    }
}

// Characteristics: what the app starts while it is walked (`WalkWork`) and
// whether an ntex runtime runs on the calling thread (`WalkRuntime`). The
// caller holds an Owner that provides `WalkMarker(41)`; each run observes,
// after the call returned or a panic left it, what is left of the walk.

/// What the app starts while `generate_route_list` walks it, outside its
/// routes.
#[derive(Clone, Copy)]
enum WalkWork {
    /// Nothing.
    Nothing,
    /// A task of `leptos::task::spawn` that waits forever.
    Task,
    /// A task of `leptos::task::spawn_local` that waits forever.
    LocalTask,
    /// A task of `leptos::task::spawn_local` that waits forever, spawned
    /// under an Owner nested in the Owner that the app runs under.
    LocalTaskUnderANestedOwner,
    /// A `Resource` whose loader waits forever.
    Resource,
    /// A task of `Server::spawn` of `NtexServerFnBackend` that waits forever.
    ServerTask,
    /// An `on_cleanup` hook that starts a task of `leptos::task::spawn_local`
    /// that waits forever.
    TaskFromACleanupHook,
    /// An `on_cleanup` hook that panics.
    PanickingCleanupHook,
    /// A panic of the app.
    Panic,
    /// A task of `leptos::task::spawn_local` that waits forever, then a panic
    /// of the app.
    TaskThenPanic,
}

/// Whether an ntex runtime runs on the thread that calls
/// `generate_route_list`.
#[derive(Clone, Copy)]
enum WalkRuntime {
    Running,
    Absent,
}

/// The context that the Owner of the caller provides.
#[derive(Clone, Copy)]
struct WalkMarker(u8);

/// What is left after `generate_route_list` returned, or a panic left it.
#[derive(Debug, PartialEq)]
struct AfterTheWalk {
    /// The `WalkMarker` that the Owner current afterwards reads.
    caller_context: Option<u8>,
    /// Whether a value that the work started in the walk holds is alive.
    work_alive: bool,
    /// Whether the router of this thread still collects routes.
    router_collecting: bool,
    /// The text of the panic that left the call.
    escaped: Option<String>,
    /// The boundaries at which the adapter reported the panic of the work.
    reports: Vec<crate::owner::Boundary>,
}

/// The text of the panic of `work`, one per cell.
fn walk_panic_text(work: WalkWork, runtime: WalkRuntime) -> Option<&'static str> {
    match (work, runtime) {
        (WalkWork::PanickingCleanupHook, WalkRuntime::Running) => {
            Some("a cleanup hook of the route walk panicked on a runtime")
        }
        (WalkWork::PanickingCleanupHook, WalkRuntime::Absent) => {
            Some("a cleanup hook of the route walk panicked without a runtime")
        }
        (WalkWork::Panic, WalkRuntime::Running) => Some("the walked app panicked on a runtime"),
        (WalkWork::Panic, WalkRuntime::Absent) => Some("the walked app panicked without a runtime"),
        (WalkWork::TaskThenPanic, WalkRuntime::Running) => {
            Some("the walked app panicked after a task on a runtime")
        }
        (WalkWork::TaskThenPanic, WalkRuntime::Absent) => {
            Some("the walked app panicked after a task without a runtime")
        }
        _ => None,
    }
}

/// A future that holds a value of the work until it is dropped.
fn held_forever(probes: &Arc<Mutex<Vec<Weak<()>>>>) -> impl Future<Output = ()> + Send + use<> {
    let probe = Arc::new(());
    probes.lock().unwrap().push(Arc::downgrade(&probe));
    async move {
        let _probe = probe;
        std::future::pending::<()>().await
    }
}

fn walked_app(
    work: WalkWork,
    panic_text: Option<&'static str>,
    probes: Arc<Mutex<Vec<Weak<()>>>>,
) -> impl IntoView {
    match work {
        WalkWork::Nothing => {}
        WalkWork::Task => leptos::task::spawn(held_forever(&probes)),
        WalkWork::LocalTask | WalkWork::TaskThenPanic => {
            leptos::task::spawn_local(held_forever(&probes))
        }
        WalkWork::LocalTaskUnderANestedOwner => {
            Owner::new().with(|| leptos::task::spawn_local(held_forever(&probes)))
        }
        WalkWork::Resource => {
            let loader = probes.clone();
            let _ = Resource::new(|| (), move |_| held_forever(&loader));
        }
        WalkWork::ServerTask => {
            <crate::NtexServerFnBackend as server_fn::server::Server<ServerFnError>>::spawn(
                held_forever(&probes),
            )
            .expect("the backend spawns the task");
        }
        WalkWork::TaskFromACleanupHook => {
            let hook = probes.clone();
            on_cleanup(move || leptos::task::spawn_local(held_forever(&hook)));
        }
        WalkWork::PanickingCleanupHook | WalkWork::Panic => {}
    }
    // The panics are resumed, so that they print nothing.
    match (work, panic_text) {
        (WalkWork::PanickingCleanupHook, Some(text)) => {
            on_cleanup(move || std::panic::resume_unwind(Box::new(text)))
        }
        (WalkWork::Panic | WalkWork::TaskThenPanic, Some(text)) => {
            std::panic::resume_unwind(Box::new(text))
        }
        _ => {}
    }
    view! { <p>"walked"</p> }
}

fn after_the_walk(work: WalkWork, runtime: WalkRuntime) -> AfterTheWalk {
    let panic_text = walk_panic_text(work, runtime);
    let observe = move || {
        let probes = Arc::new(Mutex::new(Vec::<Weak<()>>::new()));
        let caller = Owner::new();
        caller.set();
        provide_context(WalkMarker(41));
        let app_probes = probes.clone();
        let escaped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gen_route_list(move || walked_app(work, panic_text, app_probes.clone()))
        }))
        .err()
        .map(|payload| {
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_default()
        });
        let after = AfterTheWalk {
            caller_context: use_context::<WalkMarker>().map(|marker| marker.0),
            work_alive: probes
                .lock()
                .unwrap()
                .iter()
                .any(|probe| probe.upgrade().is_some()),
            router_collecting: leptos_router::RouteList::is_generating(),
            escaped,
            reports: panic_text.map_or_else(Vec::new, crate::owner::journal::reports_of),
        };
        caller.unset();
        after
    };
    match runtime {
        WalkRuntime::Running => super::run_ntex(async move { observe() }),
        WalkRuntime::Absent => super::support::panics::under(0, observe),
    }
}

lets_expect! {
    expect(after_the_walk(work, runtime)) as what_the_route_walk_leaves {
        let runtime = WalkRuntime::Running;
        let work = WalkWork::Nothing;

        to restores_the_owner_of_the_caller_and_leaves_nothing {
            equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
        }
        when the_app_spawns_a_task {
            let work = WalkWork::Task;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when the_app_spawns_a_local_task {
            let work = WalkWork::LocalTask;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
            let work = WalkWork::LocalTaskUnderANestedOwner;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when the_app_creates_a_resource {
            let work = WalkWork::Resource;
            to destroys_the_loader_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when the_app_spawns_a_task_of_the_server_function_backend {
            let work = WalkWork::ServerTask;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when a_cleanup_hook_of_the_app_spawns_a_task {
            let work = WalkWork::TaskFromACleanupHook;
            to destroys_the_task_where_it_is_spawned {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
        }
        when a_cleanup_hook_of_the_app_panics {
            let work = WalkWork::PanickingCleanupHook;
            to reports_the_panic_once_and_returns {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![crate::owner::Boundary::Destructor] })
            }
        }
        when the_app_panics {
            let work = WalkWork::Panic;
            to lets_the_panic_reach_the_caller_unreported_after_restoring_the_owner_and_the_router {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: Some("the walked app panicked on a runtime".to_owned()), reports: vec![] })
            }
        }
        when the_app_spawns_a_task_and_panics {
            let work = WalkWork::TaskThenPanic;
            to destroys_the_task_before_the_panic_reaches_the_caller {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: Some("the walked app panicked after a task on a runtime".to_owned()), reports: vec![] })
            }
        }

        when no_runtime_runs_on_the_thread {
            let runtime = WalkRuntime::Absent;

            to restores_the_owner_of_the_caller_and_leaves_nothing {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
            }
            when the_app_spawns_a_task {
                let work = WalkWork::Task;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when the_app_spawns_a_local_task {
                let work = WalkWork::LocalTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
                let work = WalkWork::LocalTaskUnderANestedOwner;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when the_app_creates_a_resource {
                let work = WalkWork::Resource;
                to destroys_the_loader_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when the_app_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when a_cleanup_hook_of_the_app_spawns_a_task {
                let work = WalkWork::TaskFromACleanupHook;
                to destroys_the_task_where_it_is_spawned {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![] })
                }
            }
            when a_cleanup_hook_of_the_app_panics {
                let work = WalkWork::PanickingCleanupHook;
                to reports_the_panic_once_and_returns {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: None, reports: vec![crate::owner::Boundary::Destructor] })
                }
            }
            when the_app_panics {
                let work = WalkWork::Panic;
                to lets_the_panic_reach_the_caller_unreported_after_restoring_the_owner_and_the_router {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: Some("the walked app panicked without a runtime".to_owned()), reports: vec![] })
                }
            }
            when the_app_spawns_a_task_and_panics {
                let work = WalkWork::TaskThenPanic;
                to destroys_the_task_before_the_panic_reaches_the_caller {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, router_collecting: false, escaped: Some("the walked app panicked after a task without a runtime".to_owned()), reports: vec![] })
                }
            }
        }
    }
}

// What `generate_route_list*` relies on in `leptos_router`: a call of
// `RouteList::generate` over `()` clears the route-collection flag that a
// walk left set when its app panicked, and takes the list that the router
// registered, so a later call finds none.

/// What the route-collection state of the router of this thread is left in.
#[derive(Clone, Copy)]
enum RouterLeft {
    /// A walk whose app panicked.
    AbortedWalk,
    /// A walk whose app panicked after the router registered a list.
    AbortedWalkWithARegisteredList,
}

/// Whether the router collects routes, and whether `RouteList::generate`
/// finds a registered list, after `reset` calls of `RouteList::generate`
/// over `()`.
fn router_state(left: RouterLeft, resets: usize) -> (bool, bool) {
    use leptos_router::RouteList;
    // Each `RouteList::generate` is a walk, serialized as the walks of
    // `gen_route_list` are.
    let _guard = super::gen_write_guard();
    let walk = std::panic::catch_unwind(move || {
        RouteList::generate(move || -> () {
            if matches!(left, RouterLeft::AbortedWalkWithARegisteredList) {
                RouteList::register(RouteList::from(Vec::new()));
            }
            std::panic::resume_unwind(Box::new("the walked app stops"))
        })
    });
    assert!(walk.is_err(), "the fixture walk must not finish");
    for _ in 0..resets {
        let _ = RouteList::generate(|| ());
    }
    let collecting = RouteList::is_generating();
    (collecting, RouteList::generate(|| ()).is_some())
}

lets_expect! {
    expect(router_state(left, resets)) as the_route_collection_state_of_leptos_router {
        let left = RouterLeft::AbortedWalk;
        let resets = 1;

        to is_cleared_by_a_walk_of_the_unit_view { equal((false, false)) }
        when no_walk_of_the_unit_view_follows {
            let resets = 0;
            to stays_collecting { equal((true, false)) }
        }
        when the_router_registered_a_list {
            let left = RouterLeft::AbortedWalkWithARegisteredList;
            to is_cleared_by_a_walk_of_the_unit_view { equal((false, false)) }
            when no_walk_of_the_unit_view_follows {
                let resets = 0;
                to stays_collecting_and_keeps_the_list { equal((true, true)) }
            }
        }
    }
}
