//! What ends when a task that application code spawned in a reactive scope
//! of the adapter panics after its first await, while that scope waits for
//! something that only a stop of the scope ends.
//!
//! The rows are the scopes, [`Scope`], each reached through its entry: a
//! request answered by a page of an `SsrMode::Async` route, a cache miss of
//! a page of a static route, a call of `StaticRouteGenerator::try_generate`
//! that renders that page and another page of its route, a call of `try_generate` whose
//! `prerender_params` spawns the task, one whose `prerender_params` spawns
//! the task that panics once the page of the path that they resolve renders,
//! with and without a policy bound to the generator, and a call of
//! `try_generate` whose `additional_context` callback spawns
//! the task. Each scope spawns the task through
//! `leptos::task::spawn_local`, which `NtexExecutor` runs, and through
//! `Server::spawn` of `NtexServerFnBackend`, [`Origin`]. Pruned:
//! - `try_generate` for the page of an `SsrMode::Async` route: it renders
//!   only static routes.
//! - A request in a scope of the calls of `try_generate` into the
//!   application: these scopes exist only while `try_generate` runs.
//!
//! A second subject is a panic of the application code of each scope of
//! static generation above itself, [`Origin::ThePlaceItself`]. Pruned for
//! that origin:
//! - The page of a request, whose panics `crate::tests::panic_boundary`
//!   specifies.
//! - The calls for a route whose page renders,
//!   [`Scope::RouteOfTryGenerateWhileItsPageRenders`]: the `prerender_params`
//!   that panic themselves have not resolved the path of a page, as
//!   [`Scope::CallsOfTryGenerate`] shows.
//!
//! A third subject is what such a panic does to the regeneration of a static
//! page with two regeneration functions, once the render that installs the
//! regeneration, [`Installer`], has ended: whether a request for the page
//! that comes once the panic happened is served the page on disk, and
//! whether the next event of each stream renders the page again. The rows are the application code that
//! spawns the task, [`Spawner`], through each [`Origin`] that spawns a task,
//! and the moment of the panic, [`Moment`], and that application code
//! panicking itself, [`Origin::ThePlaceItself`], at its own moment. A
//! render of the regeneration is the boundary row: the regeneration does not
//! hold the scope of that render. Pruned:
//! - A task spawned by a regeneration function, by a poll of its stream or
//!   by a render of the regeneration panicking while the page is published:
//!   the functions are called, their streams polled and the renders of the
//!   regeneration started by events of those streams after the page is
//!   published.
//! - The render that installs the regeneration panicking itself: that render
//!   fails, so it installs no regeneration, and the first two subjects give
//!   what its entry ends with.
//!
//! A fourth subject is a panic of a task spawned by a task that the first
//! regeneration function spawned through `leptos::task::spawn`, directly or
//! through one more such task, [`Depth`], while a task that the installing
//! render spawned through `Server::spawn` waits: whether that waiting task
//! runs to its end and whether the next event of each stream renders the
//! page again. The rows are how the panicking task is spawned, [`Last`],
//! what became of the scope of the first function before it was spawned,
//! [`FirstScope`], and which application code of the first function spawned
//! the first task, [`FirstTask`]. Pruned:
//! - The first poll of the stream as the spawner of the first task, beyond
//!   one row (the scope runs, [`Depth::One`], [`Last::SpawnLocal`]): a task
//!   spawned there panics with the outcome of a task spawned by the call of
//!   the function, as the third subject shows.
//! - A first task of `leptos::task::spawn_local`: no reactive Owner is
//!   current in its polls, so a task spawned there is in no scope.
//! - A first task of `Server::spawn`: it runs inside the scope of the
//!   function, as the documentation of `NtexServerFnBackend` says.
//! - A cache miss as the installing render: the scope of the function is the
//!   same, as the third subject shows.
//!
//! A fifth subject is a task of `Server::spawn` that keeps a scope of static
//! generation when application code of that scope starts it and then panics
//! itself, before the task is first polled: the view of a page, the
//! `prerender_params` of a route, the call of the `additional_context`
//! callback before the paths of the routes are resolved, and a regeneration
//! function, [`Keeper`], in the scope that each entry of static generation
//! starts, [`Trigger`], with what that entry ended with. Pruned:
//! - The `prerender_params` and the call of the callback for a cache miss or
//!   an event of a regeneration stream: only `try_generate` resolves the
//!   paths of a route and calls the callback outside the render of a page.
//! - A regeneration function for an event of a regeneration stream: a render
//!   that such an event starts calls no regeneration function.
//!
//! A sixth subject is a panic of the generation task of a static page for a
//! cache miss outside the reactive scopes of the application, which a test
//! hook of the adapter makes once the render of the page returned, in an app
//! that registers a `PanicResponse`.
//!
//! Each run takes a thread of its own, [`ran`]; a run that ends with a panic
//! is observed as the text of that panic: [`Ended::TheRunPanicked`] in the
//! first, second, fifth and sixth subjects, and `Err` in the third and
//! fourth.

use super::*;
use crate::owner::{Boundary, journal::reports_of};
use crate::register_leptos_routes;
use crate::static_routes::outcome_fixture::{Generated, PolicyErrorValue};
use leptos_router::static_routes::StaticParamsMap;
use lets_expect::*;
use ntex::web::{App as NtexApp, test};
use server_fn::server::Server;
use std::time::Duration;

/// The reactive scope in which the task is spawned, with the entry that
/// reaches it.
#[derive(Clone, Copy, Debug)]
enum Scope {
    /// The page of an `SsrMode::Async` route, for a request.
    PageOfARequest,
    /// The page of a static route, for a cache miss.
    StaticPageOfACacheMiss,
    /// The page of a static route, for `try_generate`, which also generates
    /// the page of another path of the route, whose render does not spawn
    /// the task.
    StaticPageOfTryGenerate,
    /// The `prerender_params` of a static route, for `try_generate`; the
    /// app has a static route without parameters before that route and
    /// another after it.
    CallsOfTryGenerate,
    /// The call of the `additional_context` callback of `try_generate` that
    /// comes before the paths of its routes are resolved; the app has a
    /// static route without parameters and, when the callback panics itself,
    /// a static route with an optional parameter, whose paths are then not
    /// resolved.
    ContextOfTryGenerate,
    /// The `prerender_params` of a static route, for `try_generate`, which
    /// resolve one path and spawn the task, which panics once the page of
    /// that path renders.
    RouteOfTryGenerateWhileItsPageRenders,
    /// The same, for a generator bound to a policy, under which
    /// `try_generate` waits for the render of each path in turn.
    RouteOfTryGenerateUnderAPolicyWhileItsPageRenders,
}

/// Where the panic begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// A task spawned through `leptos::task::spawn_local`, which
    /// `NtexExecutor` runs.
    Executor,
    /// A task spawned through `Server::spawn` of `NtexServerFnBackend`.
    ServerSpawn,
    /// The place of the scope that would spawn the task, itself.
    ThePlaceItself,
}

/// How the entry of a row ended.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ended {
    /// The request was answered with this status.
    Answered(u16),
    /// `try_generate` returned this, with its failures sorted.
    Generated(Generated),
    /// The entry did not end within the wait of the leaf.
    NotWithinTheWait,
    /// The run ended with a panic with this text.
    TheRunPanicked(String),
}

/// What a leaf observes.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    ended: Ended,
    /// The boundaries at which the adapter reported the panic.
    reports: Vec<Boundary>,
}

fn payload(scope: Scope, origin: Origin) -> String {
    format!("task panic scope: {scope:?} {origin:?}")
}

/// A future that is pending once, waking its task, and then ready.
async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(move |cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await
}

/// Spawns, as `origin` says, a task that panics with `payload` after its
/// first await, or panics with `payload` here for
/// [`Origin::ThePlaceItself`]; without the panic hook.
fn panic_from(origin: Origin, payload: String) {
    panic_after(origin, payload, yield_once());
}

/// Spawns, as `origin` says, a task that panics with `payload` once `after`
/// is ready, or panics with `payload` here for [`Origin::ThePlaceItself`];
/// without the panic hook.
fn panic_after(
    origin: Origin,
    payload: String,
    after: impl std::future::Future<Output = ()> + Send + 'static,
) {
    match origin {
        Origin::Executor => leptos::task::spawn_local(async move {
            after.await;
            std::panic::resume_unwind(Box::new(payload))
        }),
        Origin::ServerSpawn => {
            <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
                after.await;
                std::panic::resume_unwind(Box::new(payload))
            })
            .expect("the backend spawns the task");
        }
        Origin::ThePlaceItself => std::panic::resume_unwind(Box::new(payload)),
    }
}

/// A view that spawns the task of the row and then waits, under
/// `<Suspense>`, for a future that nothing completes.
fn waiting_page(origin: Origin, payload: String) -> AnyView {
    panic_from(origin, payload);
    pending_page()
}

/// A view that waits, under `<Suspense>`, for a future that nothing
/// completes.
fn pending_page() -> AnyView {
    view! {
        <Suspense fallback=|| "loading">
            {move || Suspend::new(async move {
                futures::future::pending::<()>().await;
                "never"
            })}
        </Suspense>
    }
    .into_any()
}

