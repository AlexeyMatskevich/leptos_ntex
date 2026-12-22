//! Which reactive scope a task that application code spawns runs in, and how
//! long that scope lives.
//!
//! The rows are places where the adapter runs application code inside a
//! reactive scope of a request or of static generation: the render of a page
//! by `handle_response_inner`, the render of the shell of
//! `file_and_error_handler_with_context` on a miss, the context of a file
//! that it serves, the dispatch of a server function, the render of a page by
//! a static route for a cache miss, the calls of `try_generate` into the
//! application outside the render of a page, and a regeneration function of
//! a static page.
//! The `additional_context` callback spawns the task in the first six rows,
//! and the regeneration function itself in the seventh. In the last row the
//! task is spawned outside these scopes, while an Owner of the caller, which
//! the caller cleans up once the task has ended, is current on the thread.
//!
//! How the task is spawned is a third characteristic: through `Server::spawn`
//! of `NtexServerFnBackend`, or through `leptos::task::spawn_local` and
//! `spawn`, which run on `NtexExecutor`; `spawn` of leptos 0.8.23 wraps the
//! task in a `ScopedFuture` of the Owner current where it is called. A task
//! of the executor does not hold the scope it is spawned in: its rows take
//! one end for each place, and its first poll and what it reads after the
//! end of the scope show the context it runs in. `spawn_local` takes the
//! page, the server function and the place outside a scope: `spawn` and
//! `spawn_local` reach the two methods of `NtexExecutor`, which spawn a task
//! in one way. `resumed_after_end` of a row says the task ran again after
//! the work of its scope ended, and with which marker.
//!
//! How the rest of the scope ends is a second characteristic. Pruned
//! combinations:
//! - A served file has no body that holds its scope: the work of the scope
//!   of its context ends when the handler returns, so one row covers that
//!   end. A second row of a served file closes a `RequestScope` opened
//!   before the request while the task waits. For the other places, other
//!   tables close such a scope while it is kept:
//!   `a_task_of_the_server_function_backend_that_keeps_the_scope_of_a_page`
//!   in `panic_boundary` while a task of `Server::spawn` keeps the scope of a
//!   page; `cleanup_hook_scope` in `owner_lifecycle` while the response of
//!   the shell or of a server function holds its scope;
//!   `the_render_of_a_page_whose_request_scope_closes` in
//!   `static_routes::work_owner_specs` for the render of a page by a static
//!   route; and `expect_regeneration_factory_lifetime` in the integration
//!   test `static_factory_lifetime` for the streams of the regeneration
//!   functions of a static page. `try_generate` creates the life of its
//!   calls into the application outside the render of a page with no request
//!   scope.
//! - The calls of `try_generate` and a regeneration function have no
//!   response: the work of their scope ends with `try_generate` and the
//!   static generation of the pages that it started, or when the stream of
//!   the function is dropped, so one row covers each.
//! - The shell is rendered by the same function as a page, and the fixture
//!   has no point after the shell's application code ran and before its
//!   headers exist, since that code does not wait. The cancellation before
//!   the headers is a row of the page, whose stream builder waits, and of the
//!   server function, which waits.
//! - The HTTP/1 and HTTP/2 services of ntex drop the body of a response to
//!   `HEAD` without polling it, as the row of a body dropped before its end
//!   does.
//! - The response of a static route does not hold the scope of the render
//!   of its page: the static generation of the page, not the response, holds
//!   that scope, so one row covers the ends of the response.

use super::support;
use super::support::runtime::within;
use crate::handle_response_inner;
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use lets_expect::lets_expect;
use ntex::web::test;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
struct Marker(u8);

fn marker() -> Option<u8> {
    use_context::<Marker>().map(|marker| marker.0)
}

