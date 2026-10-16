//! What ends when a task that application code spawned in a reactive scope
//! of the adapter panics after its first await, while that scope waits for
//! something that only a stop of the scope ends.
//!
//! The rows are the scopes, [`Scope`], each reached through its entry: a
//! request answered by a page of an `SsrMode::Async` route, a cache miss of
//! a page of a static route, a call of `StaticRouteGenerator::try_generate`
//! that renders that page, and a call of `try_generate` whose
//! `prerender_params` spawns the task. Each scope spawns the task through
//! `leptos::task::spawn_local`, which `NtexExecutor` runs, and through
//! `Server::spawn` of `NtexServerFnBackend`, [`Origin`]. Pruned:
//! - `try_generate` for the page of an `SsrMode::Async` route: it renders
//!   only static routes.
//! - A request in the scope of the calls of `try_generate` into the
//!   application: that scope exists only while `try_generate` runs.
//!
//! A second subject is a panic of the view of the page of a static route
//! itself, [`Origin::ThePlaceItself`], for a cache miss: the render runs in
//! the task of the static generation of the page, which the cache miss
//! waits for. Pruned for that origin:
//! - The page of a request: `crate::tests::panic_boundary` specifies the
//!   panics of application code in the scopes of a request.
//! - The scopes of `try_generate`: the lives of static generation resume
//!   the panics of their application code, and this file does not specify
//!   how `try_generate` ends then.
//!
//! A run that ends with a panic is observed as [`Ended::TheRunPanicked`].

use super::*;
use crate::owner::{Boundary, journal::reports_of};
use crate::register_leptos_routes;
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
    /// The page of a static route, for `try_generate`.
    StaticPageOfTryGenerate,
    /// The `prerender_params` of a static route, for `try_generate`; the
    /// app has a static route without parameters before that route and a
    /// static route with an optional parameter after it.
    CallsOfTryGenerate,
}

/// Where the panic begins.
#[derive(Clone, Copy, Debug)]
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
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// The request was answered with this status.
    Answered(u16),
    /// `try_generate` returned the failures with this text, sorted; or the
    /// count of completed paths when it returned no failure.
    Generated(Result<usize, Vec<(String, String)>>),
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
    let task = |payload: String| async move {
        yield_once().await;
        std::panic::resume_unwind(Box::new(payload))
    };
    match origin {
        Origin::Executor => leptos::task::spawn_local(task(payload)),
        Origin::ServerSpawn => {
            <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(task(payload))
                .expect("the backend spawns the task");
        }
        Origin::ThePlaceItself => std::panic::resume_unwind(Box::new(payload)),
    }
}

/// A view that spawns the task of the row and then waits, under
/// `<Suspense>`, for a future that nothing completes.
fn waiting_page(origin: Origin, payload: String) -> AnyView {
    panic_from(origin, payload);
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

/// The app of the rows of the page of a static route: the page `/s`.
#[component]
fn StaticPageApp(origin: Origin, payload: String) -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/s")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=move || waiting_page(origin, payload.clone())
                />
            </Routes>
        </Router>
    }
}

/// The app of [`Scope::CallsOfTryGenerate`]: `/a`, then `/g/:slug`, whose
/// `prerender_params` spawns the task and then waits for a future that
/// nothing completes, then `/o/:slug?`.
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
    match futures::future::select(
        std::pin::pin!(entry),
        std::pin::pin!(ntex::time::sleep(wait())),
    )
    .await
    {
        futures::future::Either::Left((ended, _)) => ended,
        futures::future::Either::Right(_) => Ended::NotWithinTheWait,
    }
}

/// What `run` ended with, as [`run_ntex`] runs it; a panic that ends the
/// run is observed as [`Ended::TheRunPanicked`].
fn ran(run: impl std::future::Future<Output = Ended> + 'static) -> Ended {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_ntex(run))).unwrap_or_else(
        |payload| {
            Ended::TheRunPanicked(
                payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        payload
                            .downcast_ref::<&str>()
                            .map(|text| (*text).to_owned())
                    })
                    .unwrap_or_else(|| "a payload that is not text".to_owned()),
            )
        },
    )
}

