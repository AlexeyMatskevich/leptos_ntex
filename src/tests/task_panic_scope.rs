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
//!
//! A third subject is what such a panic does to the regeneration of a static
//! page with two regeneration functions, once the render that installs the
//! regeneration, [`Installer`], has ended: whether the next event of each
//! stream renders the page again. The rows are the application code that
//! spawns the task, [`Spawner`], through each [`Origin`] that spawns a task,
//! and the moment of the panic, [`Moment`]. A render of the regeneration is
//! the boundary row: the regeneration does not hold the scope of that
//! render. Pruned: a task spawned by a regeneration function, by a poll of
//! its stream or by a render of the regeneration panicking while the page is
//! published: the functions are called, their streams polled and the renders
//! of the regeneration started by events of those streams after the page is
//! published.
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
    assert!(
        !matches!(origin, Origin::ThePlaceItself) || matches!(scope, Scope::StaticPageOfACacheMiss),
        "panic_in_scope is written for the rows of its table, where the place itself panics only \
         for a cache miss; revisit it for {scope:?} {origin:?}"
    );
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
        let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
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
    /// The stream was dropped before the event.
    StreamDropped,
    /// The stream was not polled within the wait of the leaf.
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
    /// The page is on disk once the installing render has ended.
    published: bool,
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

/// The task of a row: it waits for its gate, says that it panics, and
/// panics with its payload, without the panic hook.
struct PanickingTask {
    gate: futures::channel::oneshot::Receiver<()>,
    to_the_fixture: futures::channel::oneshot::Sender<()>,
    to_the_publication: std::sync::mpsc::Sender<()>,
    payload: String,
}

impl PanickingTask {
    fn spawn(self, origin: Origin) {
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
            Origin::ThePlaceItself => unreachable!("the rows of the regeneration spawn a task"),
        }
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
    /// Spawns the task when `spawner` is the spawner of the row.
    fn spawn_from(&self, spawner: Spawner) {
        if spawner == self.spawner
            && let Some(task) = self.task.lock().unwrap().take()
        {
            task.spawn(self.origin);
        }
    }

    /// One render of the page; the first spawns the task for
    /// [`Spawner::TheRender`], the second for
    /// [`Spawner::ARenderOfTheRegeneration`].
    fn render(&self) {
        use std::sync::atomic::Ordering;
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
        let started_by = std::mem::take(&mut *self.yielded.lock().unwrap());
        let _ = self.renders.unbounded_send(started_by);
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
    /// the first task of the chain for [`FirstTask::TheCall`].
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
                            "regen"
                        }
                    />
                </ParentRoute>
            </Routes>
        </Router>
    }
}

/// Whether `event` happens within the wait of the leaf.
async fn happens_within(event: impl std::future::Future) -> bool {
    matches!(
        futures::future::select(
            std::pin::pin!(event),
            std::pin::pin!(ntex::time::sleep(wait())),
        )
        .await,
        futures::future::Either::Left(_)
    )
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
/// of the row panic at `moment`, and then sends an event to each stream
/// that was polled and is not dropped, the first stream first, and waits for
/// the render that it starts.
fn regenerated_after(
    spawner: Spawner,
    moment: Moment,
    origin: Origin,
    installer: Installer,
) -> Regenerated {
    use futures::channel::{mpsc, oneshot};
    assert!(
        !matches!(origin, Origin::ThePlaceItself)
            && (moment == Moment::OnceTheStreamsRun || spawner == Spawner::TheRender),
        "regenerated_after is written for the rows of its table, where a task panics and only \
         the task of the installing render panics while the page is published; revisit it for \
         {spawner:?} {moment:?} {origin:?}"
    );
    let payload = format!("task panic scope: {spawner:?} {moment:?} {origin:?} {installer:?}");
    let panicking = payload.clone();
    let (published, boundary, first, second) = run_ntex(async move {
        let root = temp_site_root("task_panic_scope_regeneration");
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
            crate::static_routes::test_hooks::on_publication(
                root.join("regen/1.html"),
                Box::new(move || {
                    let _ = gate.send(());
                    let _ = panicked_in_the_publication.recv_timeout(crate::tests::step_deadline());
                    Ok(())
                }),
            )
        });
        let installed = async {
            match installer {
                Installer::Startup => {
                    let _ = generator.try_generate(&options).await;
                }
                Installer::CacheMiss => {
                    let app = test::init_service(NtexApp::new().state(options.clone()).configure(
                        |cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone()),
                    ))
                    .await;
                    let _ = test::call_service(
                        &app,
                        test::TestRequest::with_uri("/regen/1").to_request(),
                    )
                    .await;
                }
            }
        };
        happens_within(installed).await;
        let published = root.join("regen/1.html").is_file();
        let mut running = Vec::new();
        for polled in polled {
            running.push(happens_within(polled).await);
        }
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
        let mut next = Vec::new();
        let after_the_panic = [Event::OfTheFirstStream, Event::OfTheSecondStream];
        for (((events, mut dropped), running), event) in
            events.iter().zip(dropped).zip(running).zip(after_the_panic)
        {
            next.push(if !running {
                NextEvent::StreamNotInstalled
            } else if dropped.try_recv().is_err() || events.unbounded_send(event).is_err() {
                NextEvent::StreamDropped
            } else if rendered_by(&mut renders, event).await {
                NextEvent::RendersThePage
            } else {
                NextEvent::NoRenderWithinTheWait
            });
        }
        drop(routes);
        let mut next = next.into_iter();
        (
            published,
            boundary,
            next.next().unwrap(),
            next.next().unwrap(),
        )
    });
    Regenerated {
        published,
        boundary,
        first,
        second,
        reports: reports_of(&payload),
    }
}

