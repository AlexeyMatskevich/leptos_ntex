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
    let _routes = crate::generate_route_list(Empty);
    let _routes2 = crate::generate_route_list(Empty);
}

lets_expect! {
    expect(generate_routes_without_a_ntex_runtime()) as route_generation_without_a_ntex_runtime {
        to not_panic
    }
}

// Characteristics: what the app starts while it is walked (`WalkWork`),
// whether an ntex runtime runs on the calling thread (`WalkRuntime`), and
// which function walks it (`WalkCall`). The caller holds an Owner that
// provides `WalkMarker(41)`; each run observes, after the call returned or a
// panic left it, what is left of the walk, and, where the work spawns a task
// that holds a probe, whether that task is alive as the call that spawned it
// returns. `WalkCall` varies only for the work whose end the documentation
// places before the function returns, the tasks that the walk keeps and a
// cleanup hook that panics: a task spawned while the walk ends is observed
// where it is spawned, and an app that panics returns no generator.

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
    /// An `on_cleanup` hook that starts a task of `Server::spawn` of
    /// `NtexServerFnBackend` that waits forever.
    ServerTaskFromACleanupHook,
    /// A task of `leptos::task::spawn_local` that waits forever and whose
    /// future, when it is destroyed, starts a task of
    /// `leptos::task::spawn_local` that waits forever.
    TaskFromTheDestructorOfALocalTask,
    /// A task of `leptos::task::spawn_local` that waits forever and whose
    /// future, when it is destroyed, starts a task of `Server::spawn` that
    /// waits forever.
    ServerTaskFromTheDestructorOfALocalTask,
    /// A task of `Server::spawn` that waits forever and whose future, when it
    /// is destroyed, starts a task of `leptos::task::spawn_local` that waits
    /// forever.
    TaskFromTheDestructorOfAServerTask,
    /// A task of `Server::spawn` that waits forever and whose future, when it
    /// is destroyed, starts a task of `Server::spawn` that waits forever.
    ServerTaskFromTheDestructorOfAServerTask,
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

/// The function that walks the app.
#[derive(Clone, Copy)]
enum WalkCall {
    /// `generate_route_list`, which drops the `StaticRouteGenerator` of the
    /// walk before it returns.
    RouteList,
    /// `generate_route_list_with_ssg`; the `StaticRouteGenerator` that it
    /// returns is kept until what is left of the walk is observed, and
    /// dropped then.
    WithTheGeneratorKept,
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
    /// For each task that the work spawns with a probe, in order, whether
    /// the probe was alive as the call that spawned the task returned.
    alive_where_spawned: Vec<bool>,
    /// Whether the router of this thread still collects routes.
    router_collecting: bool,
    /// The text of the panic that left the call.
    escaped: Option<String>,
    /// The text of a panic that dropping the kept generator let out, after
    /// the rest was observed.
    escaped_the_generator: Option<String>,
    /// The boundaries at which the adapter reported the panic of the work.
    reports: Vec<crate::owner::Boundary>,
    /// What each call of `Server::spawn` in the work returned, in order.
    answers: Vec<Result<(), ServerFnError>>,
}

/// The answer of `Server::spawn` to a task that is spawned while a reactive
/// scope of the adapter ends on its thread.
fn not_started() -> Result<(), ServerFnError> {
    Err(ServerFnError::ServerError(
        "Server::spawn did not start the task: it was called while the adapter ends a reactive scope on this thread".to_owned(),
    ))
}

/// What the work records while it is walked.
#[derive(Clone, Default)]
struct WalkProbes {
    /// The values that the work holds.
    held: Arc<Mutex<Vec<Weak<()>>>>,
    /// See [`AfterTheWalk::alive_where_spawned`].
    alive_where_spawned: Arc<Mutex<Vec<bool>>>,
    /// See [`AfterTheWalk::answers`].
    answers: Arc<Mutex<Vec<Result<(), ServerFnError>>>>,
}