/// The app of [`Scope::PageOfARequest`]: the page `/p`.
#[component]
fn AsyncPageApp(origin: Origin, payload: String) -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/p")
                    ssr=SsrMode::Async
                    view=move || waiting_page(origin, payload.clone())
                />
            </Routes>
        </Router>
    }
}

/// The app of the rows of the page of a static route: the route `/:page`,
/// whose `prerender_params` resolve the page `/s`, whose view spawns the
/// task, and the page `/t`, whose view renders.
#[component]
fn StaticPageApp(origin: Origin, payload: String) -> impl IntoView {
    let pages = StaticRoute::new().prerender_params(|| async {
        let mut params = StaticParamsMap::new();
        params.insert("page", vec!["s".to_owned(), "t".to_owned()]);
        params
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/:page")
                    ssr=SsrMode::Static(pages)
                    view=move || {
                        let page = leptos_router::hooks::use_params_map()
                            .with_untracked(|params| params.get("page"));
                        if page.as_deref() == Some("s") {
                            waiting_page(origin, payload.clone())
                        } else {
                            "t".into_any()
                        }
                    }
                />
            </Routes>
        </Router>
    }
}

/// The app of [`Scope::CallsOfTryGenerate`]: `/a`, then `/g/:slug`, whose
/// `prerender_params` spawns the task and then waits for a future that
/// nothing completes, then `/o`.
#[component]
fn ParamsApp(origin: Origin, payload: String) -> impl IntoView {
    let params = StaticRoute::new().prerender_params(move || {
        let payload = payload.clone();
        async move {
            panic_from(origin, payload);
            futures::future::pending::<StaticParamsMap>().await
        }
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/a") ssr=SsrMode::Static(StaticRoute::new()) view=|| "a" />
                <Route path=path!("/g/:slug") ssr=SsrMode::Static(params) view=|| "g" />
                <Route path=path!("/o") ssr=SsrMode::Static(StaticRoute::new()) view=|| "o" />
            </Routes>
        </Router>
    }
}

/// The end of the task of [`Scope::RouteOfTryGenerateWhileItsPageRenders`]
/// that the page tells when it renders, and the end that the task waits on.
type Rendering = (
    std::sync::Arc<std::sync::Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
    std::sync::Arc<std::sync::Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
);

/// The app of [`Scope::RouteOfTryGenerateWhileItsPageRenders`]: `/h/:slug`,
/// whose `prerender_params` resolve the path `/h/x` and spawn the task,
/// which panics once the page renders; the page then waits for a future that
/// nothing completes.
#[component]
fn RenderingParamsApp(origin: Origin, payload: String, rendering: Rendering) -> impl IntoView {
    let (tells, waits) = rendering;
    let params = StaticRoute::new().prerender_params(move || {
        let payload = payload.clone();
        let rendered = waits.lock().unwrap().take();
        async move {
            if let Some(rendered) = rendered {
                panic_after(origin, payload, async move {
                    let _ = rendered.await;
                });
            }
            let mut params = StaticParamsMap::new();
            params.insert("slug", vec!["x".to_owned()]);
            params
        }
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/h/:slug")
                    ssr=SsrMode::Static(params)
                    view=move || {
                        let tell = tells.lock().unwrap().take();
                        if let Some(tell) = tell {
                            let _ = tell.send(());
                        }
                        pending_page()
                    }
                />
            </Routes>
        </Router>
    }
}

/// The app of [`Scope::ContextOfTryGenerate`] for a task: the page `/c`.
#[component]
fn ContextApp() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/c") ssr=SsrMode::Static(StaticRoute::new()) view=|| "c" />
            </Routes>
        </Router>
    }
}

/// The app of [`Scope::ContextOfTryGenerate`] for the place itself: the page
/// `/c` and the route `/o/:slug?`.
#[component]
fn ContextAppWithAnOptionalParameter() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/c") ssr=SsrMode::Static(StaticRoute::new()) view=|| "c" />
                <Route path=path!("/o/:slug?") ssr=SsrMode::Static(StaticRoute::new()) view=|| "o" />
            </Routes>
        </Router>
    }
}

/// The wait for the entry of a row: a quarter of the step deadline, so
/// that an entry that does not end leaves the run within its limit.
fn wait() -> Duration {
    let limits = support::runtime::limits_from(
        std::env::var_os(support::runtime::DEADLINE_VARIABLE).as_deref(),
    );
    Duration::from_millis(limits.step_ms / 4)
}

/// What `entry` ended with, or [`Ended::NotWithinTheWait`].
async fn ended_within(entry: impl std::future::Future<Output = Ended>) -> Ended {
    ntex::time::timeout(wait(), entry)
        .await
        .unwrap_or(Ended::NotWithinTheWait)
}

/// What the future that `run` makes returned, as `support::runtime::run`
/// runs it from a thread of its own, or the text of the panic that ended
/// the run.
fn ran<T: Send + 'static, F: std::future::Future<Output = T> + 'static>(
    run: impl FnOnce() -> F + Send + 'static,
) -> Result<T, String> {
    std::thread::spawn(move || support::runtime::run(run))
        .join()
        .map_err(|payload| {
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|text| (*text).to_owned())
                })
                .unwrap_or_else(|| "a payload that is not text".to_owned())
        })
}

fn panic_in_scope(scope: Scope, origin: Origin) -> Outcome {
    assert!(
        !matches!(origin, Origin::ThePlaceItself)
            || !matches!(
                scope,
                Scope::PageOfARequest
                    | Scope::RouteOfTryGenerateWhileItsPageRenders
                    | Scope::RouteOfTryGenerateUnderAPolicyWhileItsPageRenders
            ),
        "panic_in_scope is written for the rows of its table, where the place itself panics only \
         in a scope of static generation that does not wait for a page; revisit it for {scope:?} \
         {origin:?}"
    );
    let payload = payload(scope, origin);
    let panicking = payload.clone();
    let ended = ran(move || async move {
        let armed_payload = panicking.clone();
        let root = crate::tests::support::root::TempRoot::new("task_panic_scope");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let rendering: Rendering = {
            let (tell, wait) = futures::channel::oneshot::channel();
            (
                std::sync::Arc::new(std::sync::Mutex::new(Some(tell))),
                std::sync::Arc::new(std::sync::Mutex::new(Some(wait))),
            )
        };
        let app_fn = move || match scope {
            Scope::PageOfARequest => {
                view! { <AsyncPageApp origin payload=panicking.clone() /> }.into_any()
            }
            Scope::StaticPageOfACacheMiss | Scope::StaticPageOfTryGenerate => {
                view! { <StaticPageApp origin payload=panicking.clone() /> }.into_any()
            }
            Scope::CallsOfTryGenerate => {
                view! { <ParamsApp origin payload=panicking.clone() /> }.into_any()
            }
            Scope::ContextOfTryGenerate if origin == Origin::ThePlaceItself => {
                view! { <ContextAppWithAnOptionalParameter /> }.into_any()
            }
            Scope::ContextOfTryGenerate => view! { <ContextApp /> }.into_any(),
            Scope::RouteOfTryGenerateWhileItsPageRenders
            | Scope::RouteOfTryGenerateUnderAPolicyWhileItsPageRenders => view! {
                <RenderingParamsApp origin payload=panicking.clone() rendering=rendering.clone() />
            }
            .into_any(),
        };
        // The route walk calls the callback too; it is armed after the walk,
        // and spawns the task or panics at the first call after that.
        let armed = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let context = {
            let armed = armed.clone();
            move || {
                let payload = armed.lock().unwrap().take();
                if let Some(payload) = payload {
                    panic_from(origin, payload);
                }
            }
        };
        let (routes, generator) = match scope {
            Scope::ContextOfTryGenerate => {
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    app_fn.clone(),
                    None,
                    context,
                )
            }
            _ => crate::generate_route_list_with_ssg(app_fn.clone()),
        };
        if matches!(scope, Scope::ContextOfTryGenerate) {
            *armed.lock().unwrap() = Some(armed_payload);
        }
        if matches!(
            scope,
            Scope::RouteOfTryGenerateUnderAPolicyWhileItsPageRenders
        ) {
            let policy = crate::StaticRoutePolicy::open(
                &*root,
                crate::StaticStorageLimits::new(),
                crate::StaticWorkLimits::new(),
            )
            .await
            .expect("the policy opens");
            policy
                .configure_generator(&generator)
                .expect("the policy binds");
        }
        let ended = match scope {
            Scope::PageOfARequest | Scope::StaticPageOfACacheMiss => {
                let app = test::init_service(
                    NtexApp::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .configure(|cfg| {
                            register_leptos_routes(cfg, routes.clone(), app_fn.clone())
                        }),
                )
                .await;
                let target = match scope {
                    Scope::PageOfARequest => "/p",
                    _ => "/s",
                };
                ended_within(async {
                    let response =
                        test::call_service(&app, test::TestRequest::with_uri(target).to_request())
                            .await;
                    Ended::Answered(response.status().as_u16())
                })
                .await
            }
            Scope::StaticPageOfTryGenerate
            | Scope::CallsOfTryGenerate
            | Scope::ContextOfTryGenerate
            | Scope::RouteOfTryGenerateWhileItsPageRenders
            | Scope::RouteOfTryGenerateUnderAPolicyWhileItsPageRenders => {
                ended_within(generation_of(generator, &options)).await
            }
        };
        // A task that the entry spawned and that panics after it ended does
        // so before the run ends.
        support::runtime::settle().await;
        ended
    })
    .unwrap_or_else(Ended::TheRunPanicked);
    Outcome {
        ended,
        reports: reports_of(&payload),
    }
}