/// Where application code spawns the task.
#[derive(Clone, Copy)]
enum LifeKind {
    /// The render of a page by `handle_response_inner`.
    Page,
    /// The render of the shell of `file_and_error_handler_with_context` for
    /// a path without a file.
    FallbackShell,
    /// The context of a file that `file_and_error_handler_with_context`
    /// serves.
    FileHit,
    /// The dispatch of a server function by `handle_server_fns_with_context`.
    ServerFn,
    /// The render of a page by a static route for a cache miss.
    StaticRender,
    /// The call of the `additional_context` callback by `try_generate`
    /// outside the render of a page.
    GeneratorContext,
    /// A regeneration function of a static page that `try_generate`
    /// renders.
    Regeneration,
    /// None of these: the fixture spawns the task while an Owner of its
    /// own, which provides the marker, is current.
    Outside,
}

/// How application code spawns the task.
#[derive(Clone, Copy)]
enum SpawnApi {
    /// `Server::spawn` of `NtexServerFnBackend`.
    ServerSpawn,
    /// `leptos::task::spawn`.
    ExecutorSpawn,
    /// `leptos::task::spawn_local`.
    ExecutorSpawnLocal,
}

/// How the work of the scope, other than the task, ends.
#[derive(Clone, Copy)]
enum End {
    /// The response body is read to its end.
    BodyCompleted,
    /// The response is dropped before its body was read.
    BodyDroppedEarly,
    /// The future of the response is dropped before the response exists.
    CancelledBeforeHeaders,
    /// The future of the response is dropped in the poll in which the
    /// task was spawned, before the task was first polled.
    EndedBeforeFirstPoll,
    /// The work of a scope without a response is done: `try_generate` has
    /// returned, or the stream of the regeneration function was dropped after
    /// it ended.
    WorkDone,
    /// The response body is read to its end, and then a `RequestScope`
    /// opened before the request closes while the task waits.
    ScopeClosedWhileTheTaskWaits,
}

/// What the task saw and when the scope it was spawned in was cleaned up.
#[derive(Debug, PartialEq)]
struct TaskFate {
    /// The marker of the scope that the first poll of the task read.
    first_poll: Option<u8>,
    /// The marker that the task read when it ran again after the work of
    /// the scope ended; `None` also when the close of the `RequestScope` of
    /// [`End::ScopeClosedWhileTheTaskWaits`] dropped the task before it ran
    /// again.
    resumed_after_end: Option<u8>,
    /// The marker that a value the task owns read in its destructor.
    destroyed_in_context: Option<u8>,
    /// Runs of the `on_cleanup` hook of the scope after its work ended
    /// and before the task was let finish.
    cleanups_while_task_runs: usize,
    /// Runs of that hook once the task finished.
    cleanups_after_task_ends: usize,
}

/// Records the marker that is visible where it is dropped.
struct DropProbe(Arc<Mutex<Option<u8>>>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = marker();
    }
}

type Slot<T> = Arc<Mutex<Option<T>>>;

fn slot<T>(value: T) -> Slot<T> {
    Arc::new(Mutex::new(Some(value)))
}

/// The receivers that the fixture awaits.
struct Events {
    started: futures::channel::oneshot::Receiver<()>,
    release: futures::channel::oneshot::Sender<()>,
    done: futures::channel::oneshot::Receiver<Option<u8>>,
    cleaned: futures::channel::oneshot::Receiver<()>,
}

/// The `additional_context` side of the fixture.
#[derive(Clone)]
struct TaskProbe {
    started: Slot<futures::channel::oneshot::Sender<()>>,
    release: Slot<futures::channel::oneshot::Receiver<()>>,
    done: Slot<futures::channel::oneshot::Sender<Option<u8>>>,
    cleaned_signal: Slot<futures::channel::oneshot::Sender<()>>,
    cleanups: Arc<AtomicUsize>,
    first_poll: Arc<Mutex<Option<u8>>>,
    destroyed: Arc<Mutex<Option<u8>>>,
    hold_response: bool,
    api: SpawnApi,
}

impl TaskProbe {
    fn new(api: SpawnApi, hold_response: bool) -> (Self, Events) {
        let (started_tx, started) = futures::channel::oneshot::channel();
        let (release, release_rx) = futures::channel::oneshot::channel();
        let (done_tx, done) = futures::channel::oneshot::channel();
        let (cleaned_tx, cleaned) = futures::channel::oneshot::channel();
        let probe = Self {
            started: slot(started_tx),
            release: slot(release_rx),
            done: slot(done_tx),
            cleaned_signal: slot(cleaned_tx),
            cleanups: Arc::new(AtomicUsize::new(0)),
            first_poll: Arc::new(Mutex::new(None)),
            destroyed: Arc::new(Mutex::new(None)),
            hold_response,
            api,
        };
        let events = Events {
            started,
            release,
            done,
            cleaned,
        };
        (probe, events)
    }