impl WalkProbes {
    /// A future that holds a new value of the work until it is dropped, and
    /// a weak handle of that value.
    fn held_forever(&self) -> (impl Future<Output = ()> + Send + use<>, Weak<()>) {
        let probe = Arc::new(());
        let weak = Arc::downgrade(&probe);
        self.held.lock().unwrap().push(weak.clone());
        let future = async move {
            let _probe = probe;
            std::future::pending::<()>().await
        };
        (future, weak)
    }

    /// Records, as the call that spawned its task returned, whether `probe`
    /// is alive.
    fn spawned(&self, probe: &Weak<()>) {
        let alive = probe.upgrade().is_some();
        self.alive_where_spawned.lock().unwrap().push(alive);
    }

    /// Starts a task of `leptos::task::spawn` that holds a probe.
    fn spawn_held(&self) {
        let (task, probe) = self.held_forever();
        leptos::task::spawn(task);
        self.spawned(&probe);
    }

    /// Starts a task of `leptos::task::spawn_local` that holds a probe.
    fn spawn_local_held(&self) {
        let (task, probe) = self.held_forever();
        leptos::task::spawn_local(task);
        self.spawned(&probe);
    }

    /// Starts a task of `Server::spawn` that holds a probe and records the
    /// answer of the call.
    fn server_spawn_held(&self) {
        let (task, probe) = self.held_forever();
        let answer =
            <crate::NtexServerFnBackend as server_fn::server::Server<ServerFnError>>::spawn(task);
        self.spawned(&probe);
        self.answers.lock().unwrap().push(answer);
    }

    /// Starts a task of `Server::spawn` that runs `then` when its future is
    /// destroyed, and records the answer of the call.
    fn server_spawn_calling_when_destroyed(&self, then: impl FnOnce() + Send + 'static) {
        let answer =
            <crate::NtexServerFnBackend as server_fn::server::Server<ServerFnError>>::spawn(
                calls_when_destroyed(then),
            );
        self.answers.lock().unwrap().push(answer);
    }
}

/// Calls its closure when it is dropped.
struct WhenDropped(Option<Box<dyn FnOnce() + Send>>);

impl Drop for WhenDropped {
    fn drop(&mut self) {
        if let Some(then) = self.0.take() {
            then();
        }
    }
}

/// A future that waits forever and, when it is destroyed, calls `then`.
fn calls_when_destroyed(then: impl FnOnce() + Send + 'static) -> impl Future<Output = ()> + Send {
    let guard = WhenDropped(Some(Box::new(then)));
    async move {
        let _guard = guard;
        std::future::pending::<()>().await
    }
}

/// The text of the panic of `work`, one per cell.
fn walk_panic_text(work: WalkWork, runtime: WalkRuntime, call: WalkCall) -> Option<&'static str> {
    let text = match (work, runtime) {
        (WalkWork::PanickingCleanupHook, WalkRuntime::Running) => [
            "a cleanup hook of the route walk panicked on a runtime",
            "a cleanup hook of the route walk panicked on a runtime with the generator kept",
        ],
        (WalkWork::PanickingCleanupHook, WalkRuntime::Absent) => [
            "a cleanup hook of the route walk panicked without a runtime",
            "a cleanup hook of the route walk panicked without a runtime with the generator kept",
        ],
        (WalkWork::Panic, WalkRuntime::Running) => [
            "the walked app panicked on a runtime",
            "the walked app panicked on a runtime with the generator kept",
        ],
        (WalkWork::Panic, WalkRuntime::Absent) => [
            "the walked app panicked without a runtime",
            "the walked app panicked without a runtime with the generator kept",
        ],
        (WalkWork::TaskThenPanic, WalkRuntime::Running) => [
            "the walked app panicked after a task on a runtime",
            "the walked app panicked after a task on a runtime with the generator kept",
        ],
        (WalkWork::TaskThenPanic, WalkRuntime::Absent) => [
            "the walked app panicked after a task without a runtime",
            "the walked app panicked after a task without a runtime with the generator kept",
        ],
        _ => return None,
    };
    Some(match call {
        WalkCall::RouteList => text[0],
        WalkCall::WithTheGeneratorKept => text[1],
    })
}