/// What `try_generate` of `generator` returned for `options`.
async fn generation_of(generator: crate::StaticRouteGenerator, options: &LeptosOptions) -> Ended {
    let mut generated = Generated::of(&generator.try_generate(options).await);
    if let Generated::Error { failures, .. } = &mut generated {
        failures.sort_by_key(|(path, error)| (path.clone(), format!("{error:?}")));
    }
    Ended::Generated(generated)
}

/// What `try_generate` returns with the report of `completed` paths.
fn reported(completed: usize) -> Ended {
    Ended::Generated(Generated::Report { completed })
}

/// What `try_generate` returns with `completed` paths and the failures
/// `rows`, sorted, each a path and the text of its [`StaticPolicyError::Render`].
///
/// [`StaticPolicyError::Render`]: crate::StaticPolicyError::Render
fn failed(completed: usize, rows: &[(&str, &str)]) -> Ended {
    Ended::Generated(Generated::Error {
        completed,
        failures: rows
            .iter()
            .map(|(path, text)| {
                (
                    (*path).to_owned(),
                    PolicyErrorValue::Render((*text).to_owned()),
                )
            })
            .collect(),
    })
}

/// The failure of the page `/s` whose render application code stopped.
const RENDER_OF_S: (&str, &str) = ("/s", "application code panicked while rendering /s");

/// The failure of the route `/g/:slug`, whose paths were not resolved.
const PATHS_OF_G: (&str, &str) = ("/g/{slug}", NOT_RESOLVED);

/// The failure of the path `/h/x`, whose generation `try_generate` did not
/// wait for.
const GENERATION_OF_H: (&str, &str) = (
    "/h/x",
    "try_generate did not wait for the generation of /h/x: application code panicked in a reactive scope of its calls into the application",
);

/// The text of the failure of a route whose paths were not resolved.
const NOT_RESOLVED: &str = "the paths of the route were not resolved: application code panicked in a reactive scope of the calls of try_generate into the application";