fn panic_in_scope(scope: Scope, origin: Origin) -> Outcome {
    let payload = payload(scope, origin);
    let panicking = payload.clone();
    let ended = ran(async move {
        let root = temp_site_root("task_panic_scope");
        let options = LeptosOptions::builder()
            .output_name("task_panic_scope")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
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
        };
        let (routes, generator) = gen_route_list_with_ssg(app_fn.clone());
        match scope {
            Scope::PageOfARequest | Scope::StaticPageOfACacheMiss => {
                let app =
                    test::init_service(NtexApp::new().state(options).configure(|cfg| {
                        register_leptos_routes(cfg, routes.clone(), app_fn.clone())
                    }))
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
            Scope::StaticPageOfTryGenerate | Scope::CallsOfTryGenerate => {
                ended_within(async {
                    Ended::Generated(match generator.try_generate(&options).await {
                        Ok(report) => Ok(report.completed),
                        Err(error) => {
                            let mut failures: Vec<_> = error
                                .failures()
                                .iter()
                                .map(|(path, error)| (path.clone(), error.to_string()))
                                .collect();
                            failures.sort();
                            Err(failures)
                        }
                    })
                })
                .await
            }
        }
    });
    Outcome {
        ended,
        reports: reports_of(&payload),
    }
}

fn failures(rows: &[(&str, &str)]) -> Ended {
    Ended::Generated(Err(rows
        .iter()
        .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
        .collect()))
}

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
                to answers_500_and_is_reported_once_by_the_task {
                    equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Task] })
                }
            }
        }

        when the_scope_is_the_render_of_a_static_page_for_try_generate {
            let scope = Scope::StaticPageOfTryGenerate;
            to lists_the_path_among_the_failures_and_is_reported_once_by_the_task {
                equal(Outcome {
                    ended: failures(&[("/s", "application code panicked while rendering /s")]),
                    reports: vec![Boundary::Task],
                })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_the_path_among_the_failures_and_is_reported_once_by_the_task {
                    equal(Outcome {
                        ended: failures(&[("/s", "application code panicked while rendering /s")]),
                        reports: vec![Boundary::Task],
                    })
                }
            }
        }

        when the_scope_is_the_calls_of_try_generate_into_the_application {
            let scope = Scope::CallsOfTryGenerate;
            to lists_each_path_and_route_not_generated_and_is_reported_once_by_the_task {
                equal(Outcome {
                    ended: failures(&[
                        ("/a", "try_generate did not wait for the generation of /a: application code panicked in the reactive scope of its calls into the application"),
                        ("/g/{slug}", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                        ("/o", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                        ("/o/{slug}", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                    ]),
                    reports: vec![Boundary::Task],
                })
            }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to lists_each_path_and_route_not_generated_and_is_reported_once_by_the_task {
                    equal(Outcome {
                        ended: failures(&[
                            ("/a", "try_generate did not wait for the generation of /a: application code panicked in the reactive scope of its calls into the application"),
                            ("/g/{slug}", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                            ("/o", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                            ("/o/{slug}", "the paths of the route were not resolved: application code panicked in the reactive scope of the calls of try_generate into the application"),
                        ]),
                        reports: vec![Boundary::Task],
                    })
                }
            }
        }
    }

    expect(panic_in_scope(scope, origin)) as a_panic_of_the_view_of_a_static_page_itself {
        let scope = Scope::StaticPageOfACacheMiss;
        let origin = Origin::ThePlaceItself;
        to answers_the_cache_miss_with_500_and_is_reported_by_the_task {
            equal(Outcome { ended: Ended::Answered(500), reports: vec![Boundary::Task] })
        }
    }
}