lets_expect! {
    expect(regenerated_after(spawner, moment, origin, installer)) as a_panic_of_a_task_spawned_for_a_static_page_with_regeneration {
        let moment = Moment::OnceTheStreamsRun;
        let origin = Origin::Executor;
        let installer = Installer::Startup;
        let both_streams_render_the_page = Regenerated {
            published: true,
            boundary: None,
            first: NextEvent::RendersThePage,
            second: NextEvent::RendersThePage,
            reports: vec![Boundary::Task],
        };
        let only_the_second_stream_renders_the_page = Regenerated {
            published: true,
            boundary: None,
            first: NextEvent::StreamDropped,
            second: NextEvent::RendersThePage,
            reports: vec![Boundary::Task],
        };

        when the_render_that_installs_the_regeneration_spawned_it {
            let spawner = Spawner::TheRender;
            to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                }
            }
            when it_panics_while_the_page_is_published {
                let moment = Moment::WhileThePageIsPublished;
                to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                }
                when a_cache_miss_rendered_the_page {
                    let installer = Installer::CacheMiss;
                    to installs_both_streams_and_keeps_them_rendering_the_page { equal(both_streams_render_the_page) }
                    when the_task_was_spawned_through_the_server_function_backend {
                        let origin = Origin::ServerSpawn;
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
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                }
            }
        }

        when the_first_poll_of_the_first_stream_spawned_it {
            let spawner = Spawner::TheFirstStream;
            to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    to drops_the_first_stream_and_keeps_the_second_rendering_the_page { equal(only_the_second_stream_renders_the_page) }
                }
            }
        }

        when a_render_that_an_event_of_the_first_stream_started_spawned_it {
            let spawner = Spawner::ARenderOfTheRegeneration;
            let both_streams_render_the_page = Regenerated {
                published: true,
                boundary: Some(NextEvent::RendersThePage),
                first: NextEvent::RendersThePage,
                second: NextEvent::RendersThePage,
                reports: vec![Boundary::Task],
            };
            to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            when the_task_was_spawned_through_the_server_function_backend {
                let origin = Origin::ServerSpawn;
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
            }
            when a_cache_miss_rendered_the_page {
                let installer = Installer::CacheMiss;
                to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                when the_task_was_spawned_through_the_server_function_backend {
                    let origin = Origin::ServerSpawn;
                    to keeps_both_streams_rendering_the_page { equal(both_streams_render_the_page) }
                }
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
/// it starts.
fn after_a_nested_panic(
    depth: Depth,
    last: Last,
    first_scope: FirstScope,
    first_task: FirstTask,
) -> AfterTheNestedPanic {
    use futures::channel::{mpsc, oneshot};
    let payload =
        format!("task panic scope: nested {depth:?} {last:?} {first_scope:?} {first_task:?}");
    let panicking = payload.clone();
    let (waiting, first, second) = run_ntex(async move {
        let root = temp_site_root("task_panic_scope_nested");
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
        happens_within(generator.try_generate(&options)).await;
        let mut running = Vec::new();
        for polled in polled {
            running.push(happens_within(polled).await);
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
        let waiting =
            match futures::future::select(waiting_done, std::pin::pin!(ntex::time::sleep(wait())))
                .await
            {
                futures::future::Either::Left((Ok(()), _)) => WaitingTaskFate::RanToItsEnd,
                futures::future::Either::Left((Err(_), _)) => WaitingTaskFate::Cancelled,
                futures::future::Either::Right(_) => WaitingTaskFate::NotWithinTheWait,
            };
        let mut next = Vec::new();
        let after_the_panic = [Event::OfTheFirstStream, Event::OfTheSecondStream];
        for (((events, mut dropped), running), event) in
            events.iter().zip(dropped).zip(running).zip(after_the_panic)
        {
            next.push(if !running {
                NextEvent::StreamNotInstalled
            } else if dropped.try_recv().is_err() || events.unbounded_send(event).is_err() {
                NextEvent::StreamDropped
            } else if rendered_by(&mut renders, event).await {
                NextEvent::RendersThePage
            } else {
                NextEvent::NoRenderWithinTheWait
            });
        }
        drop(routes);
        let mut next = next.into_iter();
        (waiting, next.next().unwrap(), next.next().unwrap())
    });
    AfterTheNestedPanic {
        waiting,
        first,
        second,
        reports: reports_of(&payload),
    }
}

lets_expect! {
    expect(after_a_nested_panic(depth, last, first_scope, first_task)) as a_panic_of_a_task_spawned_by_a_task_of_a_regeneration_function {
        let depth = Depth::One;
        let last = Last::SpawnLocal;
        let first_task = FirstTask::TheCall;
        let ends_only_the_scope_of_the_first_function = AfterTheNestedPanic {
            waiting: WaitingTaskFate::RanToItsEnd,
            first: NextEvent::StreamDropped,
            second: NextEvent::RendersThePage,
            reports: vec![Boundary::Task],
        };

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