lets_expect! {
    expect(panic_in_scope(scope, origin)) as a_panic_of_a_task_spawned_in_a_reactive_scope {
        let origin = Origin::Executor;

        when the_scope_is_the_page_of_a_request {
            let scope = Scope::PageOfARequest;
            to answers_500_and_is_reported_once_by_the_task {
                equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to answers_500_and_is_reported_once_by_the_life_of_the_request {
                    equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_render_of_a_static_page_for_a_cache_miss {
            let scope = Scope::StaticPageOfACacheMiss;
            to answers_500_and_is_reported_once_by_the_task {
                equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to answers_500_and_is_reported_once_by_the_life_of_the_render {
                    equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_render_of_a_static_page_for_try_generate {
            let scope = Scope::StaticPageOfTryGenerate;
            to lists_the_path_among_the_failures_generates_the_other_path_of_the_route_and_is_reported_once_by_the_task {
                equal(Outcome { ended: failed(1, &[RENDER_OF_S]), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_the_path_among_the_failures_generates_the_other_path_of_the_route_and_is_reported_once_by_the_life_of_the_render {
                    equal(Outcome { ended: failed(1, &[RENDER_OF_S]), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_calls_of_try_generate_into_the_application_for_a_route {
            let scope = Scope::CallsOfTryGenerate;
            to lists_the_route_among_the_failures_generates_the_other_routes_and_is_reported_once_by_the_task {
                equal(Outcome { ended: failed(2, &[PATHS_OF_G]), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_the_route_among_the_failures_generates_the_other_routes_and_is_reported_once_by_the_life_of_the_calls {
                    equal(Outcome { ended: failed(2, &[PATHS_OF_G]), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_calls_of_try_generate_into_the_application_for_a_route_whose_page_renders {
            let scope = Scope::RouteOfTryGenerateWhileItsPageRenders;
            to lists_the_path_whose_generation_it_did_not_wait_for_and_is_reported_once_by_the_task {
                equal(Outcome { ended: failed(0, &[GENERATION_OF_H]), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_the_path_whose_generation_it_did_not_wait_for_and_is_reported_once_by_the_life_of_the_calls {
                    equal(Outcome { ended: failed(0, &[GENERATION_OF_H]), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_calls_of_try_generate_into_the_application_for_a_route_whose_page_renders_under_a_policy {
            let scope = Scope::RouteOfTryGenerateUnderAPolicyWhileItsPageRenders;
            to lists_the_path_whose_generation_it_did_not_wait_for_and_is_reported_once_by_the_task {
                equal(Outcome { ended: failed(0, &[GENERATION_OF_H]), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_the_path_whose_generation_it_did_not_wait_for_and_is_reported_once_by_the_life_of_the_calls {
                    equal(Outcome { ended: failed(0, &[GENERATION_OF_H]), reports: vec![Boundary::Life] })
                }
            }
        }

        when the_scope_is_the_call_of_the_context_callback_of_try_generate {
            let scope = Scope::ContextOfTryGenerate;
            to generates_each_path_and_is_reported_once_by_the_task {
                equal(Outcome { ended: reported(1), reports: vec![Boundary::Task] })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to generates_each_path_and_is_reported_once_by_the_life_of_the_call {
                    equal(Outcome { ended: reported(1), reports: vec![Boundary::Life] })
                }
            }
        }
    }

    expect(panic_in_scope(scope, origin)) as a_panic_of_the_application_code_of_a_scope_of_static_generation_itself {
        let origin = Origin::ThePlaceItself;

        when it_is_the_view_of_a_static_page_rendered_for_a_cache_miss {
            let scope = Scope::StaticPageOfACacheMiss;
            to answers_the_cache_miss_with_500_and_is_reported_once_by_the_life_of_the_render {
                equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Life] })
            }
        }
        when it_is_the_view_of_a_static_page_rendered_for_try_generate {
            let scope = Scope::StaticPageOfTryGenerate;
            to lists_the_path_among_the_failures_generates_the_other_path_of_the_route_and_is_reported_once_by_the_life_of_the_render {
                equal(Outcome { ended: failed(1, &[RENDER_OF_S]), reports: vec![Boundary::Life] })
            }
        }
        when it_is_the_prerender_params_of_a_route_for_try_generate {
            let scope = Scope::CallsOfTryGenerate;
            to lists_the_route_among_the_failures_generates_the_other_routes_and_is_reported_once_by_the_life_of_the_calls {
                equal(Outcome { ended: failed(2, &[PATHS_OF_G]), reports: vec![Boundary::Life] })
            }
        }
        when it_is_the_context_callback_of_try_generate {
            let scope = Scope::ContextOfTryGenerate;
            to lists_each_path_of_the_listing_of_each_route_among_the_failures_and_is_reported_once_by_the_life_of_the_call {
                equal(Outcome {
                    ended: failed(0, &[("/c", NOT_RESOLVED), ("/o", NOT_RESOLVED), ("/o/{slug}", NOT_RESOLVED)]),
                    reports: vec![Boundary::Life],
                })
            }
        }
    }
}

/// Which application code spawns the task that panics, in the rows of the
/// page `/regen/1` of a static route with two regeneration functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spawner {
    /// The render of the page that installs its regeneration.
    TheRender,
    /// The call of the first regeneration function of the page.
    TheFirstFunction,
    /// The first poll of the stream of the first regeneration function.
    TheFirstStream,
    /// The render of the page that an event of the first stream starts.
    ARenderOfTheRegeneration,
}

/// When the task panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moment {
    /// While the page that the installing render made is published, before
    /// the regeneration streams of the page are installed.
    WhileThePageIsPublished,
    /// Once both regeneration streams of the page were polled, after the
    /// render that the spawner made when it is a render.
    OnceTheStreamsRun,
}

/// The render that installs the regeneration of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Installer {
    /// `try_generate` renders the page.
    Startup,
    /// A request for the page, which is not on disk, renders it.
    CacheMiss,
}

/// What the next event of a regeneration stream does after the panic.
#[derive(Debug, PartialEq, Eq)]
enum NextEvent {
    /// A render of the page that the event started began within the wait of
    /// the leaf.
    RendersThePage,
    /// The stream was first polled, then dropped before the event.
    StreamDropped,
    /// The stream was dropped without its first poll.
    StreamDroppedUnpolled,
    /// The stream was neither polled nor dropped within the wait of the
    /// leaf.
    StreamNotInstalled,
    /// No render of the page that the event started began within the wait
    /// of the leaf.
    NoRenderWithinTheWait,
}

/// An event that the fixture sends to a regeneration stream. A render of
/// the page names the events that its streams yielded before it began, so a
/// wait for the render that an event started is not met by a render with
/// another cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The event of the first stream that starts the render of
    /// [`Spawner::ARenderOfTheRegeneration`].
    TheBoundary,
    /// The event of the first stream after the panic.
    OfTheFirstStream,
    /// The event of the second stream after the panic.
    OfTheSecondStream,
}

/// What a leaf of the regeneration observes.
#[derive(Debug, PartialEq, Eq)]
struct Regenerated {
    /// What the entry of the installing render ended with: what
    /// `try_generate` returned, or the status of the answer to the cache
    /// miss.
    installed: Ended,
    /// The page is on disk once the installing render has ended.
    published: bool,
    /// Whether the page on disk is served to a request for it that comes
    /// once the panic happened, before the events that follow it: the answer,
    /// and whether the request began a render of the page.
    served_after_the_panic: Served,
    /// What the event of the first stream that is to start the render of
    /// [`Spawner::ARenderOfTheRegeneration`] did, before the panic; `None`
    /// for the rows of the other spawners, which send no such event.
    boundary: Option<NextEvent>,
    /// The next event of the stream of the first regeneration function.
    first: NextEvent,
    /// The next event of the stream of the second regeneration function.
    second: NextEvent,
    /// The boundaries at which the adapter reported the panic.
    reports: Vec<Boundary>,
}

/// How a request for the page of the regeneration rows was answered.
#[derive(Debug, PartialEq, Eq)]
struct Served {
    /// The status of the answer, or [`Ended::NotWithinTheWait`] when the
    /// request and the read of the body of its answer did not end within
    /// the wait.
    answered: Ended,
    /// The body of the answer; [`PageBody::Empty`] when it did not end
    /// within the wait.
    body: PageBody,
    /// The request began a render of the page.
    rendered: bool,
}

/// The text of the render of `/regen/1` in [`regenerating_app`]: it names
/// the path of the render.
const REGEN_TEXT: &str = "Rendered for [/regen/1]";

/// The body of an answer for the page of the regeneration rows.
#[derive(Debug, PartialEq, Eq)]
enum PageBody {
    Empty,
    /// A body that holds [`REGEN_TEXT`].
    ThePage,
    Other(String),
}

impl PageBody {
    /// The body whose bytes are `body`.
    fn of(body: &[u8]) -> Self {
        match String::from_utf8_lossy(body).into_owned() {
            text if text.is_empty() => Self::Empty,
            text if text.contains(REGEN_TEXT) => Self::ThePage,
            text => Self::Other(text),
        }
    }
}

/// The answer that serves the page on disk: the status of the page, which
/// sets none, its body, and no render.
const FROM_DISK: Served = Served {
    answered: Ended::Answered(200),
    body: PageBody::ThePage,
    rendered: false,
};

/// The task of a row: it waits for its gate, says that it panics, and
/// panics with its payload, without the panic hook. For
/// [`Origin::ThePlaceItself`] the place that would spawn it says so and
/// panics in its place.
struct PanickingTask {
    gate: futures::channel::oneshot::Receiver<()>,
    to_the_fixture: futures::channel::oneshot::Sender<()>,
    to_the_publication: std::sync::mpsc::Sender<()>,
    payload: String,
}

impl PanickingTask {
    fn spawn(self, origin: Origin) {
        if origin == Origin::ThePlaceItself {
            self.panic_here()
        }
        let task = async move {
            if self.gate.await.is_ok() {
                let _ = self.to_the_fixture.send(());
                let _ = self.to_the_publication.send(());
                std::panic::resume_unwind(Box::new(self.payload))
            }
        };
        match origin {
            Origin::Executor => leptos::task::spawn_local(task),
            Origin::ServerSpawn => {
                <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(task)
                    .expect("the backend spawns the task");
            }
            Origin::ThePlaceItself => unreachable!("the place itself panicked above"),
        }
    }

    /// Says that the place panics, and panics with the payload here, without
    /// the panic hook.
    fn panic_here(self) -> ! {
        let _ = self.to_the_fixture.send(());
        let _ = self.to_the_publication.send(());
        std::panic::resume_unwind(Box::new(self.payload))
    }
}

/// What the application code of a row shares with its fixture.
struct Probe {
    spawner: Spawner,
    origin: Origin,
    /// The task, until its spawner takes it.
    task: std::sync::Mutex<Option<PanickingTask>>,
    /// The renders of the page so far.
    renders_so_far: std::sync::atomic::AtomicUsize,
    /// The events that the streams yielded since the last render began.
    yielded: std::sync::Mutex<Vec<Event>>,
    /// Each render of the page, with the events that its streams yielded
    /// before it began and after the render before it began.
    renders: futures::channel::mpsc::UnboundedSender<Vec<Event>>,
    /// The streams of the first and the second function, until each
    /// function takes its own.
    streams: [std::sync::Mutex<Option<EventStream>>; 2],
    /// The task that the first render spawns, until it takes it.
    waiting: std::sync::Mutex<Option<WaitingTask>>,
    /// The tasks that the first function spawns, until it takes
    /// them.
    chain: std::sync::Mutex<Option<Chain>>,
}

impl Probe {
    /// Spawns the task when `spawner` is the spawner of the row, or panics
    /// here for [`Origin::ThePlaceItself`].
    fn spawn_from(&self, spawner: Spawner) {
        // Taken before it spawns: a place that panics does not hold the lock.
        let task = if spawner == self.spawner {
            self.task.lock().unwrap().take()
        } else {
            None
        };
        if let Some(task) = task {
            task.spawn(self.origin);
        }
    }

    /// One render of the page, which says that it began; the first spawns
    /// the task for [`Spawner::TheRender`], the second for
    /// [`Spawner::ARenderOfTheRegeneration`].
    fn render(&self) {
        use std::sync::atomic::Ordering;
        let started_by = std::mem::take(&mut *self.yielded.lock().unwrap());
        let _ = self.renders.unbounded_send(started_by);
        match self.renders_so_far.fetch_add(1, Ordering::SeqCst) {
            0 => {
                self.spawn_from(Spawner::TheRender);
                if let Some(waiting) = self.waiting.lock().unwrap().take() {
                    waiting.spawn();
                }
            }
            1 => self.spawn_from(Spawner::ARenderOfTheRegeneration),
            _ => {}
        }
    }

    /// Spawns the first task of the chain when `from` is where the chain
    /// begins.
    fn spawn_chain_from(&self, from: FirstTask) {
        let mut chain = self.chain.lock().unwrap();
        if chain.as_ref().is_some_and(|chain| chain.from == from)
            && let Some(chain) = chain.take()
        {
            chain.spawn();
        }
    }

    /// The stream of the function `index`, which takes it once; the first
    /// function spawns the task for [`Spawner::TheFirstFunction`], and then
    /// the first task of the chain for [`FirstTask::TheCall`]. A function
    /// that panics leaves its stream with the probe, where nothing polls it.
    fn function(self: &std::sync::Arc<Self>, index: usize) -> EventStream {
        if index == 0 {
            self.spawn_from(Spawner::TheFirstFunction);
            self.spawn_chain_from(FirstTask::TheCall);
        }
        self.streams[index]
            .lock()
            .unwrap()
            .take()
            .expect("the page installs its regeneration once")
    }
}

/// A regeneration stream that yields an event for each event of the
/// fixture and tells the probe which, says when it is first polled and when
/// it is dropped, and whose first poll spawns the task for
/// [`Spawner::TheFirstStream`], and then the first task of the chain for
/// [`FirstTask::TheFirstPollOfTheStream`].
struct EventStream {
    probe: std::sync::Weak<Probe>,
    spawns: bool,
    events: futures::channel::mpsc::UnboundedReceiver<Event>,
    polled: Option<futures::channel::oneshot::Sender<()>>,
    _dropped: futures::channel::oneshot::Sender<()>,
}

impl futures::Stream for EventStream {
    type Item = ();

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        let this = self.get_mut();
        if let Some(polled) = this.polled.take() {
            let _ = polled.send(());
            if this.spawns
                && let Some(probe) = this.probe.upgrade()
            {
                probe.spawn_from(Spawner::TheFirstStream);
                probe.spawn_chain_from(FirstTask::TheFirstPollOfTheStream);
            }
        }
        futures::StreamExt::poll_next_unpin(&mut this.events, cx).map(|event| {
            event.map(|event| {
                if let Some(probe) = this.probe.upgrade() {
                    probe.yielded.lock().unwrap().push(event);
                }
            })
        })
    }
}

/// The ends that the fixture keeps of the two streams of a probe: the
/// senders of their events, and the receivers that say when each stream is
/// first polled and when it is dropped.
struct StreamEnds {
    events: Vec<futures::channel::mpsc::UnboundedSender<Event>>,
    polled: Vec<futures::channel::oneshot::Receiver<()>>,
    dropped: Vec<futures::channel::oneshot::Receiver<()>>,
}

/// The streams of the first and the second function of `probe`, the first
/// of which spawns the task for [`Spawner::TheFirstStream`], with their
/// ends.
fn event_streams(
    probe: &std::sync::Weak<Probe>,
) -> ([std::sync::Mutex<Option<EventStream>>; 2], StreamEnds) {
    use futures::channel::{mpsc, oneshot};
    let mut ends = StreamEnds {
        events: Vec::new(),
        polled: Vec::new(),
        dropped: Vec::new(),
    };
    let streams = [0, 1].map(|index| {
        let (event_sender, event_receiver) = mpsc::unbounded();
        let (polled_sender, polled_receiver) = oneshot::channel();
        let (dropped_sender, dropped_receiver) = oneshot::channel::<()>();
        ends.events.push(event_sender);
        ends.polled.push(polled_receiver);
        ends.dropped.push(dropped_receiver);
        std::sync::Mutex::new(Some(EventStream {
            probe: probe.clone(),
            spawns: index == 0,
            events: event_receiver,
            polled: Some(polled_sender),
            _dropped: dropped_sender,
        }))
    });
    (streams, ends)
}

/// The app of the regeneration rows: the static page `/regen/1`, a child
/// route `/:id` with the second function in a parent route `/regen` with
/// the first.
fn regenerating_app(probe: std::sync::Arc<Probe>) -> impl IntoView {
    use leptos_router::components::{Outlet, ParentRoute};
    let parent = {
        let probe = probe.clone();
        StaticRoute::new()
            .prerender_params(|| async {
                let mut params = StaticParamsMap::new();
                params.insert("id", vec!["1".to_owned()]);
                params
            })
            .regenerate(move |_| probe.function(0))
    };
    let child = {
        let probe = probe.clone();
        StaticRoute::new().regenerate(move |_| probe.function(1))
    };
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <ParentRoute path=path!("/regen") ssr=SsrMode::Static(parent) view=Outlet>
                    <Route
                        path=path!("/:id")
                        ssr=SsrMode::Static(child)
                        view=move || {
                            probe.render();
                            let path = leptos_router::hooks::use_location().pathname.get_untracked();
                            format!("Rendered for [{path}]")
                        }
                    />
                </ParentRoute>
            </Routes>
        </Router>
    }
}

/// Whether `event` happens within the wait of the leaf.
async fn happens_within(event: impl std::future::Future) -> bool {
    ntex::time::timeout(wait(), event).await.is_ok()
}

/// What became of the first poll of a regeneration stream, as the receiver
/// of the sender `polled` of its [`EventStream`] tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstPoll {
    /// The stream was polled.
    Polled,
    /// The stream was dropped before its first poll.
    DroppedUnpolled,
    /// Neither, within the wait of the leaf or so far.
    Neither,
}

/// What became of the first poll of the stream of `polled` within the wait
/// of the leaf.
async fn first_poll_within(polled: futures::channel::oneshot::Receiver<()>) -> FirstPoll {
    match ntex::time::timeout(wait(), polled).await {
        Ok(Ok(())) => FirstPoll::Polled,
        Ok(Err(futures::channel::oneshot::Canceled)) => FirstPoll::DroppedUnpolled,
        Err(()) => FirstPoll::Neither,
    }
}

/// What became of the first poll of the stream of `polled` so far.
fn first_poll_so_far(polled: &mut futures::channel::oneshot::Receiver<()>) -> FirstPoll {
    match polled.try_recv() {
        Ok(Some(())) => FirstPoll::Polled,
        Err(futures::channel::oneshot::Canceled) => FirstPoll::DroppedUnpolled,
        Ok(None) => FirstPoll::Neither,
    }
}

/// What `event`, sent through `events` to a stream whose first poll became
/// `first` and whose drop `dropped` tells, does: the render that it started
/// among `renders`, or why it starts none.
async fn next_event(
    first: FirstPoll,
    mut dropped: futures::channel::oneshot::Receiver<()>,
    events: &futures::channel::mpsc::UnboundedSender<Event>,
    renders: &mut futures::channel::mpsc::UnboundedReceiver<Vec<Event>>,
    event: Event,
) -> NextEvent {
    match first {
        FirstPoll::Neither => NextEvent::StreamNotInstalled,
        FirstPoll::DroppedUnpolled => NextEvent::StreamDroppedUnpolled,
        FirstPoll::Polled => {
            if dropped.try_recv().is_err() || events.unbounded_send(event).is_err() {
                NextEvent::StreamDropped
            } else if rendered_by(renders, event).await {
                NextEvent::RendersThePage
            } else {
                NextEvent::NoRenderWithinTheWait
            }
        }
    }
}

/// Whether a render of the page that `event` started begins within the
/// wait of the leaf; the renders with other causes are skipped.
async fn rendered_by(
    renders: &mut futures::channel::mpsc::UnboundedReceiver<Vec<Event>>,
    event: Event,
) -> bool {
    happens_within(async {
        while let Some(started_by) = futures::StreamExt::next(renders).await {
            if started_by.contains(&event) {
                return;
            }
        }
        std::future::pending::<()>().await;
    })
    .await
}

/// Installs the regeneration of `/regen/1` by `installer`, makes the task
/// of the row panic at `moment`, requests the page, and then sends an event
/// to each stream that was polled and is not dropped, the first stream
/// first, and waits for the render that it starts; `Err` is the text of a
/// panic that ended the run, as [`ran`] says.
fn regenerated_after(
    spawner: Spawner,
    moment: Moment,
    origin: Origin,
    installer: Installer,
) -> Result<Regenerated, String> {
    use futures::channel::{mpsc, oneshot};
    assert!(
        (moment == Moment::OnceTheStreamsRun || spawner == Spawner::TheRender)
            && !(origin == Origin::ThePlaceItself
                && (moment != Moment::OnceTheStreamsRun || spawner == Spawner::TheRender)),
        "regenerated_after is written for the rows of its table, where only the task of the \
         installing render panics while the page is published and the place itself panics \
         only after the installing render; revisit it for {spawner:?} {moment:?} {origin:?}"
    );
    let payload = format!("task panic scope: {spawner:?} {moment:?} {origin:?} {installer:?}");
    let panicking = payload.clone();
    let observed = ran(move || async move {
        let root = crate::tests::support::root::TempRoot::new("task_panic_scope_regeneration");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let (gate, gate_receiver) = oneshot::channel();
        let (to_the_fixture, panicked) = oneshot::channel();
        let (to_the_publication, panicked_in_the_publication) = std::sync::mpsc::channel();
        let (renders_sender, mut renders) = mpsc::unbounded();
        let mut ends = None;
        let probe = std::sync::Arc::new_cyclic(|probe: &std::sync::Weak<Probe>| {
            let (streams, made) = event_streams(probe);
            ends = Some(made);
            Probe {
                spawner,
                origin,
                task: std::sync::Mutex::new(Some(PanickingTask {
                    gate: gate_receiver,
                    to_the_fixture,
                    to_the_publication,
                    payload: panicking,
                })),
                renders_so_far: std::sync::atomic::AtomicUsize::new(0),
                yielded: std::sync::Mutex::default(),
                renders: renders_sender,
                streams,
                waiting: std::sync::Mutex::default(),
                chain: std::sync::Mutex::default(),
            }
        });
        let StreamEnds {
            events,
            polled,
            dropped,
        } = ends.expect("the probe makes its streams");
        let app_fn = {
            let probe = probe.clone();
            move || regenerating_app(probe.clone())
        };
        let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
        probe
            .renders_so_far
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let mut gate = Some(gate);
        let _publication = (moment == Moment::WhileThePageIsPublished).then(|| {
            let gate = gate.take().expect("the gate is opened once");
            crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::MetadataCommitted,
                crate::checkpoint::Key::Path(root.join("regen/1.html")),
                crate::checkpoint::BlockingAction::Run(Box::new(move || {
                    let _ = gate.send(());
                    let _ = panicked_in_the_publication.recv_timeout(crate::tests::step_deadline());
                    Ok(())
                })),
            )
        });
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
        )
        .await;
        let installed = ended_within(async {
            match installer {
                Installer::Startup => generation_of(generator, &options).await,
                Installer::CacheMiss => {
                    let response = test::call_service(
                        &app,
                        test::TestRequest::with_uri("/regen/1").to_request(),
                    )
                    .await;
                    Ended::Answered(response.status().as_u16())
                }
            }
        })
        .await;
        let published = root.join("regen/1.html").is_file();
        // The streams that the page installs are first polled together, so
        // what became of the first poll of the first stream is told by the
        // time the second one was polled, unless it was not installed.
        let [mut first_polled, second_polled] = <[_; 2]>::try_from(polled)
            .unwrap_or_else(|_| unreachable!("the probe makes two streams"));
        let second_poll = first_poll_within(second_polled).await;
        let first_polls = [first_poll_so_far(&mut first_polled), second_poll];
        let boundary = if spawner == Spawner::ARenderOfTheRegeneration {
            let _ = events[0].unbounded_send(Event::TheBoundary);
            Some(if rendered_by(&mut renders, Event::TheBoundary).await {
                NextEvent::RendersThePage
            } else {
                NextEvent::NoRenderWithinTheWait
            })
        } else {
            None
        };
        if let Some(gate) = gate.take() {
            let _ = gate.send(());
        }
        happens_within(panicked).await;
        support::runtime::settle().await;
        // No event follows the panic yet, so a render that begins during the
        // request is the request's own.
        let renders_before = probe
            .renders_so_far
            .load(std::sync::atomic::Ordering::SeqCst);
        let mut body = PageBody::Empty;
        let answered = ended_within(async {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/regen/1").to_request())
                    .await;
            let status = response.status().as_u16();
            body = PageBody::of(&test::read_body(response).await);
            Ended::Answered(status)
        })
        .await;
        let served_after_the_panic = Served {
            answered,
            body,
            rendered: probe
                .renders_so_far
                .load(std::sync::atomic::Ordering::SeqCst)
                != renders_before,
        };
        let mut next = Vec::new();
        let after_the_panic = [Event::OfTheFirstStream, Event::OfTheSecondStream];
        for (((events, dropped), first), event) in events
            .iter()
            .zip(dropped)
            .zip(first_polls)
            .zip(after_the_panic)
        {
            next.push(next_event(first, dropped, events, &mut renders, event).await);
        }
        drop(routes);
        let mut next = next.into_iter();
        Regenerated {
            installed,
            published,
            served_after_the_panic,
            boundary,
            first: next.next().unwrap(),
            second: next.next().unwrap(),
            reports: Vec::new(),
        }
    });
    observed.map(|observed| Regenerated {
        reports: reports_of(&payload),
        ..observed
    })
}

lets_expect! {
    expect(regenerated_after(spawner, moment, origin, installer)) as a_panic_of_a_task_spawned_for_a_static_page_with_regeneration {
        let moment = Moment::OnceTheStreamsRun;
        let origin = Origin::Executor;
        let installer = Installer::Startup;
        let installed = reported(1);
        let reports = vec![Boundary::Task];
        let both_streams_render_the_page = Ok::<_, String>(Regenerated {
            installed: installed.clone(),
            published: true,
            served_after_the_panic: FROM_DISK,
            boundary: None,
            first: NextEvent::RendersThePage,
            second: NextEvent::RendersThePage,
            reports: reports.clone(),
        });
        let only_the_second_stream_renders_the_page = Ok::<_, String>(Regenerated {
            installed: installed.clone(),
            published: true,
            served_after_the_panic: FROM_DISK,
            boundary: None,
            first: NextEvent::StreamDropped,
            second: NextEvent::RendersThePage,
            reports: reports.clone(),
        });

        when the_render_that_installs_the_regeneration_spawned_it {
            let spawner = Spawner::TheRender;
            to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                let reports = vec![Boundary::Life];
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                }
            }
            when it_panics_while_the_page_is_published {
                let moment = Moment::WhileThePageIsPublished;
                to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                }
                when a_cache_miss_rendered_the_page {
                    let installer = Installer::CacheMiss;
                    let installed = Ended::Answered(200);
                    to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                    when the_task_was_spawned_through_the_server_function_backend {
                        let origin = Origin::ServerSpawn;
                        let reports = vec![Boundary::Life];
                        to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                    }
                }
            }
        }

        when the_call_of_the_first_regeneration_function_spawned_it {
            let spawner = Spawner::TheFirstFunction;
            to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                let reports = vec![Boundary::Life];
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                }
            }
        }

        when the_first_poll_of_the_first_stream_spawned_it {
            let spawner = Spawner::TheFirstStream;
            to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                let reports = vec![Boundary::Life];
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                }
            }
        }

        when a_render_that_an_event_of_the_first_stream_started_spawned_it {
            let spawner = Spawner::ARenderOfTheRegeneration;
            let both_streams_render_the_page = Ok::<_, String>(Regenerated {
                installed: installed.clone(),
                published: true,
                served_after_the_panic: FROM_DISK,
                boundary: Some(NextEvent::RendersThePage),
                first: NextEvent::RendersThePage,
                second: NextEvent::RendersThePage,
                reports: reports.clone(),
            });
            to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                let reports = vec![Boundary::Life];
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                }
            }
        }
    }

    expect(regenerated_after(spawner, moment, origin, installer)) as a_panic_of_the_application_code_of_a_static_page_with_regeneration_itself {
        let moment = Moment::OnceTheStreamsRun;
        let origin = Origin::ThePlaceItself;
        let installer = Installer::Startup;
        let installed = reported(1);
        let only_the_second_stream_renders_the_page = Ok::<_, String>(Regenerated {
            installed: installed.clone(),
            published: true,
            served_after_the_panic: FROM_DISK,
            boundary: None,
            first: NextEvent::StreamDropped,
            second: NextEvent::RendersThePage,
            reports: vec![Boundary::Life],
        });

        when it_is_the_call_of_the_first_regeneration_function {
            let spawner = Spawner::TheFirstFunction;
            let the_second_stream_alone_runs_and_renders_the_page = Ok::<_, String>(Regenerated {
                installed: installed.clone(),
                published: true,
                served_after_the_panic: FROM_DISK,
                boundary: None,
                first: NextEvent::StreamNotInstalled,
                second: NextEvent::RendersThePage,
                reports: vec![Boundary::Life],
            });
            to installs_no_stream_for_it_and_keeps_the_second_rendering_the_page { equal(the_second_stream_alone_runs_and_renders_the_page) }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to installs_no_stream_for_it_and_keeps_the_second_rendering_the_page { equal(the_second_stream_alone_runs_and_renders_the_page) }
            }
        }

        when it_is_the_first_poll_of_the_first_stream {
            let spawner = Spawner::TheFirstStream;
            to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            }
        }

        when it_is_the_view_of_a_render_that_an_event_of_the_first_stream_started {
            let spawner = Spawner::ARenderOfTheRegeneration;
            let both_streams_render_the_page_again = Ok::<_, String>(Regenerated {
                installed: installed.clone(),
                published: true,
                served_after_the_panic: FROM_DISK,
                boundary: Some(NextEvent::RendersThePage),
                first: NextEvent::RendersThePage,
                second: NextEvent::RendersThePage,
                reports: vec![Boundary::Life],
            });
            to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page_again) }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                let installed = Ended::Answered(200);
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page_again) }
            }
        }
    }
}

/// How many tasks of `leptos::task::spawn` lie between the first
/// regeneration function and the task that panics: the function spawns the
/// first, as [`FirstTask`] says, and each spawns the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Depth {
    /// The first task spawns the task that panics.
    One,
    /// That task spawns another, which spawns the task that panics.
    Two,
}