/// The text of a panic payload.
fn payload_text(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

fn walked_app(
    work: WalkWork,
    panic_text: Option<&'static str>,
    probes: WalkProbes,
) -> impl IntoView {
    match work {
        WalkWork::Nothing => {}
        WalkWork::Task => probes.spawn_held(),
        WalkWork::LocalTask | WalkWork::TaskThenPanic => probes.spawn_local_held(),
        WalkWork::LocalTaskUnderANestedOwner => Owner::new().with(|| probes.spawn_local_held()),
        WalkWork::Resource => {
            let loader = probes.clone();
            let _ = Resource::new(|| (), move |_| loader.held_forever().0);
        }
        WalkWork::ServerTask => probes.server_spawn_held(),
        WalkWork::TaskFromACleanupHook => {
            let hook = probes.clone();
            on_cleanup(move || hook.spawn_local_held());
        }
        WalkWork::ServerTaskFromACleanupHook => {
            let hook = probes.clone();
            on_cleanup(move || hook.server_spawn_held());
        }
        WalkWork::TaskFromTheDestructorOfALocalTask => {
            let then = probes.clone();
            leptos::task::spawn_local(calls_when_destroyed(move || then.spawn_local_held()));
        }
        WalkWork::ServerTaskFromTheDestructorOfALocalTask => {
            let then = probes.clone();
            leptos::task::spawn_local(calls_when_destroyed(move || then.server_spawn_held()));
        }
        WalkWork::TaskFromTheDestructorOfAServerTask => {
            let then = probes.clone();
            probes.server_spawn_calling_when_destroyed(move || then.spawn_local_held());
        }
        WalkWork::ServerTaskFromTheDestructorOfAServerTask => {
            let then = probes.clone();
            probes.server_spawn_calling_when_destroyed(move || then.server_spawn_held());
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

fn after_the_walk(work: WalkWork, runtime: WalkRuntime, call: WalkCall) -> AfterTheWalk {
    let panic_text = walk_panic_text(work, runtime, call);
    let observe = move || {
        let probes = WalkProbes::default();
        let caller = Owner::new();
        caller.set();
        provide_context(WalkMarker(41));
        let app_probes = probes.clone();
        let app = move || walked_app(work, panic_text, app_probes.clone());
        let walk = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match call {
            WalkCall::RouteList => {
                let _routes = crate::generate_route_list(app);
                None
            }
            WalkCall::WithTheGeneratorKept => Some(crate::generate_route_list_with_ssg(app).1),
        }));
        let (generator, escaped) = match walk {
            Ok(generator) => (generator, None),
            Err(payload) => (None, Some(payload_text(payload))),
        };
        let mut after = AfterTheWalk {
            caller_context: use_context::<WalkMarker>().map(|marker| marker.0),
            work_alive: probes
                .held
                .lock()
                .unwrap()
                .iter()
                .any(|probe| probe.upgrade().is_some()),
            alive_where_spawned: std::mem::take(&mut *probes.alive_where_spawned.lock().unwrap()),
            router_collecting: leptos_router::RouteList::is_generating(),
            escaped,
            escaped_the_generator: None,
            reports: panic_text.map_or_else(Vec::new, crate::owner::journal::reports_of),
            answers: std::mem::take(&mut *probes.answers.lock().unwrap()),
        };
        after.escaped_the_generator =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(generator)))
                .err()
                .map(payload_text);
        caller.unset();
        after
    };
    match runtime {
        WalkRuntime::Running => super::support::runtime::run(move || async move { observe() }),
        WalkRuntime::Absent => super::support::panics::under(0, observe),
    }
}