    /// The `additional_context` callback: provides the marker, registers the
    /// cleanup hook and spawns the task as `api` says.
    fn context(&self) {
        use server_fn::server::Server;
        provide_context(Marker(42));
        if self.hold_response {
            provide_context(HoldResponse);
        }
        let cleanups = self.cleanups.clone();
        let cleaned = self.cleaned_signal.clone();
        on_cleanup(move || {
            cleanups.fetch_add(1, Ordering::SeqCst);
            if let Some(signal) = cleaned.lock().unwrap().take() {
                let _ = signal.send(());
            }
        });
        let started = self
            .started
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let release = self
            .release
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let done = self
            .done
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let first_poll = self.first_poll.clone();
        let owned = DropProbe(self.destroyed.clone());
        let task = async move {
            let _owned = owned;
            *first_poll.lock().unwrap() = marker();
            let _ = started.send(());
            let _ = release.await;
            let _ = done.send(marker());
        };
        match self.api {
            SpawnApi::ServerSpawn => {
                <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(task)
                    .expect("the backend spawns the task")
            }
            SpawnApi::ExecutorSpawn => leptos::task::spawn(task),
            SpawnApi::ExecutorSpawnLocal => leptos::task::spawn_local(task),
        }
    }
}

/// Makes `task_ownership_probe` wait forever, so that its dispatch can be
/// dropped before its response exists.
#[derive(Clone, Copy)]
struct HoldResponse;

#[server(name = TaskOwnershipProbe, prefix = "/task_ownership", endpoint = "probe", server = crate::NtexServerFnBackend)]
async fn task_ownership_probe() -> Result<(), ServerFnError> {
    if use_context::<HoldResponse>().is_some() {
        futures::future::pending::<()>().await;
    }
    Ok(())
}

/// An empty stream that says when it is dropped.
struct EmptyUntilDropped(Option<futures::channel::oneshot::Sender<()>>);

impl futures::Stream for EmptyUntilDropped {
    type Item = ();

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        std::task::Poll::Ready(None)
    }
}

impl Drop for EmptyUntilDropped {
    fn drop(&mut self) {
        if let Some(dropped) = self.0.take() {
            let _ = dropped.send(());
        }
    }
}

/// An app whose page `/static/1` is rendered by a static route whose
/// regeneration function is `regenerate`.
fn regenerating_app(
    regenerate: impl Fn() -> EmptyUntilDropped + Send + Sync + 'static,
) -> impl IntoView {
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::{StaticParamsMap, StaticRoute},
    };
    let regenerate = Arc::new(regenerate);
    let route = StaticRoute::new()
        .prerender_params(|| async {
            let mut params = StaticParamsMap::new();
            params.insert("id", vec!["1".to_owned()]);
            params
        })
        .regenerate(move |_| regenerate());
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/static/:id") ssr=SsrMode::Static(route) view=|| "static page"/>
            </Routes>
        </Router>
    }
}

/// An app whose page `/static` is rendered by a static route.
fn static_app() -> impl IntoView {
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/static") ssr=SsrMode::Static(StaticRoute::new()) view=|| "static page"/>
            </Routes>
        </Router>
    }
}

fn pending_builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(futures::future::pending())
}

fn ready_body(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async {
        Box::pin(futures::stream::iter([
            "<!DOCTYPE html><html><head></head><body>page</body></html>".to_owned(),
        ])) as PinnedStream<String>
    })
}

async fn started(events: &mut Events) {
    within(
        "the task is polled while its scope runs",
        &mut events.started,
    )
    .await
    .expect("the task reports its first poll");
}