/// Which application code of the first regeneration function spawns the
/// first task of the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstTask {
    /// The call of the function.
    TheCall,
    /// The first poll of the stream of the function.
    TheFirstPollOfTheStream,
}

/// How the task that panics is spawned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Last {
    /// Through `leptos::task::spawn_local`.
    SpawnLocal,
    /// Through `leptos::task::spawn`.
    Spawn,
    /// Through `Server::spawn` of `NtexServerFnBackend`.
    ServerSpawn,
}

/// What became of the scope of the first regeneration function before the
/// task that panics was spawned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstScope {
    /// It runs: the stream of the function is installed.
    Runs,
    /// A panic of another task that the call of the function spawned stopped
    /// it, and its stream was dropped.
    StoppedByAnotherTask,
    /// The stream of the function ended and was dropped.
    EndedWithItsStream,
}

/// What became of the task that the render that installed the regeneration
/// spawned through `Server::spawn`, once the fixture let it end.
#[derive(Debug, PartialEq, Eq)]
enum WaitingTaskFate {
    /// It ran to its end.
    RanToItsEnd,
    /// Its future was dropped before its end.
    Cancelled,
    /// It did not end within the wait of the leaf.
    NotWithinTheWait,
}

/// The task that the render that installs the regeneration spawns through
/// `Server::spawn`: it waits for its gate and then says that it ran to its
/// end; a drop of its future drops `done` unsent.
struct WaitingTask {
    gate: futures::channel::oneshot::Receiver<()>,
    done: futures::channel::oneshot::Sender<()>,
}