lets_expect! {
    expect(after_the_walk(work, runtime, call)) as what_the_route_walk_leaves {
        let runtime = WalkRuntime::Running;
        let call = WalkCall::RouteList;
        let work = WalkWork::Nothing;

        to restores_the_owner_of_the_caller_and_leaves_nothing {
            equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
        }
        when the_app_spawns_a_task {
            let work = WalkWork::Task;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_app_spawns_a_local_task {
            let work = WalkWork::LocalTask;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
            let work = WalkWork::LocalTaskUnderANestedOwner;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_app_creates_a_resource {
            let work = WalkWork::Resource;
            to destroys_the_loader_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_app_spawns_a_task_of_the_server_function_backend {
            let work = WalkWork::ServerTask;
            to destroys_the_task_before_returning {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
            }
        }
        when a_cleanup_hook_of_the_app_spawns_a_task {
            let work = WalkWork::TaskFromACleanupHook;
            to destroys_the_task_where_it_is_spawned {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when a_cleanup_hook_of_the_app_spawns_a_task_of_the_server_function_backend {
            let work = WalkWork::ServerTaskFromACleanupHook;
            to destroys_the_task_and_answers_that_it_was_not_started {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![not_started()] })
            }
        }
        when the_destructor_of_a_kept_local_task_spawns_a_task {
            let work = WalkWork::TaskFromTheDestructorOfALocalTask;
            to destroys_the_task_where_it_is_spawned {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_destructor_of_a_kept_local_task_spawns_a_task_of_the_server_function_backend {
            let work = WalkWork::ServerTaskFromTheDestructorOfALocalTask;
            to destroys_the_task_and_answers_that_it_was_not_started {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![not_started()] })
            }
        }
        when the_destructor_of_a_kept_server_task_spawns_a_task {
            let work = WalkWork::TaskFromTheDestructorOfAServerTask;
            to destroys_the_task_where_it_is_spawned {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
            }
        }
        when the_destructor_of_a_kept_server_task_spawns_a_task_of_the_server_function_backend {
            let work = WalkWork::ServerTaskFromTheDestructorOfAServerTask;
            to destroys_the_task_and_answers_that_it_was_not_started {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(()), not_started()] })
            }
        }
        when a_cleanup_hook_of_the_app_panics {
            let work = WalkWork::PanickingCleanupHook;
            to reports_the_panic_once_and_returns {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![crate::owner::Boundary::Destructor], answers: vec![] })
            }
        }
        when the_app_panics {
            let work = WalkWork::Panic;
            to lets_the_panic_reach_the_caller_unreported_after_restoring_the_owner_and_the_router {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: Some("the walked app panicked on a runtime".to_owned()), escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_app_spawns_a_task_and_panics {
            let work = WalkWork::TaskThenPanic;
            to destroys_the_task_before_the_panic_reaches_the_caller {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: Some("the walked app panicked after a task on a runtime".to_owned()), escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
        }
        when the_generator_of_the_walk_is_kept_past_the_return {
            let call = WalkCall::WithTheGeneratorKept;

            to restores_the_owner_of_the_caller_and_leaves_nothing {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
            when the_app_spawns_a_task {
                let work = WalkWork::Task;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_local_task {
                let work = WalkWork::LocalTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
                let work = WalkWork::LocalTaskUnderANestedOwner;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_creates_a_resource {
                let work = WalkWork::Resource;
                to destroys_the_loader_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
                }
            }
            when a_cleanup_hook_of_the_app_panics {
                let work = WalkWork::PanickingCleanupHook;
                to reports_the_panic_once_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![crate::owner::Boundary::Destructor], answers: vec![] })
                }
            }
        }

        when no_runtime_runs_on_the_thread {
            let runtime = WalkRuntime::Absent;

            to restores_the_owner_of_the_caller_and_leaves_nothing {
                equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
            }
            when the_app_spawns_a_task {
                let work = WalkWork::Task;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_local_task {
                let work = WalkWork::LocalTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
                let work = WalkWork::LocalTaskUnderANestedOwner;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_creates_a_resource {
                let work = WalkWork::Resource;
                to destroys_the_loader_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTask;
                to destroys_the_task_before_returning {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
                }
            }
            when a_cleanup_hook_of_the_app_spawns_a_task {
                let work = WalkWork::TaskFromACleanupHook;
                to destroys_the_task_where_it_is_spawned {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when a_cleanup_hook_of_the_app_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTaskFromACleanupHook;
                to destroys_the_task_and_answers_that_it_was_not_started {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![not_started()] })
                }
            }
            when the_destructor_of_a_kept_local_task_spawns_a_task {
                let work = WalkWork::TaskFromTheDestructorOfALocalTask;
                to destroys_the_task_where_it_is_spawned {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_destructor_of_a_kept_local_task_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTaskFromTheDestructorOfALocalTask;
                to destroys_the_task_and_answers_that_it_was_not_started {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![not_started()] })
                }
            }
            when the_destructor_of_a_kept_server_task_spawns_a_task {
                let work = WalkWork::TaskFromTheDestructorOfAServerTask;
                to destroys_the_task_where_it_is_spawned {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
                }
            }
            when the_destructor_of_a_kept_server_task_spawns_a_task_of_the_server_function_backend {
                let work = WalkWork::ServerTaskFromTheDestructorOfAServerTask;
                to destroys_the_task_and_answers_that_it_was_not_started {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![false], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(()), not_started()] })
                }
            }
            when a_cleanup_hook_of_the_app_panics {
                let work = WalkWork::PanickingCleanupHook;
                to reports_the_panic_once_and_returns {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![crate::owner::Boundary::Destructor], answers: vec![] })
                }
            }
            when the_app_panics {
                let work = WalkWork::Panic;
                to lets_the_panic_reach_the_caller_unreported_after_restoring_the_owner_and_the_router {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: Some("the walked app panicked without a runtime".to_owned()), escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_app_spawns_a_task_and_panics {
                let work = WalkWork::TaskThenPanic;
                to destroys_the_task_before_the_panic_reaches_the_caller {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: Some("the walked app panicked after a task without a runtime".to_owned()), escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
            }
            when the_generator_of_the_walk_is_kept_past_the_return {
                let call = WalkCall::WithTheGeneratorKept;

                to restores_the_owner_of_the_caller_and_leaves_nothing {
                    equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                }
                when the_app_spawns_a_task {
                    let work = WalkWork::Task;
                    to destroys_the_task_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                    }
                }
                when the_app_spawns_a_local_task {
                    let work = WalkWork::LocalTask;
                    to destroys_the_task_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                    }
                }
                when the_app_spawns_a_local_task_under_an_owner_nested_in_its_own {
                    let work = WalkWork::LocalTaskUnderANestedOwner;
                    to destroys_the_task_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                    }
                }
                when the_app_creates_a_resource {
                    let work = WalkWork::Resource;
                    to destroys_the_loader_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![] })
                    }
                }
                when the_app_spawns_a_task_of_the_server_function_backend {
                    let work = WalkWork::ServerTask;
                    to destroys_the_task_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![true], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![], answers: vec![Ok(())] })
                    }
                }
                when a_cleanup_hook_of_the_app_panics {
                    let work = WalkWork::PanickingCleanupHook;
                    to reports_the_panic_once_before_returning {
                        equal(AfterTheWalk { caller_context: Some(41), work_alive: false, alive_where_spawned: vec![], router_collecting: false, escaped: None, escaped_the_generator: None, reports: vec![crate::owner::Boundary::Destructor], answers: vec![] })
                    }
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
    // Each `RouteList::generate` is a walk, which runs in the gate of the
    // walks of the adapter.
    crate::routes::walk_gate::exclusive(|| {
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
    })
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