/// Ends a response of `end` that `response` produces.
async fn end_response(
    end: End,
    events: &mut Events,
    response: impl std::future::Future<Output = ntex::web::HttpResponse>,
) {
    let mut response = std::pin::pin!(response);
    match end {
        End::BodyCompleted | End::ScopeClosedWhileTheTaskWaits => {
            let mut response = response.await;
            started(events).await;
            let body = test::load_stream(response.take_body()).await.unwrap();
            assert!(!body.is_empty(), "the response must have a body");
        }
        End::BodyDroppedEarly => {
            let response = response.await;
            started(events).await;
            drop(response);
        }
        End::CancelledBeforeHeaders => {
            let first = futures::future::select(response.as_mut(), &mut events.started);
            match within("the task is polled while the request runs", first).await {
                futures::future::Either::Left(_) => {
                    panic!("the fixture must stop before a response exists")
                }
                futures::future::Either::Right((started, _)) => {
                    started.expect("the task reports its first poll");
                }
            }
        }
        End::WorkDone => unreachable!("a scope without a response has no response to end"),
        End::EndedBeforeFirstPoll => {
            assert!(
                futures::poll!(response.as_mut()).is_pending(),
                "the fixture must stop before a response exists"
            );
        }
    }
}

/// Drives the work of a scope of `kind` to `end` while the task that `api`
/// spawned in it waits, then lets the task finish.
fn task_fate(api: SpawnApi, kind: LifeKind, end: End) -> TaskFate {
    support::runtime::run(move || async move {
        let (probe, mut events) = TaskProbe::new(
            api,
            matches!(end, End::CancelledBeforeHeaders | End::EndedBeforeFirstPoll),
        );
        let context = probe.clone();
        let mut caller = None;
        let scope = matches!(end, End::ScopeClosedWhileTheTaskWaits).then(crate::RequestScope::new);
        match kind {
            LifeKind::Outside => {
                // No route of the adapter installs the executor here.
                let _ = crate::try_init_executor();
                let owner = leptos::reactive::owner::Owner::new_root(None);
                owner.set();
                context.context();
                started(&mut events).await;
                caller = Some(owner);
            }
            LifeKind::Page => {
                let response = handle_response_inner(
                    move || context.context(),
                    || "page",
                    test::TestRequest::get().uri("/").to_http_request(),
                    ntex::http::Payload::None,
                    match end {
                        End::CancelledBeforeHeaders | End::EndedBeforeFirstPoll => pending_builder,
                        End::BodyCompleted
                        | End::BodyDroppedEarly
                        | End::ScopeClosedWhileTheTaskWaits => ready_body,
                        End::WorkDone => unreachable!("a page has a response to end"),
                    },
                );
                end_response(end, &mut events, response).await;
            }
            LifeKind::FallbackShell | LifeKind::FileHit => {
                let root = super::support::root::TempRoot::new("task_ownership");
                std::fs::write(root.path().join("hello.txt"), "world").unwrap();
                let options = LeptosOptions::builder()
                    .output_name("task_ownership")
                    .site_root(root.path().to_string_lossy().into_owned())
                    .site_pkg_dir("")
                    .build();
                let app = test::init_service(
                    ntex::web::App::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .route(
                            "/{tail}*",
                            crate::file_and_error_handler_with_context::<_, (), ()>(
                                move || context.context(),
                                |_| view! { <p>"missing"</p> },
                            ),
                        ),
                )
                .await;
                let uri = match kind {
                    LifeKind::FileHit => "/hello.txt",
                    _ => "/missing.txt",
                };
                let request = test::TestRequest::with_uri(uri).to_request();
                let response = async { test::call_service(&app, request).await };
                end_response(end, &mut events, response).await;
            }
            LifeKind::StaticRender => {
                use crate::LeptosRoutes;
                let root = super::support::root::TempRoot::new("task_ownership_static");
                let options = LeptosOptions::builder()
                    .output_name("task_ownership_static")
                    .site_root(root.path().to_string_lossy().into_owned())
                    .site_pkg_dir("")
                    .build();
                let (routes, generator) =
                    crate::generate_route_list_with_exclusions_and_ssg_and_context(
                        static_app,
                        None,
                        || {},
                    );
                drop(generator);
                let app = test::init_service(
                    ntex::web::App::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .leptos_routes_with_context(routes, move || context.context(), static_app),
                )
                .await;
                let request = test::TestRequest::with_uri("/static").to_request();
                let response = async { test::call_service(&app, request).await };
                end_response(end, &mut events, response).await;
            }
            LifeKind::GeneratorContext => {
                let root = super::support::root::TempRoot::new("task_ownership_generator");
                let options = LeptosOptions::builder()
                    .output_name("task_ownership_generator")
                    .site_root(root.path().to_string_lossy().into_owned())
                    .site_pkg_dir("")
                    .build();
                // The callback runs the context of the row in the resolution
                // of the static paths alone: after the walk, and without a
                // request.
                let walked = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let (_, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    static_app,
                    None,
                    {
                        let walked = walked.clone();
                        move || {
                            if walked.load(Ordering::SeqCst)
                                && use_context::<crate::Request>().is_none()
                            {
                                context.context();
                            }
                        }
                    },
                );
                walked.store(true, Ordering::SeqCst);
                generator
                    .try_generate(&options)
                    .await
                    .expect("static generation");
                started(&mut events).await;
            }
            LifeKind::Regeneration => {
                let root = super::support::root::TempRoot::new("task_ownership_regeneration");
                let options = LeptosOptions::builder()
                    .output_name("task_ownership_regeneration")
                    .site_root(root.path().to_string_lossy().into_owned())
                    .site_pkg_dir("")
                    .build();
                let (dropped_signal, dropped) = futures::channel::oneshot::channel();
                let dropped_signal = slot(dropped_signal);
                let app_fn = move || {
                    let context = context.clone();
                    let dropped_signal = dropped_signal.clone();
                    regenerating_app(move || {
                        context.context();
                        EmptyUntilDropped(dropped_signal.lock().unwrap().take())
                    })
                };
                let (_, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    app_fn,
                    None,
                    || {},
                );
                generator
                    .try_generate(&options)
                    .await
                    .expect("static generation");
                within(
                    "the stream of the function is dropped once it ends",
                    dropped,
                )
                .await
                .expect("the stream reports its drop");
                started(&mut events).await;
            }
            LifeKind::ServerFn => {
                let app = test::init_service(ntex::web::App::new().service(
                    ntex::web::resource("/task_ownership/probe").route(
                        crate::handle_server_fns_with_context(move || context.context()),
                    ),
                ))
                .await;
                let request = test::TestRequest::post()
                    .uri("/task_ownership/probe")
                    .to_request();
                let response = async { test::call_service(&app, request).await };
                end_response(end, &mut events, response).await;
            }
        }
        if matches!(end, End::EndedBeforeFirstPoll) {
            started(&mut events).await;
        }
        drop(scope);
        let cleanups_while_task_runs = probe.cleanups.load(Ordering::SeqCst);
        let _ = events.release.send(());
        let resumed_after_end =
            match within("the task finishes once it is released", events.done).await {
                Ok(marker) => marker,
                Err(futures::channel::oneshot::Canceled)
                    if matches!(end, End::ScopeClosedWhileTheTaskWaits) =>
                {
                    None
                }
                Err(futures::channel::oneshot::Canceled) => panic!("the task reports its end"),
            };
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        let _ = ntex::time::timeout(super::step_deadline(), events.cleaned).await;
        TaskFate {
            first_poll: *probe.first_poll.lock().unwrap(),
            resumed_after_end,
            destroyed_in_context: *probe.destroyed.lock().unwrap(),
            cleanups_while_task_runs,
            cleanups_after_task_ends: probe.cleanups.load(Ordering::SeqCst),
        }
    })
}