impl WaitingTask {
    fn spawn(self) {
        let task = async move {
            if self.gate.await.is_ok() {
                let _ = self.done.send(());
            }
        };
        <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(task)
            .expect("the backend spawns the task");
    }
}

/// The tasks that the first regeneration function spawns where `from` says:
/// the first through `leptos::task::spawn`, and from there, as `depth` says,
/// the task that spawns the task that panics. That task says that the chain
/// is built and waits for `go` before it spawns, as `last` says, the task
/// that panics, which says so and panics with `payload`, without the panic
/// hook.
struct Chain {
    from: FirstTask,
    depth: Depth,
    last: Last,
    built: futures::channel::oneshot::Sender<()>,
    go: futures::channel::oneshot::Receiver<()>,
    panicked: futures::channel::oneshot::Sender<()>,
    payload: String,
}

impl Chain {
    fn spawn(self) {
        let Chain {
            from: _,
            depth,
            last,
            built,
            go,
            panicked,
            payload,
        } = self;
        let spawns_the_last = async move {
            let _ = built.send(());
            if go.await.is_ok() {
                let task = async move {
                    let _ = panicked.send(());
                    std::panic::resume_unwind(Box::new(payload))
                };
                match last {
                    Last::SpawnLocal => leptos::task::spawn_local(task),
                    Last::Spawn => leptos::task::spawn(task),
                    Last::ServerSpawn => {
                        <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(task)
                            .expect("the backend spawns the task");
                    }
                }
            }
        };
        match depth {
            Depth::One => leptos::task::spawn(spawns_the_last),
            Depth::Two => leptos::task::spawn(async move { leptos::task::spawn(spawns_the_last) }),
        }
    }
}

/// What a leaf of a nested task observes.
#[derive(Debug, PartialEq, Eq)]
struct AfterTheNestedPanic {
    /// What `try_generate`, which installed the regeneration, returned.
    installed: Ended,
    /// The task that the installing render spawned through `Server::spawn`.
    waiting: WaitingTaskFate,
    /// The next event of the stream of the first regeneration function.
    first: NextEvent,
    /// The next event of the stream of the second regeneration function.
    second: NextEvent,
    /// The boundaries at which the adapter reported the panic.
    reports: Vec<Boundary>,
}

/// Installs the regeneration of `/regen/1` through `try_generate`, with the
/// task of the first render waiting and the chain built; brings the scope of
/// the first function to `first_scope`; makes the chain spawn the task that
/// panics; then lets the waiting task end, and sends an event to each stream
/// that is not dropped, the first stream first, and waits for the render that
/// it starts; `Err` is the text of a panic that ended the run, as [`ran`]
/// says.
fn after_a_nested_panic(
    depth: Depth,
    last: Last,
    first_scope: FirstScope,
    first_task: FirstTask,
) -> Result<AfterTheNestedPanic, String> {
    use futures::channel::{mpsc, oneshot};
    let payload =
        format!("task panic scope: nested {depth:?} {last:?} {first_scope:?} {first_task:?}");
    let panicking = payload.clone();
    let observed = ran(move || async move {
        let root = crate::tests::support::root::TempRoot::new("task_panic_scope_nested");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let (waiting_gate, waiting_gate_receiver) = oneshot::channel();
        let (waiting_done_sender, waiting_done) = oneshot::channel();
        let (built_sender, built) = oneshot::channel();
        let (go, go_receiver) = oneshot::channel();
        let (panicked_sender, panicked) = oneshot::channel();
        let (other_gate, other_gate_receiver) = oneshot::channel();
        let (other_panicked_sender, other_panicked) = oneshot::channel();
        let (renders_sender, mut renders) = mpsc::unbounded();
        let other = (first_scope == FirstScope::StoppedByAnotherTask).then(|| PanickingTask {
            gate: other_gate_receiver,
            to_the_fixture: other_panicked_sender,
            to_the_publication: std::sync::mpsc::channel().0,
            payload: format!("{panicking} (another task)"),
        });
        let mut ends = None;
        let probe = std::sync::Arc::new_cyclic(|probe: &std::sync::Weak<Probe>| {
            let (streams, made) = event_streams(probe);
            ends = Some(made);
            Probe {
                spawner: Spawner::TheFirstFunction,
                origin: Origin::Executor,
                task: std::sync::Mutex::new(other),
                renders_so_far: std::sync::atomic::AtomicUsize::new(0),
                yielded: std::sync::Mutex::default(),
                renders: renders_sender,
                streams,
                waiting: std::sync::Mutex::new(Some(WaitingTask {
                    gate: waiting_gate_receiver,
                    done: waiting_done_sender,
                })),
                chain: std::sync::Mutex::new(Some(Chain {
                    from: first_task,
                    depth,
                    last,
                    built: built_sender,
                    go: go_receiver,
                    panicked: panicked_sender,
                    payload: panicking,
                })),
            }
        });
        let StreamEnds {
            events,
            polled,
            mut dropped,
        } = ends.expect("the probe makes its streams");
        let app_fn = {
            let probe = probe.clone();
            move || regenerating_app(probe.clone())
        };
        let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
        probe
            .renders_so_far
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let installed = ended_within(generation_of(generator, &options)).await;
        let mut first_polls = Vec::new();
        for polled in polled {
            first_polls.push(first_poll_within(polled).await);
        }
        happens_within(built).await;
        match first_scope {
            FirstScope::Runs => {}
            FirstScope::StoppedByAnotherTask => {
                let _ = other_gate.send(());
                happens_within(other_panicked).await;
                happens_within(&mut dropped[0]).await;
            }
            FirstScope::EndedWithItsStream => {
                events[0].close_channel();
                happens_within(&mut dropped[0]).await;
            }
        }
        let _ = go.send(());
        happens_within(panicked).await;
        support::runtime::settle().await;
        let _ = waiting_gate.send(());
        let waiting = match ntex::time::timeout(wait(), waiting_done).await {
            Ok(Ok(())) => WaitingTaskFate::RanToItsEnd,
            Ok(Err(_)) => WaitingTaskFate::Cancelled,
            Err(()) => WaitingTaskFate::NotWithinTheWait,
        };
        let mut next = Vec::new();
        let after_the_panic = [Event::OfTheFirstStream, Event::OfTheSecondStream];
        for (((events, dropped), first), event) in events
            .iter()
            .zip(dropped)
            .zip(first_polls)
            .zip(after_the_panic)
        {
            next.push(next_event(first, dropped, events, &mut renders, event).await);
        }
        drop(routes);
        let mut next = next.into_iter();
        (
            installed,
            waiting,
            next.next().unwrap(),
            next.next().unwrap(),
        )
    });
    observed.map(|(installed, waiting, first, second)| AfterTheNestedPanic {
        installed,
        waiting,
        first,
        second,
        reports: reports_of(&payload),
    })
}