lets_expect! {
    expect(task_fate(SpawnApi::ServerSpawn, kind, end)) as a_task_spawned_through_the_server_function_backend {
        let kind = LifeKind::Page;
        let end = End::BodyCompleted;

        to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
            equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
        }
        when the_page_body_is_dropped_before_its_end {
            let end = End::BodyDroppedEarly;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }
        when the_page_is_cancelled_before_its_headers {
            let end = End::CancelledBeforeHeaders;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }
        when the_page_is_cancelled_before_the_task_is_first_polled {
            let end = End::EndedBeforeFirstPoll;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_while_the_fallback_renders_its_shell {
            let kind = LifeKind::FallbackShell;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
            when the_shell_body_is_dropped_before_its_end {
                let end = End::BodyDroppedEarly;
                to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
        }

        when it_is_spawned_by_the_context_of_a_file_that_the_fallback_serves {
            let kind = LifeKind::FileHit;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
            when the_request_scope_closes_while_the_task_waits {
                let end = End::ScopeClosedWhileTheTaskWaits;
                to ends_that_scope_at_the_close_and_is_dropped_without_an_owner {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: None, destroyed_in_context: None, cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
        }

        when it_is_spawned_while_a_server_function_is_dispatched {
            let kind = LifeKind::ServerFn;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
            when the_response_body_is_dropped_before_its_end {
                let end = End::BodyDroppedEarly;
                to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
            when the_dispatch_is_cancelled_before_its_headers {
                let end = End::CancelledBeforeHeaders;
                to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
            when the_dispatch_is_cancelled_before_the_task_is_first_polled {
                let end = End::EndedBeforeFirstPoll;
                to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
        }

        when it_is_spawned_while_a_static_route_renders_its_page {
            let kind = LifeKind::StaticRender;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_while_try_generate_calls_the_context_callback {
            let kind = LifeKind::GeneratorContext;
            let end = End::WorkDone;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_by_a_regeneration_function_of_a_static_page {
            let kind = LifeKind::Regeneration;
            let end = End::WorkDone;
            to runs_in_the_scope_it_was_spawned_in_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_outside_a_scope_of_the_adapter_under_an_owner_of_the_caller {
            let kind = LifeKind::Outside;
            let end = End::WorkDone;
            to runs_without_a_current_owner {
                equal(TaskFate { first_poll: None, resumed_after_end: None, destroyed_in_context: None, cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }
    }

    expect(task_fate(api, kind, end)) as a_task_spawned_through_the_executor {
        let api = SpawnApi::ExecutorSpawnLocal;
        let kind = LifeKind::Page;
        let end = End::BodyCompleted;

        to runs_without_a_current_owner_and_goes_on_after_the_scope_ended {
            equal(TaskFate { first_poll: None, resumed_after_end: None, destroyed_in_context: None, cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
        }
        when it_is_spawned_while_a_server_function_is_dispatched {
            let kind = LifeKind::ServerFn;
            to runs_without_a_current_owner_and_goes_on_after_the_scope_ended {
                equal(TaskFate { first_poll: None, resumed_after_end: None, destroyed_in_context: None, cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
            }
        }
        when it_is_spawned_outside_a_scope_of_the_adapter_under_an_owner_of_the_caller {
            let kind = LifeKind::Outside;
            let end = End::WorkDone;
            to runs_without_a_current_owner {
                equal(TaskFate { first_poll: None, resumed_after_end: None, destroyed_in_context: None, cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_with_spawn_which_keeps_the_owner_it_was_spawned_under {
            let api = SpawnApi::ExecutorSpawn;
            to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
            }
            when it_is_spawned_while_the_fallback_renders_its_shell {
                let kind = LifeKind::FallbackShell;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_by_the_context_of_a_file_that_the_fallback_serves {
                let kind = LifeKind::FileHit;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_while_a_server_function_is_dispatched {
                let kind = LifeKind::ServerFn;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_while_a_static_route_renders_its_page {
                let kind = LifeKind::StaticRender;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_while_try_generate_calls_the_context_callback {
                let kind = LifeKind::GeneratorContext;
                let end = End::WorkDone;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_by_a_regeneration_function_of_a_static_page {
                let kind = LifeKind::Regeneration;
                let end = End::WorkDone;
                to runs_in_the_scope_it_was_spawned_in_and_goes_on_after_the_scope_ended {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 1, cleanups_after_task_ends: 1 })
                }
            }
            when it_is_spawned_outside_a_scope_of_the_adapter_under_an_owner_of_the_caller {
                let kind = LifeKind::Outside;
                let end = End::WorkDone;
                to runs_under_the_owner_it_was_spawned_under {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
        }
    }
}