lets_expect! {
    expect(after_a_nested_panic(depth, last, first_scope, first_task)) as a_panic_of_a_task_spawned_by_a_task_of_a_regeneration_function {
        let depth = Depth::One;
        let last = Last::SpawnLocal;
        let first_task = FirstTask::TheCall;
        let reports = vec![Boundary::Task];
        let ends_only_the_scope_of_the_first_function = Ok::<_, String>(AfterTheNestedPanic {
            installed: reported(1),
            waiting: WaitingTaskFate::RanToItsEnd,
            first: NextEvent::StreamDropped,
            second: NextEvent::RendersThePage,
            reports: reports.clone(),
        });

        when the_scope_of_the_first_function_runs {
            let first_scope = FirstScope::Runs;
            to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            when the_first_poll_of_its_stream_spawned_the_first_task {
                let first_task = FirstTask::TheFirstPollOfTheStream;
                to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when it_was_spawned_through_leptos_task_spawn {
                let last = Last::Spawn;
                to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when it_was_spawned_through_the_server_function_backend {
                let last = Last::ServerSpawn;
                let reports = vec![Boundary::Life];
                to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when one_more_task_lies_between {
                let depth = Depth::Two;
                to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                when it_was_spawned_through_leptos_task_spawn {
                    let last = Last::Spawn;
                    to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
                when it_was_spawned_through_the_server_function_backend {
                    let last = Last::ServerSpawn;
                    let reports = vec![Boundary::Life];
                    to drops_the_first_stream_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
            }
        }

        when the_scope_of_the_first_function_was_stopped_by_another_task {
            let first_scope = FirstScope::StoppedByAnotherTask;
            to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            when it_was_spawned_through_leptos_task_spawn {
                let last = Last::Spawn;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when it_was_spawned_through_the_server_function_backend {
                let last = Last::ServerSpawn;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when one_more_task_lies_between {
                let depth = Depth::Two;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                when it_was_spawned_through_leptos_task_spawn {
                    let last = Last::Spawn;
                    to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
                when it_was_spawned_through_the_server_function_backend {
                    let last = Last::ServerSpawn;
                    to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
            }
        }

        when the_stream_of_the_first_function_ended {
            let first_scope = FirstScope::EndedWithItsStream;
            to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            when it_was_spawned_through_leptos_task_spawn {
                let last = Last::Spawn;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when it_was_spawned_through_the_server_function_backend {
                let last = Last::ServerSpawn;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
            }
            when one_more_task_lies_between {
                let depth = Depth::Two;
                to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                when it_was_spawned_through_leptos_task_spawn {
                    let last = Last::Spawn;
                    to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
                when it_was_spawned_through_the_server_function_backend {
                    let last = Last::ServerSpawn;
                    to stops_nothing_and_keeps_the_render_task_and_the_second_stream { equal(ends_only_the_scope_of_the_first_function) }
                }
            }
        }
    }
}

/// The application code of a scope of static generation that starts the
/// task of the fifth subject and then panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keeper {
    /// The view of the page `/k/x`.
    TheViewOfAPage,
    /// The `prerender_params` of the route `/k/:slug`.
    ThePrerenderParamsOfARoute,
    /// The call of the `additional_context` callback before the paths of the
    /// routes are resolved.
    TheContextCallback,
    /// The regeneration function of the route `/k/:slug`.
    ARegenerationFunction,
}

/// What starts the scope of the keeper of the fifth subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    /// `try_generate`, which renders the page `/k/x`.
    TryGenerate,
    /// A request for the page `/k/x`, which is not on disk.
    CacheMiss,
    /// An event of the regeneration stream of the page `/k/x`, once
    /// `try_generate` rendered the page.
    ARegenerationEvent,
}

/// What the entry of the fifth subject ended with, what became of its task
/// once the entry ended and the task was told to finish, and the boundaries
/// that reported the panic of its keeper.
#[derive(Debug, PartialEq, Eq)]
struct Kept {
    /// What `try_generate` returned, or the status of the answer to the cache
    /// miss, when the entry, the message to the task and the drop of its
    /// future ended within the wait.
    ended: Ended,
    /// The future of the task was polled.
    polled: bool,
    /// The future of the task ran to its end.
    ran_to_its_end: bool,
    reports: Vec<Boundary>,
}

/// Runs the entry of `trigger` over the static route `/k/:slug`, whose
/// `prerender_params` resolve `/k/x` and which declares one regeneration
/// function, whose stream yields an event for each message of the fixture,
/// where `keeper` starts a task of `Server::spawn` that says when it is
/// polled and waits to be told to finish, and then panics; then tells the
/// task to finish and waits until its future is dropped.
fn kept_by(keeper: Keeper, trigger: Trigger) -> Kept {
    use futures::channel::{mpsc, oneshot};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    assert!(
        trigger == Trigger::TryGenerate
            || keeper == Keeper::TheViewOfAPage
            || (keeper == Keeper::ARegenerationFunction && trigger == Trigger::CacheMiss),
        "kept_by is written for the rows of its table, where only try_generate resolves the \
         paths of a route and calls the context callback outside the render of a page, and an \
         event of a regeneration stream calls no regeneration function; revisit it for \
         {keeper:?} {trigger:?}"
    );
    let payload = format!("task panic scope: kept by {keeper:?} {trigger:?}");
    let panicking = payload.clone();
    let polled = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (observed_polled, observed_finished) = (polled.clone(), finished.clone());
    let ended = ran(move || async move {
        let root = crate::tests::support::root::TempRoot::new("task_panic_scope_kept");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let (finish, finishing) = oneshot::channel::<()>();
        let (kept, destroyed) = oneshot::channel::<()>();
        let keeping = async move {
            polled.store(true, Ordering::SeqCst);
            let _kept = kept;
            if finishing.await.is_ok() {
                finished.store(true, Ordering::SeqCst);
            }
        };
        // Armed after the route walk, which renders no page but calls the
        // callback, and for an event once `try_generate` rendered the page.
        let armed = Arc::new(Mutex::new(None::<(String, _)>));
        let (regenerate, messages) = mpsc::unbounded::<()>();
        let messages = Arc::new(Mutex::new(Some(messages)));
        let keep_and_panic = {
            let armed = armed.clone();
            move |here: Keeper| {
                if here != keeper {
                    return;
                }
                let taken = armed.lock().unwrap().take();
                if let Some((payload, keeping)) = taken {
                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(keeping)
                        .expect("the backend spawns the task");
                    std::panic::resume_unwind(Box::new(payload))
                }
            }
        };
        let app_fn = {
            let keep_and_panic = keep_and_panic.clone();
            move || {
                let (params_keeper, function_keeper, view_keeper) = (
                    keep_and_panic.clone(),
                    keep_and_panic.clone(),
                    keep_and_panic.clone(),
                );
                let messages = messages.clone();
                let route = StaticRoute::new()
                    .prerender_params(move || {
                        params_keeper(Keeper::ThePrerenderParamsOfARoute);
                        async {
                            let mut params = StaticParamsMap::new();
                            params.insert("slug", vec!["x".to_owned()]);
                            params
                        }
                    })
                    .regenerate(move |_| {
                        function_keeper(Keeper::ARegenerationFunction);
                        messages
                            .lock()
                            .unwrap()
                            .take()
                            .expect("the page installs its regeneration once")
                    });
                view! {
                    <Router>
                        <Routes fallback=|| "missing">
                            <Route
                                path=path!("/k/:slug")
                                ssr=SsrMode::Static(route)
                                view=move || {
                                    view_keeper(Keeper::TheViewOfAPage);
                                    "k"
                                }
                            />
                        </Routes>
                    </Router>
                }
            }
        };
        let context = move || keep_and_panic(Keeper::TheContextCallback);
        let (routes, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            app_fn.clone(),
            None,
            context,
        );
        let mut arming = Some((panicking, keeping));
        if trigger != Trigger::ARegenerationEvent {
            *armed.lock().unwrap() = arming.take();
        }
        ended_within(async {
            let ended = match trigger {
                Trigger::TryGenerate | Trigger::ARegenerationEvent => {
                    generation_of(generator, &options).await
                }
                Trigger::CacheMiss => {
                    drop(generator);
                    let app = test::init_service(
                        NtexApp::new()
                            .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                            .configure(|cfg| {
                                register_leptos_routes(cfg, routes.clone(), app_fn.clone())
                            }),
                    )
                    .await;
                    let response =
                        test::call_service(&app, test::TestRequest::with_uri("/k/x").to_request())
                            .await;
                    Ended::Answered(response.status().as_u16())
                }
            };
            if let Some(arming) = arming.take() {
                *armed.lock().unwrap() = Some(arming);
                let _ = regenerate.unbounded_send(());
            }
            // The task may already be gone, with its receiver.
            let _ = finish.send(());
            let _ = destroyed.await;
            ended
        })
        .await
    })
    .unwrap_or_else(Ended::TheRunPanicked);
    Kept {
        ended,
        polled: observed_polled.load(std::sync::atomic::Ordering::SeqCst),
        ran_to_its_end: observed_finished.load(std::sync::atomic::Ordering::SeqCst),
        reports: reports_of(&payload),
    }
}

lets_expect! {
    expect(kept_by(keeper, trigger)) as a_task_of_the_server_function_backend_that_keeps_a_scope_of_static_generation_whose_application_code_panics {
        let trigger = Trigger::TryGenerate;
        let ended = reported(1);
        let cancelled_without_being_polled = Kept { ended: ended.clone(), polled: false, ran_to_its_end: false, reports: vec![Boundary::Life] };

        when the_view_of_a_page_started_it {
            let keeper = Keeper::TheViewOfAPage;
            let ended = failed(0, &[("/k/x", "application code panicked while rendering /k/x")]);
            to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
            when a_cache_miss_rendered_the_page {
                let trigger = Trigger::CacheMiss;
                let ended = Ended::Answered(500);
                to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
            }
            when an_event_of_the_regeneration_stream_rendered_the_page_again {
                let trigger = Trigger::ARegenerationEvent;
                let ended = reported(1);
                to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
            }
        }
        when the_prerender_params_of_a_route_started_it {
            let keeper = Keeper::ThePrerenderParamsOfARoute;
            let ended = failed(0, &[("/k/{slug}", NOT_RESOLVED)]);
            to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
        }
        when the_context_callback_started_it {
            let keeper = Keeper::TheContextCallback;
            let ended = failed(0, &[("/k/{slug}", NOT_RESOLVED)]);
            to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
        }
        when a_regeneration_function_started_it {
            let keeper = Keeper::ARegenerationFunction;
            to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
            when a_cache_miss_rendered_the_page {
                let trigger = Trigger::CacheMiss;
                let ended = Ended::Answered(200);
                to is_cancelled_without_being_polled { equal(cancelled_without_being_polled) }
            }
        }
    }
}

/// The payload of the panic of the generation task of the sixth subject.
const GENERATION_TASK_PANIC: &str = "task panic scope: the generation task of a page panics";

/// How a cache miss of the page `/c` ended, in an app whose `PanicResponse`
/// answers `418`, when the generation task of the page panics once its
/// render returned, and the boundaries that reported that panic.
fn generation_task_panic() -> Outcome {
    let ended = ran(|| async {
        let root = crate::tests::support::root::TempRoot::new("task_panic_scope_generation_task");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let app_fn = || view! { <ContextApp /> };
        let routes = crate::generate_route_list(app_fn);
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options).set_value(
                    crate::PanicResponse::new(|_| {
                        ntex::web::HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT)
                            .build()
                    }),
                ))
                .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn)),
        )
        .await;
        // Unwinds without the panic hook, while the result of the render is
        // held: a panic in the task outside the reactive scopes of the
        // application.
        let _armed = crate::checkpoint::arm_async(
            crate::checkpoint::AsyncStep::RenderReturned,
            crate::checkpoint::Key::path(&root),
            crate::checkpoint::AsyncAction::Run(Box::new(|| {
                std::panic::resume_unwind(Box::new(GENERATION_TASK_PANIC))
            })),
        );
        ended_within(async {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/c").to_request()).await;
            Ended::Answered(response.status().as_u16())
        })
        .await
    })
    .unwrap_or_else(Ended::TheRunPanicked);
    Outcome {
        ended,
        reports: reports_of(GENERATION_TASK_PANIC),
    }
}

lets_expect! {
    expect(generation_task_panic()) as a_panic_of_the_generation_task_of_a_static_page_for_a_cache_miss {
        to is_answered_with_the_panic_response_and_reported_once_by_the_task {
            equal(Outcome { ended: Ended::Answered(418), reports: vec![Boundary::Task] })
        }
    }
}
