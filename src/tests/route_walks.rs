//! A route walk of `generate_route_list` beside a page that a route of the
//! adapter, registered on an `App` or on a `ServiceConfig`, renders on
//! another thread, among them a page that walks the routes of an app itself,
//! beside the cleanup of such a page, beside the destruction of the payload
//! of a panic of a task that `NtexExecutor` runs on another thread, beside
//! the end of a walk on another thread, beside another walk, and inside the
//! app of a walk; and a walk beside the destruction of a value of the
//! application that the adapter holds on another thread: in the future of
//! `StaticRouteGenerator::try_generate`, in the handler of a route, in the
//! arguments of `LeptosRoutes::leptos_routes`, in a `PanicResponse` and in
//! the service of `get_server_fn_service`. A destruction, and the cleanup
//! of a page, starts before or after the walk; when the walk starts first,
//! the thread of a destruction runs before the walk what its scenario runs
//! before the destruction, and in some scenarios also an empty piece of
//! application code through the adapter. And a call of the adapter on
//! another thread while a walk runs, which waits for the walk only when it
//! runs application code, and a walk that starts inside the first step of a
//! batch of destructor steps on another thread.

use super::support::{
    gate::{Pass, gate},
    runtime::{Worker, happened, run, run_with, within, worker},
};
use super::*;
use crate::LeptosRoutes;
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use lets_expect::*;
use ntex::web::{App as NtexApp, test};
use std::future::Future;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::thread::{self, ThreadId};

/// The value that the loader of a resource of these scenarios returns.
const LOADED: &str = "LOADED-VALUE";

/// Held by the scenarios of [`a_call_beside_a_walk`], so that they run one
/// at a time in the process and the walk of one of them does not wait at
/// the gate for the walk of another of them.
static ONE_AT_A_TIME: std::sync::LazyLock<futures::lock::Mutex<()>> =
    std::sync::LazyLock::new(|| futures::lock::Mutex::new(()));

/// The output of `event` when it comes within the step deadline.
async fn by_the_deadline<T>(event: impl Future<Output = T>) -> Option<T> {
    ntex::time::timeout(super::step_deadline(), event)
        .await
        .ok()
}

/// What came first once a walk started while code of the application was
/// stopped on another thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WalkCame {
    /// A walk waited for the mark of the gate of the thread of that code to
    /// clear.
    WaitedForTheCode,
    /// The walk reached its app.
    ReachedItsApp,
}

/// The event that a walk waits for the code of a thread, which only a
/// process without other walks makes: the gate is one per process, so in a
/// process shared with other leaves the walk that waits may be theirs.
mod alone {
    use super::super::support::process;
    use futures::channel::mpsc;
    use std::fmt::Debug;

    /// A process in which no walk runs but those of the scenario of one
    /// leaf: the child process of that leaf, where only
    /// [`in_a_process_of_its_own`] makes it.
    #[derive(Clone, Copy)]
    pub(super) struct Alone(());

    /// The sender of the event that a walk waits for the code of the
    /// thread that hands it on.
    #[derive(Clone)]
    pub(super) struct WalkWaits(mpsc::UnboundedSender<()>);

    impl Alone {
        /// A channel of the event of [`WalkWaits`].
        pub(super) fn walk_waits(self) -> (WalkWaits, mpsc::UnboundedReceiver<()>) {
            let (sender, receiver) = mpsc::unbounded();
            (WalkWaits(sender), receiver)
        }
    }

    /// Has a send on `held_up` once a walk waits for the mark of the gate of
    /// the calling thread to clear; called by the stopped code before it
    /// stops.
    pub(super) fn report_a_walk_held_up_here(held_up: WalkWaits) {
        crate::routes::walk_gate::waits::on_walk_waiting_for_this_thread(move || {
            let _ = held_up.0.unbounded_send(());
        });
    }

    /// Has a send on `held_up` once the calling thread waits at the gate;
    /// called on a thread whose walk holds the code that another walk waits
    /// for, since such code holds the registry of gates rather than a mark.
    pub(super) fn report_a_wait_of_this_thread(held_up: WalkWaits) {
        crate::routes::walk_gate::waits::on_wait(std::thread::current().id(), move || {
            let _ = held_up.0.unbounded_send(());
        });
    }

    /// What `scenario` returned, in its `Debug` form, in the child process
    /// of the leaf, which plays `case`; `Err` with why the child did not
    /// exit with status 0 and one observation.
    pub(super) fn in_a_process_of_its_own<T: Debug>(
        case: &str,
        scenario: impl FnOnce(Alone) -> T,
    ) -> Result<String, String> {
        process::play(|_| process::observed(scenario(Alone(()))));
        process::answered(&process::this_test(), case).map(|report| report.observation)
    }
}

use alone::{
    Alone, WalkWaits, in_a_process_of_its_own, report_a_wait_of_this_thread,
    report_a_walk_held_up_here,
};

/// `value` as [`in_a_process_of_its_own`] returns what its scenario
/// returned.
fn shown(value: impl std::fmt::Debug) -> Result<String, String> {
    Ok(format!("{value:?}"))
}

/// The named step `step`: what came first of a send on `held_up`, which
/// [`report_a_walk_held_up_here`] makes, and an arrival of the walk in its
/// app on `arrivals`; `Err` with the message of the step when neither comes
/// within the step deadline.
async fn walk_came(
    step: &'static str,
    held_up: &mut mpsc::UnboundedReceiver<()>,
    arrivals: &mut mpsc::UnboundedReceiver<()>,
) -> Result<WalkCame, String> {
    let mut came = futures::stream::select(
        held_up.map(|()| WalkCame::WaitedForTheCode),
        arrivals.map(|()| WalkCame::ReachedItsApp),
    );
    happened(step, came.next())
        .await?
        .ok_or_else(|| format!("{step}: the senders of both events are gone"))
}

/// What `LeptosRoutes::leptos_routes` registers routes on: the
/// implementations of that trait.
#[derive(Clone, Copy, Debug)]
enum Registrar {
    /// An ntex `App`.
    TheApp,
    /// The `ServiceConfig` of `App::configure`, through
    /// `register_leptos_routes`.
    AServiceConfig,
}

impl Registrar {
    /// `app` with the routes of `paths` and `app_fn` registered through the
    /// implementation of `LeptosRoutes` that this names.
    fn register<St, M, F, IV>(
        self,
        app: NtexApp<St, (), (), M, F>,
        paths: Vec<crate::NtexRouteListing>,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> ntex::web::AppServices<St, (), (), M, F>
    where
        St: ntex::web::State,
        F: ntex::service::ServiceFactory<
                St,
                ntex::web::WebRequest<()>,
                Res = ntex::web::WebRequest<()>,
                Error = ntex::web::WebError<St, St::Error>,
                InitError = ntex::error::Failure,
            >,
        IV: IntoView + 'static,
    {
        match self {
            Self::TheApp => app.leptos_routes(paths, app_fn),
            Self::AServiceConfig => {
                app.configure(move |cfg| crate::register_leptos_routes(cfg, paths, app_fn))
            }
        }
    }
}

/// The polls of the future of the loader of a resource, and the channel on
/// which its page announces that it created the resource.
#[derive(Clone)]
struct Loads {
    polls: Arc<AtomicUsize>,
    created: mpsc::UnboundedSender<()>,
}

/// A resource whose loader counts the polls of its future in `polls`.
fn counted_resource(polls: Arc<AtomicUsize>) -> Resource<String> {
    Resource::new(
        || (),
        move |_| {
            let polls = polls.clone();
            async move {
                polls.fetch_add(1, Ordering::SeqCst);
                String::from(LOADED)
            }
        },
    )
}

#[component]
fn LoadingView() -> impl IntoView {
    let loads = expect_context::<Loads>();
    let data = counted_resource(loads.polls.clone());
    let _ = loads.created.unbounded_send(());
    view! {
        <Suspense fallback=move || view! { <span>"FALLBACK"</span> }>
            {move || Suspend::new(async move {
                let value = data.await;
                view! { <span>{value}</span> }
            })}
        </Suspense>
    }
}

/// An application whose page at `/page`, rendered in `mode`, loads a
/// resource and counts its loads in `loads`.
fn loading_app(mode: SsrMode, loads: Loads) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        provide_context(loads.clone());
        let mode = mode.clone();
        view! {
            <!DOCTYPE html>
            <html lang="en">
                <head>
                    <meta charset="utf-8"/>
                </head>
                <body>
                    <Router>
                        <Routes fallback=|| view! { <p>"Not Found"</p> }>
                            <Route path=path!("/page") ssr=mode view=LoadingView/>
                        </Routes>
                    </Router>
                </body>
            </html>
        }
        .into_any()
    }
}

/// A pass that one call of an app takes.
type HeldPass = Arc<Mutex<Option<Pass>>>;

/// A pass at which one call of the app of a walk stops, and the channel on
/// which that call announces its arrival there.
#[derive(Clone)]
struct Stop {
    pass: HeldPass,
    arrived: mpsc::UnboundedSender<()>,
}

/// An application whose first call announces its arrival and stops at the
/// pass of `stop` until the specification opens its gate.
fn stopping_app(stop: Stop) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        let held = stop.pass.lock().unwrap().take();
        if let Some(pass) = held {
            let _ = stop.arrived.unbounded_send(());
            pass.through_blocking();
        }
        view! {
            <Router>
                <Routes fallback=|| ()>
                    <Route path=path!("/walked") view=|| view! { <p>"walked"</p> }/>
                </Routes>
            </Router>
        }
        .into_any()
    }
}

/// The stop of the app whose routes the page of [`WalkingView`] walks.
#[derive(Clone)]
struct WalkOf(Stop);

#[component]
fn WalkingView() -> impl IntoView {
    let WalkOf(stop) = expect_context::<WalkOf>();
    let routes = crate::generate_route_list(stopping_app(stop));
    view! { <p>{routes.len()}</p> }
}

/// An application whose page at `/walks` walks the routes of an app that
/// stops at `stop`.
fn walking_app(stop: Stop) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        provide_context(WalkOf(stop.clone()));
        view! {
            <Router>
                <Routes fallback=|| view! { <p>"Not Found"</p> }>
                    <Route path=path!("/walks") ssr=SsrMode::Async view=WalkingView/>
                </Routes>
            </Router>
        }
        .into_any()
    }
}

/// Where the route walk of a scenario runs.
#[derive(Clone, Copy, Debug)]
enum Walker {
    /// On a thread that runs no application code through the adapter.
    AThreadOfItsOwn,
    /// In the page of a route of the adapter, on a runtime thread.
    APage,
}

/// The thread of a walk of a scenario.
enum Walking {
    Thread(oneshot::Receiver<()>),
    Page(Worker<String>),
}

impl Walking {
    /// Starts the walk of `walker`; a page that walks is registered through
    /// `registrar`.
    fn start(walker: Walker, stop: Stop, registrar: Registrar) -> Self {
        match walker {
            Walker::AThreadOfItsOwn => {
                let (ended, ending) = oneshot::channel();
                thread::spawn(move || {
                    let _ = crate::generate_route_list(stopping_app(stop));
                    let _ = ended.send(());
                });
                Self::Thread(ending)
            }
            Walker::APage => Self::Page(worker(move || async move {
                let app = walking_app(stop);
                let routes = crate::generate_route_list(app.clone());
                let service =
                    test::init_service(registrar.register(NtexApp::new(), routes, app)).await;
                let response = test::call_service(
                    &service,
                    test::TestRequest::with_uri("/walks").to_request(),
                )
                .await;
                String::from_utf8(test::read_body(response).await.to_vec()).unwrap()
            })),
        }
    }

    async fn ended(self) {
        match self {
            Self::Thread(ending) => {
                let _ = within("the walk ends", ending).await;
            }
            Self::Page(page) => {
                page.finished("the page that walks ends").await;
            }
        }
    }
}

/// What happened to the page beside the walk.
#[derive(Debug, PartialEq, Eq)]
struct Rendered {
    /// The walk reached its app, where it stops.
    walked: bool,
    /// The response of the page ended.
    ended: bool,
    /// Its body holds the value of its resource.
    loaded: bool,
    /// The polls of the future of the loader of its resource.
    polls: usize,
}

/// What the page beside a walk did.
const LOADED_ONCE: Rendered = Rendered {
    walked: true,
    ended: true,
    loaded: true,
    polls: 1,
};

/// A page on a runtime thread of its own whose response ends with the
/// html that `done` receives.
struct Page {
    worker: Worker<()>,
    done: oneshot::Receiver<String>,
    polls: Arc<AtomicUsize>,
}

impl Page {
    /// What happened to the page, when the walk reached its app as
    /// `walked` says.
    async fn rendered(self, walked: bool) -> Rendered {
        let html = if walked {
            by_the_deadline(self.done).await.and_then(Result::ok)
        } else {
            None
        };
        if html.is_some() {
            self.worker.finished("the page ends").await;
        }
        Rendered {
            walked,
            ended: html.is_some(),
            loaded: html.is_some_and(|html| html.contains(LOADED)),
            polls: self.polls.load(Ordering::SeqCst),
        }
    }
}

/// The page at `/page`, rendered in `mode` on a runtime thread of its own
/// and registered through `registrar`, as is the page of a walker that is a
/// page, beside a walk run by `walker`: once the page is registered, the walk
/// starts and stops in its app; the page is then requested and let on until
/// it creates its resource or waits for the walk at the gate between the
/// walk and the code that the adapter runs; then the walk is let through.
/// Whether the walk reaches its app and whether the page ends are observed
/// for the step deadline and reported as values.
///
/// It runs on a System without a request scope: part of the close of a
/// request scope runs as application code on the thread of the run, so it
/// would wait for a walk that never ends.
async fn beside_a_walk(walker: Walker, mode: SsrMode, registrar: Registrar) -> Rendered {
    let (beyond, mut met) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created: beyond.clone(),
    };
    let polls = loads.polls.clone();
    let (ready, registered) = oneshot::channel::<ThreadId>();
    let (go, requested) = oneshot::channel::<()>();
    let (sent, done) = oneshot::channel::<String>();
    let worker = worker(move || async move {
        let app = loading_app(mode, loads);
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(registrar.register(NtexApp::new(), routes, app)).await;
        let _ = ready.send(thread::current().id());
        let _ = requested.await;
        let response =
            test::call_service(&service, test::TestRequest::with_uri("/page").to_request()).await;
        let _ = sent.send(String::from_utf8(test::read_body(response).await.to_vec()).unwrap());
    });
    let page = Page {
        worker,
        done,
        polls,
    };
    let page_thread = within("the page is registered", registered)
        .await
        .expect("the page announces its thread");
    // What the registration sent is not the request meeting the walk.
    while met.try_recv().is_ok() {}
    crate::routes::walk_gate::waits::on_wait(page_thread, move || {
        let _ = beyond.unbounded_send(());
    });
    let (gate, pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived,
    };
    let walking = Walking::start(walker, stop, registrar);
    if by_the_deadline(arrivals.next()).await.is_none() {
        return page.rendered(false).await;
    }
    let _ = go.send(());
    within(
        "the page creates its resource or waits for the walk",
        met.next(),
    )
    .await;
    gate.open();
    walking.ended().await;
    page.rendered(true).await
}

lets_expect! {
    expect(run_with(ntex::rt::DefaultRuntime, move || beside_a_walk(walker, mode, registrar))) as a_page_rendered_while_a_route_walk_runs {
        let walker = Walker::AThreadOfItsOwn;
        let mode = SsrMode::Async;
        let registrar = Registrar::TheApp;

        to loads_its_resource_once {
            equal(LOADED_ONCE)
        }
        when the_routes_are_registered_on_a_service_config {
            let registrar = Registrar::AServiceConfig;
            to loads_its_resource_once {
                equal(LOADED_ONCE)
            }
        }
        when the_page_renders_in_order {
            let mode = SsrMode::InOrder;
            to loads_its_resource_once {
                equal(LOADED_ONCE)
            }
        }
        when the_page_streams_out_of_order {
            let mode = SsrMode::OutOfOrder;
            to loads_its_resource_once {
                equal(LOADED_ONCE)
            }
        }
        when the_page_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to loads_its_resource_once {
                equal(LOADED_ONCE)
            }
        }
        when the_walk_runs_in_the_page_of_another_route {
            let walker = Walker::APage;
            to loads_its_resource_once {
                equal(LOADED_ONCE)
            }
            when the_routes_are_registered_on_a_service_config {
                let registrar = Registrar::AServiceConfig;
                to loads_its_resource_once {
                    equal(LOADED_ONCE)
                }
            }
        }
    }
}

/// What the page of [`InsideAStepView`] does once it passes its stop.
#[derive(Clone, Copy, Debug)]
enum AfterItsStop {
    /// It creates its resource.
    CreatesItsResource,
    /// It walks the routes of [`inner_app`] and then creates its resource.
    WalksRoutesFirst,
}

/// The pass at which the page of [`InsideAStepView`] stops in its first
/// step, before it creates its resource, what it does once it passes, and
/// the channel of [`report_a_walk_held_up_here`] that it hands before it
/// stops.
#[derive(Clone)]
struct Inside(HeldPass, AfterItsStop, WalkWaits);

/// An application with one route, at `/inner`.
fn inner_app() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route path=path!("/inner") view=|| view! { <p>"inner"</p> }/>
            </Routes>
        </Router>
    }
}

#[component]
fn InsideAStepView() -> impl IntoView {
    let Inside(pass, after, held_up) = expect_context::<Inside>();
    let held = pass.lock().unwrap().take();
    if let Some(pass) = held {
        report_a_walk_held_up_here(held_up);
        pass.through_blocking();
        if let AfterItsStop::WalksRoutesFirst = after {
            let _ = crate::generate_route_list(inner_app);
        }
    }
    LoadingView()
}

/// An application whose page at `/page`, rendered in `mode`, stops in its
/// first step at `pass`, as [`Inside`] says with `held_up`, then does what
/// `after` says, and creates a resource that counts its loads in `loads`.
fn stopping_page_app(
    mode: SsrMode,
    pass: HeldPass,
    after: AfterItsStop,
    held_up: WalkWaits,
    loads: Loads,
) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        provide_context(loads.clone());
        provide_context(Inside(pass.clone(), after, held_up.clone()));
        let mode = mode.clone();
        view! {
            <!DOCTYPE html>
            <html lang="en">
                <head>
                    <meta charset="utf-8"/>
                </head>
                <body>
                    <Router>
                        <Routes fallback=|| view! { <p>"Not Found"</p> }>
                            <Route path=path!("/page") ssr=mode view=InsideAStepView/>
                        </Routes>
                    </Router>
                </body>
            </html>
        }
        .into_any()
    }
}

/// The page at `/page`, rendered in `mode` on a runtime thread of its own
/// and registered through `registrar`, which is inside its first step as a
/// walk starts on another thread: the page creates its resource once the
/// walk reached its app or a walk waits for the page, as [`walk_came`]
/// reads; when neither comes, the walk did not reach its app.
async fn a_walk_starting_beside_a_page_in_a_step(
    alone: Alone,
    mode: SsrMode,
    registrar: Registrar,
) -> Rendered {
    let (created, mut creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let (mut inside, inside_pass) = gate();
    let inside_pass: HeldPass = Arc::new(Mutex::new(Some(inside_pass)));
    let (held_up, mut holds) = alone.walk_waits();
    let (ready, registered) = oneshot::channel::<()>();
    let (go, requested) = oneshot::channel::<()>();
    let (sent, done) = oneshot::channel::<String>();
    let worker = worker(move || async move {
        let app = stopping_page_app(
            mode,
            inside_pass,
            AfterItsStop::CreatesItsResource,
            held_up,
            loads,
        );
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(registrar.register(NtexApp::new(), routes, app)).await;
        let _ = ready.send(());
        let _ = requested.await;
        let response =
            test::call_service(&service, test::TestRequest::with_uri("/page").to_request()).await;
        let _ = sent.send(String::from_utf8(test::read_body(response).await.to_vec()).unwrap());
    });
    let page = Page {
        worker,
        done,
        polls,
    };
    let _ = within("the page is registered", registered).await;
    let _ = go.send(());
    inside.reached("the page stops in its step").await;

    let (gate, pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived,
    };
    let (returned, walk_return) = oneshot::channel::<()>();
    thread::spawn(move || {
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    let came = walk_came(
        "a walk waits for the page or the walk reaches its app",
        &mut holds,
        &mut arrivals,
    )
    .await;
    if came.is_err() {
        return page.rendered(false).await;
    }
    inside.open();
    within("the page creates its resource", creations.next()).await;
    gate.open();
    let _ = within("the walk ends", walk_return).await;
    page.rendered(true).await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside a page in a step", move |alone| run(move || a_walk_starting_beside_a_page_in_a_step(alone, mode, registrar)))) as a_page_inside_a_step_as_a_route_walk_starts {
        let mode = SsrMode::Async;
        let registrar = Registrar::TheApp;

        to loads_its_resource_once {
            equal(shown(LOADED_ONCE))
        }
        when the_routes_are_registered_on_a_service_config {
            let registrar = Registrar::AServiceConfig;
            to loads_its_resource_once {
                equal(shown(LOADED_ONCE))
            }
        }
        when the_page_renders_in_order {
            let mode = SsrMode::InOrder;
            to loads_its_resource_once {
                equal(shown(LOADED_ONCE))
            }
        }
        when the_page_streams_out_of_order {
            let mode = SsrMode::OutOfOrder;
            to loads_its_resource_once {
                equal(shown(LOADED_ONCE))
            }
        }
        when the_page_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to loads_its_resource_once {
                equal(shown(LOADED_ONCE))
            }
        }
    }
}

/// What [`a_walk_starting_beside_a_page_that_walks`] observed.
#[derive(Debug, PartialEq, Eq)]
struct BesideAPageThatWalks {
    /// What came first once the walk started, as [`walk_came`] reads;
    /// `None` when neither came.
    came: Option<WalkCame>,
    page: Rendered,
}

/// The page at `/page`, rendered as `Async` on a runtime thread of its own
/// and registered through `registrar`, which is inside its first step as a
/// walk starts on another thread and walks the routes of [`inner_app`] once
/// it passes its stop: what came first once the walk started, as
/// [`walk_came`] reads, and what happened to the page. Once that came, the
/// page is let on; when a walk waited for the page, whether the walk then
/// reaches its app is observed for the step deadline; then the walk is let
/// through, and the page walks and creates its resource.
///
/// It runs on a System without a request scope, for the reason that
/// [`beside_a_walk`] gives.
async fn a_walk_starting_beside_a_page_that_walks(
    alone: Alone,
    registrar: Registrar,
) -> BesideAPageThatWalks {
    let (created, _creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let (mut inside, inside_pass) = gate();
    let inside_pass: HeldPass = Arc::new(Mutex::new(Some(inside_pass)));
    let (held_up, mut holds) = alone.walk_waits();
    let (ready, registered) = oneshot::channel::<()>();
    let (go, requested) = oneshot::channel::<()>();
    let (sent, done) = oneshot::channel::<String>();
    let worker = worker(move || async move {
        let app = stopping_page_app(
            SsrMode::Async,
            inside_pass,
            AfterItsStop::WalksRoutesFirst,
            held_up,
            loads,
        );
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(registrar.register(NtexApp::new(), routes, app)).await;
        let _ = ready.send(());
        let _ = requested.await;
        let response =
            test::call_service(&service, test::TestRequest::with_uri("/page").to_request()).await;
        let _ = sent.send(String::from_utf8(test::read_body(response).await.to_vec()).unwrap());
    });
    let page = Page {
        worker,
        done,
        polls,
    };
    let _ = within("the page is registered", registered).await;
    let _ = go.send(());
    inside.reached("the page stops in its step").await;

    let (gate, pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived,
    };
    let (returned, walk_return) = oneshot::channel::<()>();
    thread::spawn(move || {
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    let came = walk_came(
        "a walk waits for the page or the walk reaches its app",
        &mut holds,
        &mut arrivals,
    )
    .await;
    let walked = match came {
        Ok(WalkCame::WaitedForTheCode) => {
            inside.open();
            by_the_deadline(arrivals.next()).await.is_some()
        }
        Ok(WalkCame::ReachedItsApp) => {
            inside.open();
            true
        }
        Err(_) => false,
    };
    if walked {
        gate.open();
        let _ = within("the walk ends", walk_return).await;
    }
    BesideAPageThatWalks {
        came: came.ok(),
        page: page.rendered(walked).await,
    }
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside a page that walks", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_starting_beside_a_page_that_walks(alone, registrar)))) as a_page_that_walks_routes_after_a_step_as_a_route_walk_starts {
        let registrar = Registrar::TheApp;

        to loads_its_resource_once {
            equal(shown(BesideAPageThatWalks { came: Some(WalkCame::WaitedForTheCode), page: LOADED_ONCE }))
        }
        when the_routes_are_registered_on_a_service_config {
            let registrar = Registrar::AServiceConfig;
            to loads_its_resource_once {
                equal(shown(BesideAPageThatWalks { came: Some(WalkCame::WaitedForTheCode), page: LOADED_ONCE }))
            }
        }
    }
}

/// What the `on_cleanup` hook of the page of [`cleaning_app`] does the next
/// time it runs.
enum HookRun {
    /// Nothing.
    Idle,
    /// It hands the channel to [`report_a_walk_held_up_here`], stops at the
    /// pass, then creates its resource.
    StopsAt(Pass, WalkWaits),
    /// It creates its resource.
    GoesOn,
}

/// What the `on_cleanup` hook of the page of [`cleaning_app`] does the next
/// time it runs, after which it does nothing, and what counts the loads of
/// the resource that it creates.
#[derive(Clone)]
struct Hook {
    run: Arc<Mutex<HookRun>>,
    loads: Loads,
}

/// An application whose page at `/page`, rendered in `mode`, registers on
/// its root Owner an `on_cleanup` hook that does what the [`HookRun`] of
/// `hook` says when the hook runs; the resource that it creates counts its
/// loads in the loads of `hook`.
fn cleaning_app(mode: SsrMode, hook: Hook) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        let hook = hook.clone();
        on_cleanup(move || {
            let run = std::mem::replace(&mut *hook.run.lock().unwrap(), HookRun::Idle);
            match run {
                HookRun::Idle => return,
                HookRun::StopsAt(pass, held_up) => {
                    report_a_walk_held_up_here(held_up);
                    pass.through_blocking();
                }
                HookRun::GoesOn => {}
            }
            let _ = counted_resource(hook.loads.polls.clone());
            let _ = hook.loads.created.unbounded_send(());
        });
        let mode = mode.clone();
        view! {
            <!DOCTYPE html>
            <html lang="en">
                <head>
                    <meta charset="utf-8"/>
                </head>
                <body>
                    <Router>
                        <Routes fallback=|| view! { <p>"Not Found"</p> }>
                            <Route path=path!("/page") ssr=mode view=|| view! { <p>"page"</p> }/>
                        </Routes>
                    </Router>
                </body>
            </html>
        }
        .into_any()
    }
}

/// Which of the `on_cleanup` hook of a page and a walk on another thread
/// starts first.
#[derive(Clone, Copy, Debug)]
enum HookFirst {
    /// The body of the page is read to its end, where the hook starts and
    /// stops; then the walk starts.
    TheHook,
    /// The page renders and the first chunk of its body is read, before the
    /// hook starts, and the body kept; the walk starts and stops in its app;
    /// then the body is dropped.
    TheWalk,
}

/// What came first once the second of the `on_cleanup` hook of a page and a
/// walk on another thread started.
#[derive(Debug, PartialEq)]
enum Met {
    /// A walk waited for the mark of the gate of the thread of the page to
    /// clear.
    AWalkWaitedForTheHook,
    /// The walk reached its app.
    TheWalkReachedItsApp,
    /// The thread of the page waited at the gate.
    ThePageWaitedAtTheGate,
    /// The hook created its resource.
    TheHookCreatedItsResource,
}

/// What [`a_walk_starting_beside_a_hook`] observed.
#[derive(Debug, PartialEq)]
struct BesideAHook {
    /// What came first once the second of the hook and the walk started.
    met: Met,
    /// The polls of the loader of the resource that the hook creates.
    polls: usize,
}

/// The `on_cleanup` hook of the page at `/page`, rendered in `mode` on a
/// runtime thread of its own and registered through `registrar`, beside a
/// walk on another thread, `first` saying which of them starts first: what
/// came first once the second started, and the polls of the loader of the
/// resource that the hook creates.
///
/// When the hook starts first, it stops at the end of the body and the walk
/// starts; what comes first is a wait of a walk for the mark of the gate
/// of the thread of the page or the arrival of the walk in its app, as
/// [`walk_came`] reads. The hook
/// then goes on, and the walk goes on once the hook created its resource.
/// When the walk starts first, it starts once the page read the first chunk
/// of its body, and stops in its app; the page then drops its body, and what
/// comes first is a wait of the thread of the page at the gate or the
/// creation of the resource by the hook. The walk then goes on.
async fn a_walk_starting_beside_a_hook(
    alone: Alone,
    first: HookFirst,
    mode: SsrMode,
    registrar: Registrar,
) -> BesideAHook {
    let (beyond, met) = mpsc::unbounded::<Met>();
    let (created, mut creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let run = Arc::new(Mutex::new(HookRun::Idle));
    let hook = Hook {
        run: run.clone(),
        loads,
    };
    let (ready, registered) = oneshot::channel::<ThreadId>();
    let (go, requested) = oneshot::channel::<()>();
    let (read, body_read) = oneshot::channel::<()>();
    let (release, released) = oneshot::channel::<()>();
    let page = worker(move || async move {
        use ntex::http::body::MessageBody;
        let app = cleaning_app(mode, hook);
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(registrar.register(NtexApp::new(), routes, app)).await;
        let _ = ready.send(thread::current().id());
        let _ = requested.await;
        let mut response =
            test::call_service(&service, test::TestRequest::with_uri("/page").to_request()).await;
        let mut body = response.take_body();
        match first {
            HookFirst::TheHook => {
                while futures::future::poll_fn(|cx| body.poll_next_chunk(cx))
                    .await
                    .is_some()
                {}
            }
            HookFirst::TheWalk => {
                let _ = futures::future::poll_fn(|cx| body.poll_next_chunk(cx)).await;
            }
        }
        let _ = read.send(());
        let _ = released.await;
        drop(body);
        drop(response);
    });
    let page_thread = within("the page is registered", registered)
        .await
        .expect("the page announces its thread");
    let (walk, walk_pass) = gate();
    let (returned, walk_return) = oneshot::channel::<()>();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(walk_pass))),
        arrived,
    };
    let walking = move || {
        thread::spawn(move || {
            let _ = crate::generate_route_list(stopping_app(stop));
            let _ = returned.send(());
        });
    };
    let came = match first {
        HookFirst::TheHook => {
            let (mut inside, inside_pass) = gate();
            let (held_up, mut holds) = alone.walk_waits();
            *run.lock().unwrap() = HookRun::StopsAt(inside_pass, held_up);
            let _ = go.send(());
            let _ = release.send(());
            inside.reached("the hook of the page stops").await;
            walking();
            let came = walk_came(
                "a walk waits for the hook or the walk reaches its app",
                &mut holds,
                &mut arrivals,
            )
            .await
            .unwrap_or_else(|why| panic!("{why}"));
            inside.open();
            within("the hook creates its resource", creations.next()).await;
            Some(match came {
                WalkCame::WaitedForTheCode => Met::AWalkWaitedForTheHook,
                WalkCame::ReachedItsApp => Met::TheWalkReachedItsApp,
            })
        }
        HookFirst::TheWalk => {
            *run.lock().unwrap() = HookRun::GoesOn;
            let _ = go.send(());
            let _ = within("the page reads the first chunk of its body", body_read).await;
            walking();
            within("the walk reaches its app", arrivals.next()).await;
            crate::routes::walk_gate::waits::on_wait(page_thread, move || {
                let _ = beyond.unbounded_send(Met::ThePageWaitedAtTheGate);
            });
            let _ = release.send(());
            let created = creations.map(|()| Met::TheHookCreatedItsResource);
            within(
                "the page waits at the gate or the hook creates its resource",
                futures::stream::select(met, created).next(),
            )
            .await
        }
    };
    walk.open();
    let _ = within("the walk ends", walk_return).await;
    page.finished("the page ends").await;
    BesideAHook {
        met: came.expect("the hook and the walk hold their senders"),
        polls: polls.load(Ordering::SeqCst),
    }
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside an on_cleanup hook", move |alone| run(move || a_walk_starting_beside_a_hook(alone, first, mode, registrar)))) as an_on_cleanup_hook_of_a_page_as_a_route_walk_starts {
        let first = HookFirst::TheHook;
        let mode = SsrMode::Async;
        let registrar = Registrar::TheApp;

        to loads_the_resource_that_it_creates_once {
            equal(shown(BesideAHook { met: Met::AWalkWaitedForTheHook, polls: 1 }))
        }
        when the_walk_starts_first {
            let first = HookFirst::TheWalk;
            to loads_the_resource_that_it_creates_once {
                equal(shown(BesideAHook { met: Met::ThePageWaitedAtTheGate, polls: 1 }))
            }
        }
        when the_routes_are_registered_on_a_service_config {
            let registrar = Registrar::AServiceConfig;
            to loads_the_resource_that_it_creates_once {
                equal(shown(BesideAHook { met: Met::AWalkWaitedForTheHook, polls: 1 }))
            }
        }
        when the_page_renders_in_order {
            let mode = SsrMode::InOrder;
            to loads_the_resource_that_it_creates_once {
                equal(shown(BesideAHook { met: Met::AWalkWaitedForTheHook, polls: 1 }))
            }
        }
        when the_page_streams_out_of_order {
            let mode = SsrMode::OutOfOrder;
            to loads_the_resource_that_it_creates_once {
                equal(shown(BesideAHook { met: Met::AWalkWaitedForTheHook, polls: 1 }))
            }
        }
        when the_page_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to loads_the_resource_that_it_creates_once {
                equal(shown(BesideAHook { met: Met::AWalkWaitedForTheHook, polls: 1 }))
            }
        }
    }
}

/// A value whose destructor, when `pass` holds a pass and a channel, hands
/// the channel to [`report_a_walk_held_up_here`] and stops at the pass, then
/// creates a resource whose loader sends on `loaded`, then announces on
/// `created` that it created the resource.
struct Creating {
    pass: Option<(Pass, WalkWaits)>,
    loaded: Option<oneshot::Sender<()>>,
    created: mpsc::UnboundedSender<()>,
}

impl Drop for Creating {
    fn drop(&mut self) {
        if let Some((pass, held_up)) = self.pass.take() {
            report_a_walk_held_up_here(held_up);
            pass.through_blocking();
        }
        let loaded = self.loaded.take();
        let _resource = ArcOnceResource::new(async move {
            if let Some(loaded) = loaded {
                let _ = loaded.send(());
            }
            String::from(LOADED)
        });
        let _ = self.created.unbounded_send(());
    }
}

/// Which of the destruction of a [`Creating`] and a walk on another thread
/// starts first, and, when the walk does, what the thread that destroys the
/// value ran before the walk started.
#[derive(Clone, Copy, Debug)]
enum First {
    /// The destructor starts and stops; then the walk starts.
    TheDestruction,
    /// As [`First::TheDestruction`], for a destructor inside a walk on its
    /// thread, which holds the registry of gates rather than a mark: a wait
    /// of the walk for that registry counts, as
    /// [`report_a_wait_of_this_thread`] says.
    TheDestructionInsideAWalk,
    /// The walk starts and stops in its app; then the thread that destroys
    /// the value goes on to the point at which it destroys it. Before the
    /// walk starts, the thread runs only what its scenario runs before that
    /// point.
    TheWalk,
    /// As [`First::TheWalk`], on a thread that also ran an empty piece of
    /// application code through the adapter before the walk started.
    ApplicationCodeThenTheWalk,
}

/// What the thread that destroys the value of [`a_walk_beside_a_destructor`]
/// awaits: [`Cue::destroy`] right before the point at which it destroys the
/// value, and [`Cue::ended`] before it ends.
struct Cue {
    ending: oneshot::Receiver<()>,
    /// What the thread does at [`Cue::destroy`] when the walk starts first.
    walk_first: Option<WalkFirst>,
}

/// What the thread that destroys the value does before that point when the
/// walk starts first.
struct WalkFirst {
    /// It runs an empty piece of application code through the adapter
    /// first.
    runs_application_code: bool,
    /// The channel on which it hands its id.
    ready: oneshot::Sender<ThreadId>,
    /// The channel on which it learns that the walk stops in its app.
    go: oneshot::Receiver<()>,
}

impl Cue {
    /// When the walk starts first: runs an empty piece of application code
    /// on this thread through the adapter when the [`First`] of the scenario
    /// says so, then hands the id of this thread to the specification and
    /// waits until the walk stops in its app.
    async fn destroy(&mut self) {
        if let Some(walk_first) = self.walk_first.take() {
            if walk_first.runs_application_code {
                drop(crate::routes::walk_gate::app_run());
            }
            let _ = walk_first.ready.send(thread::current().id());
            let _ = walk_first.go.await;
        }
    }

    /// Waits until the specification lets the thread end.
    async fn ended(self) {
        let _ = self.ending.await;
    }
}

/// Whether the resource that the destructor of a [`Creating`] creates loads,
/// when `destroying` starts a runtime thread of its own that destroys that
/// value, and a walk runs on another thread, `first` saying which of them
/// starts first.
///
/// When the destruction starts first, the walk starts while the destructor
/// stops; the destructor goes on once the walk reached its app or a walk
/// waits for it, as [`walk_came`] reads, and the walk goes on once the
/// destructor created its resource.
/// When the walk starts first, the thread of `destroying` goes on to the
/// point at which it destroys the value once the walk stops in its app; the
/// walk goes on once that thread waits at the gate or the destructor created
/// its resource. Whether that thread ran application code through the
/// adapter before the walk started, other than what its scenario runs
/// before that point, `first` says.
async fn a_walk_beside_a_destructor(
    alone: Alone,
    first: First,
    destroying: impl FnOnce(Creating, Cue) -> Worker<()>,
) -> bool {
    let (loaded, load) = oneshot::channel::<()>();
    let (end, ending) = oneshot::channel::<()>();
    let (beyond, mut met) = mpsc::unbounded::<()>();
    let (walk_gate, walk_pass) = gate();
    let (returned, walk_return) = oneshot::channel::<()>();
    let destroyer = match first {
        First::TheDestruction | First::TheDestructionInsideAWalk => {
            let (created, mut creations) = mpsc::unbounded::<()>();
            let (mut inside, inside_pass) = gate();
            let (held_up, mut holds) = alone.walk_waits();
            let value = Creating {
                pass: Some((inside_pass, held_up.clone())),
                loaded: Some(loaded),
                created,
            };
            let cue = Cue {
                ending,
                walk_first: None,
            };
            let destroyer = destroying(value, cue);
            inside.reached("the destructor of the value stops").await;

            let (arrived, mut arrivals) = mpsc::unbounded::<()>();
            let stop = Stop {
                pass: Arc::new(Mutex::new(Some(walk_pass))),
                arrived,
            };
            let inside_a_walk = matches!(first, First::TheDestructionInsideAWalk);
            thread::spawn(move || {
                if inside_a_walk {
                    report_a_wait_of_this_thread(held_up);
                }
                let _ = crate::generate_route_list(stopping_app(stop));
                let _ = returned.send(());
            });
            walk_came(
                "a walk waits for the destructor or the walk reaches its app",
                &mut holds,
                &mut arrivals,
            )
            .await
            .unwrap_or_else(|why| panic!("{why}"));
            inside.open();
            within("the destructor creates its resource", creations.next()).await;
            destroyer
        }
        First::TheWalk | First::ApplicationCodeThenTheWalk => {
            let value = Creating {
                pass: None,
                loaded: Some(loaded),
                created: beyond.clone(),
            };
            let (ready, readiness) = oneshot::channel::<ThreadId>();
            let (go, going) = oneshot::channel::<()>();
            let cue = Cue {
                ending,
                walk_first: Some(WalkFirst {
                    runs_application_code: matches!(first, First::ApplicationCodeThenTheWalk),
                    ready,
                    go: going,
                }),
            };
            let destroyer = destroying(value, cue);
            let destroying_thread = within(
                "the thread that destroys the value is ready to destroy it",
                readiness,
            )
            .await
            .expect("the thread hands its id");

            let (arrived, mut arrivals) = mpsc::unbounded::<()>();
            let stop = Stop {
                pass: Arc::new(Mutex::new(Some(walk_pass))),
                arrived,
            };
            thread::spawn(move || {
                let _ = crate::generate_route_list(stopping_app(stop));
                let _ = returned.send(());
            });
            within("the walk reaches its app", arrivals.next()).await;
            crate::routes::walk_gate::waits::on_wait(destroying_thread, move || {
                let _ = beyond.unbounded_send(());
            });
            let _ = go.send(());
            within(
                "the destruction waits at the gate or creates its resource",
                met.next(),
            )
            .await;
            destroyer
        }
    };
    walk_gate.open();
    let _ = within("the walk ends", walk_return).await;
    let loaded = by_the_deadline(load).await.is_some_and(|sent| sent.is_ok());
    let _ = end.send(());
    destroyer
        .finished("the thread that destroys the value ends")
        .await;
    loaded
}

/// Where the task of [`a_walk_beside_a_payload`] is spawned through
/// `leptos::task::spawn_local`, which `NtexExecutor` runs.
#[derive(Clone, Copy, Debug)]
enum Spawned {
    /// Outside every reactive scope of the adapter.
    InNoScope,
    /// In a life of the adapter that is alive when the task panics.
    InALife,
}

impl Spawned {
    /// Spawns `task` here and returns the life that it was spawned in.
    fn spawn(self, task: impl Future<Output = ()> + 'static) -> Option<crate::owner::Life> {
        match self {
            Self::InNoScope => {
                leptos::task::spawn_local(task);
                None
            }
            Self::InALife => {
                let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, None);
                let _ = life.enter(|| leptos::task::spawn_local(task));
                Some(life)
            }
        }
    }
}

/// [`a_walk_beside_a_destructor`], `first` starting first, of a task
/// spawned as `spawned` that panics with the value as its payload; the
/// point at which the value is destroyed is the spawn of the task.
async fn a_walk_beside_a_payload(alone: Alone, first: First, spawned: Spawned) -> bool {
    a_walk_beside_a_destructor(alone, first, move |payload, mut cue| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            cue.destroy().await;
            let life = spawned.spawn(async move {
                std::panic::resume_unwind(Box::new(payload));
            });
            cue.ended().await;
            drop(life);
        })
    })
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the payload of a panic", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_a_payload(alone, first, spawned)))) as the_payload_of_a_panic_of_a_task_as_a_route_walk_starts {
        let first = First::TheDestruction;
        let spawned = Spawned::InNoScope;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_walk_starts_first {
            let first = First::TheWalk;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_thread_ran_application_code_before_the_walk_started {
                let first = First::ApplicationCodeThenTheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
        when the_task_runs_in_a_life_of_the_adapter {
            let spawned = Spawned::InALife;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
    }
}

/// What a batch of destructor steps does with the panics of its steps.
#[derive(Clone, Copy, Debug)]
enum BatchPanics {
    /// It resumes the first: `crate::owner::finish_all`.
    Resumed,
    /// It reports each: `crate::owner::contained`.
    Reported,
}

/// The steps of a batch of destructor steps.
#[derive(Clone, Copy, Debug)]
enum BatchSteps {
    NoStep,
    OneStep,
    SeveralSteps,
}

/// What a request scope holds when it is collected.
#[derive(Clone, Copy, Debug)]
enum ScopeHolds {
    NoEntry,
    /// A value whose handle lives on the thread of the scope.
    ALiveValue,
    /// Two values whose handles were dropped on another thread.
    TwoValuesDroppedElsewhere,
}

/// A call of the adapter that [`a_call_beside_a_walk`] makes.
#[derive(Clone, Copy, Debug)]
enum Call {
    /// `RequestScope::collect` of a scope that holds this, each value of
    /// which is a [`Reports`].
    Collection(ScopeHolds),
    /// A batch of destructor steps, each of which drops a [`Reports`].
    Batch(BatchPanics, BatchSteps),
}

/// A value of [`a_call_beside_a_walk`] whose destructor sends
/// [`Beside::RanAStep`].
struct Reports(mpsc::UnboundedSender<Beside>);

impl Drop for Reports {
    fn drop(&mut self) {
        let _ = self.0.unbounded_send(Beside::RanAStep);
    }
}

/// Handles of the values that a scope of [`a_call_beside_a_walk`] holds.
#[derive(Default)]
struct Held {
    /// Handles kept alive on the thread of the scope until the walk ends.
    live: Vec<crate::request::Affine<Reports>>,
    /// Handles dropped on another thread before the walk starts.
    dropped_elsewhere: Vec<crate::request::Affine<Reports>>,
}

impl Call {
    /// Registers in the request scope of this thread the values that this
    /// call finds there.
    fn register(self, events: &mpsc::UnboundedSender<Beside>) -> Held {
        let value = || {
            crate::request::Affine::try_new(Reports(events.clone()))
                .expect("a request scope is open on this thread")
        };
        match self {
            Self::Collection(ScopeHolds::NoEntry) | Self::Batch(..) => Held::default(),
            Self::Collection(ScopeHolds::ALiveValue) => Held {
                live: vec![value()],
                dropped_elsewhere: Vec::new(),
            },
            Self::Collection(ScopeHolds::TwoValuesDroppedElsewhere) => Held {
                live: Vec::new(),
                dropped_elsewhere: vec![value(), value()],
            },
        }
    }

    /// Makes this call on the calling thread, which opened `scope`.
    fn make(self, scope: &crate::RequestScope, events: &mpsc::UnboundedSender<Beside>) {
        match self {
            Self::Collection(_) => {
                let _ = scope.collect();
            }
            Self::Batch(panics, steps) => {
                let count = match steps {
                    BatchSteps::NoStep => 0,
                    BatchSteps::OneStep => 1,
                    BatchSteps::SeveralSteps => 2,
                };
                let steps = (0..count).map(|_| {
                    let value = Reports(events.clone());
                    move || drop(value)
                });
                match panics {
                    BatchPanics::Resumed => crate::owner::finish_all(steps),
                    BatchPanics::Reported => crate::owner::contained(steps),
                }
            }
        }
    }
}

/// What came first of a call of [`a_call_beside_a_walk`].
#[derive(Debug, PartialEq)]
enum Beside {
    /// The call returned.
    WentOn,
    /// A step of it ran: a step of its batch or the destructor of a value
    /// of its scope; in [`a_walk_inside_a_batch_of_this_process`], a step
    /// that a walk waited for.
    RanAStep,
    /// A step of its batch ran while no walk waited for the batch.
    RanAStepThatNoWalkWaitedFor,
    /// Its thread waited at the gate of the walk.
    WaitedAtTheGate,
    /// The walk reached its app while the first step of its batch was
    /// stopped.
    TheWalkReachedItsApp,
}

/// Makes `call` on a runtime thread of its own, which opened a request
/// scope and registered in it what `call` finds there before the walk,
/// while a walk on another thread stops in its app, and returns what came
/// first: the return of the call, a step of it or a wait of its thread at
/// the gate. The walk then goes on.
async fn a_call_beside_a_walk(call: Call) -> Beside {
    let _alone = ONE_AT_A_TIME.lock().await;
    let (ready, readiness) = oneshot::channel::<(ThreadId, Vec<crate::request::Affine<Reports>>)>();
    let (go, going) = oneshot::channel::<()>();
    let (end, ending) = oneshot::channel::<()>();
    let (beside, mut events) = mpsc::unbounded::<Beside>();
    let went_on = beside.clone();
    let caller = worker(move || async move {
        let scope = crate::RequestScope::new();
        let held = call.register(&went_on);
        let _ = ready.send((thread::current().id(), held.dropped_elsewhere));
        let _ = going.await;
        call.make(&scope, &went_on);
        let _ = went_on.unbounded_send(Beside::WentOn);
        let _ = ending.await;
        drop(held.live);
        drop(scope);
    });
    let (calling, dropped_here) = within("the thread of the call is ready", readiness)
        .await
        .expect("the thread hands its id and the handles to drop");
    drop(dropped_here);

    let (walk_gate, walk_pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(walk_pass))),
        arrived,
    };
    let (returned, walk_return) = oneshot::channel::<()>();
    thread::spawn(move || {
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    within("the walk reaches its app", arrivals.next()).await;
    crate::routes::walk_gate::waits::on_wait(calling, move || {
        let _ = beside.unbounded_send(Beside::WaitedAtTheGate);
    });
    let _ = go.send(());
    let first = within(
        "the call returns, runs a step or its thread waits at the gate",
        events.next(),
    )
    .await
    .expect("the thread of the call holds a sender");
    walk_gate.open();
    let _ = within("the walk ends", walk_return).await;
    let _ = end.send(());
    caller.finished("the thread of the call ends").await;
    first
}

lets_expect! {
    expect(run(move || a_call_beside_a_walk(call))) as a_call_of_the_adapter_on_another_thread_while_a_route_walk_runs {
        let call = Call::Batch(BatchPanics::Resumed, BatchSteps::NoStep);

        to goes_on_before_the_walk_ends {
            equal(Beside::WentOn)
        }
        when the_batch_reports_its_panics {
            let call = Call::Batch(BatchPanics::Reported, BatchSteps::NoStep);
            to goes_on_before_the_walk_ends {
                equal(Beside::WentOn)
            }
        }
        when the_batch_has_a_step {
            let call = Call::Batch(BatchPanics::Resumed, BatchSteps::OneStep);
            to waits_until_the_walk_ends {
                equal(Beside::WaitedAtTheGate)
            }
            when the_batch_reports_its_panics {
                let call = Call::Batch(BatchPanics::Reported, BatchSteps::OneStep);
                to waits_until_the_walk_ends {
                    equal(Beside::WaitedAtTheGate)
                }
            }
        }
        when the_batch_has_several_steps {
            let call = Call::Batch(BatchPanics::Resumed, BatchSteps::SeveralSteps);
            to waits_until_the_walk_ends {
                equal(Beside::WaitedAtTheGate)
            }
            when the_batch_reports_its_panics {
                let call = Call::Batch(BatchPanics::Reported, BatchSteps::SeveralSteps);
                to waits_until_the_walk_ends {
                    equal(Beside::WaitedAtTheGate)
                }
            }
        }
        when it_collects_a_request_scope {
            when without_entries {
                let call = Call::Collection(ScopeHolds::NoEntry);
                to goes_on_before_the_walk_ends {
                    equal(Beside::WentOn)
                }
            }
            when that_holds_a_live_value {
                let call = Call::Collection(ScopeHolds::ALiveValue);
                to goes_on_before_the_walk_ends {
                    equal(Beside::WentOn)
                }
            }
            when that_holds_two_values_dropped_on_another_thread {
                let call = Call::Collection(ScopeHolds::TwoValuesDroppedElsewhere);
                to waits_until_the_walk_ends {
                    equal(Beside::WaitedAtTheGate)
                }
            }
        }
    }
}

/// A batch of two destructor steps, run as `panics` says on a runtime
/// thread of its own, whose first step stops; a walk on another thread
/// starts, and once it reached its app or a walk waits for the batch, as
/// [`walk_came`] reads, the first step goes on. When the walk reached its
/// app, returns [`Beside::TheWalkReachedItsApp`]; otherwise what came first
/// after that: the second step, as [`Beside::RanAStep`] when a walk waits
/// for the batch as it runs, or a wait of the thread of the batch at the
/// gate. The walk then goes on.
async fn a_walk_inside_a_batch_of_this_process(alone: Alone, panics: BatchPanics) -> Beside {
    let (ready, readiness) = oneshot::channel::<ThreadId>();
    let (go, going) = oneshot::channel::<()>();
    let (held_up, mut holds) = alone.walk_waits();
    let (beside, mut events) = mpsc::unbounded::<Beside>();
    let ran = beside.clone();
    let (mut inside, inside_pass) = gate();
    let batch = worker(move || async move {
        let _ = ready.send(thread::current().id());
        let _ = going.await;
        let stops = move || {
            report_a_walk_held_up_here(held_up);
            inside_pass.through_blocking();
        };
        let second = move || {
            let _ = ran.unbounded_send(
                if crate::routes::walk_gate::waits::a_walk_waits_for_this_thread() {
                    Beside::RanAStep
                } else {
                    Beside::RanAStepThatNoWalkWaitedFor
                },
            );
        };
        let steps: [Box<dyn FnOnce()>; 2] = [Box::new(stops), Box::new(second)];
        match panics {
            BatchPanics::Resumed => crate::owner::finish_all(steps),
            BatchPanics::Reported => crate::owner::contained(steps),
        }
    });
    let batching = within("the thread of the batch is ready", readiness)
        .await
        .expect("the thread of the batch announces itself");
    let _ = go.send(());
    inside.reached("the first step of the batch stops").await;
    crate::routes::walk_gate::waits::on_wait(batching, move || {
        let _ = beside.unbounded_send(Beside::WaitedAtTheGate);
    });
    let (walk_gate, walk_pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(walk_pass))),
        arrived,
    };
    let (returned, walk_return) = oneshot::channel::<()>();
    thread::spawn(move || {
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    let came = walk_came(
        "a walk waits for the batch or the walk reaches its app",
        &mut holds,
        &mut arrivals,
    )
    .await
    .unwrap_or_else(|why| panic!("{why}"));
    inside.open();
    if came == WalkCame::ReachedItsApp {
        walk_gate.open();
        let _ = within("the walk ends", walk_return).await;
        batch.finished("the thread of the batch ends").await;
        return Beside::TheWalkReachedItsApp;
    }
    let first = within(
        "the batch runs its second step or its thread waits at the gate",
        events.next(),
    )
    .await
    .expect("the thread of the batch holds a sender");
    walk_gate.open();
    let _ = within("the walk ends", walk_return).await;
    batch.finished("the thread of the batch ends").await;
    first
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts inside the first step of a batch", move |alone| run(move || a_walk_inside_a_batch_of_this_process(alone, panics)))) as a_batch_of_destructor_steps_as_a_route_walk_starts_inside_its_first_step {
        let panics = BatchPanics::Resumed;

        to runs_its_second_step_before_the_walk {
            equal(shown(Beside::RanAStep))
        }
        when the_batch_reports_its_panics {
            let panics = BatchPanics::Reported;
            to runs_its_second_step_before_the_walk {
                equal(shown(Beside::RanAStep))
            }
        }
    }
}

/// The function of [`a_walk_beside_the_end_of_a_walk_of_this_process`]
/// that walks the routes of the app that holds the value.
#[derive(Clone, Copy, Debug)]
enum Called {
    /// `generate_route_list`.
    GenerateRouteList,
    /// `generate_route_list_with_exclusions`, which excludes `/static`.
    ExcludingTheStaticRoute,
}

/// What holds the value of the app of [`holding_app`].
#[derive(Clone, Copy, Debug)]
enum HeldBy {
    /// The app holds it and renders its routes.
    TheApp,
    /// The app holds it and panics, through `resume_unwind`, when it is
    /// called.
    AnAppThatPanics,
    /// The first call of the app moves it into the regeneration of the
    /// static route `/static`.
    TheRegenerationOfTheStaticRoute,
}

/// An application with the static route `/static` that holds `value` as
/// `held` says.
fn holding_app(held: HeldBy, value: Creating) -> impl Fn() -> AnyView + Clone + Send + 'static {
    let slot = Arc::new(Mutex::new(Some(value)));
    move || {
        let mut route = StaticRoute::new();
        match held {
            HeldBy::TheApp => {}
            HeldBy::AnAppThatPanics => {
                std::panic::resume_unwind(Box::new("the app panics as it is called"))
            }
            HeldBy::TheRegenerationOfTheStaticRoute => {
                if let Some(value) = slot.lock().unwrap().take() {
                    let value = Mutex::new(value);
                    route = route.regenerate(move |_| {
                        let _held = &value;
                        futures::stream::pending::<()>()
                    });
                }
            }
        }
        view! {
            <Router>
                <Routes fallback=|| ()>
                    <Route path=path!("/static") ssr=SsrMode::Static(route) view=|| "static page"/>
                </Routes>
            </Router>
        }
        .into_any()
    }
}

/// [`a_walk_beside_a_destructor`], the destruction inside a walk starting
/// first, of a walk of `called`, of an app that holds the value as `held`
/// says, on a thread that runs no application code through the adapter
/// outside that walk.
async fn a_walk_beside_the_end_of_a_walk_of_this_process(
    alone: Alone,
    called: Called,
    held: HeldBy,
) -> bool {
    a_walk_beside_a_destructor(
        alone,
        First::TheDestructionInsideAWalk,
        move |value, cue| {
            worker(move || async move {
                let _ = crate::try_init_executor();
                let app = holding_app(held, value);
                let _ =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match called {
                        Called::GenerateRouteList => drop(crate::generate_route_list(app)),
                        Called::ExcludingTheStaticRoute => {
                            drop(crate::generate_route_list_with_exclusions(
                                app,
                                Some(vec![String::from("/static")]),
                            ))
                        }
                    }));
                cue.ended().await;
            })
        },
    )
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the end of a walk", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_the_end_of_a_walk_of_this_process(alone, called, held)))) as a_value_of_the_app_of_a_walk_as_another_route_walk_starts {
        let called = Called::GenerateRouteList;
        let held = HeldBy::TheApp;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_app_panics_during_the_walk {
            let held = HeldBy::AnAppThatPanics;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_walk_excludes_the_static_route {
            let called = Called::ExcludingTheStaticRoute;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_value_is_held_by_the_regeneration_of_that_route {
                let held = HeldBy::TheRegenerationOfTheStaticRoute;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
    }
}

/// The polls of the loaders of the resources that two walks on two threads
/// create in their apps: the first walk creates its resource and stops in
/// its app; the second creates its own once the first walk ended.
async fn two_walks() -> (usize, usize) {
    let first_polls = Arc::new(AtomicUsize::new(0));
    let second_polls = Arc::new(AtomicUsize::new(0));
    let (gate, pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived,
    };
    let (first_over, first_ended) = std::sync::mpsc::channel::<()>();
    let (first_returned, first_return) = oneshot::channel::<()>();
    let polls = first_polls.clone();
    thread::spawn(move || {
        let app = move || {
            let _ = counted_resource(polls.clone());
            stopping_app(stop.clone())()
        };
        let _ = crate::generate_route_list(app);
        let _ = first_over.send(());
        let _ = first_returned.send(());
    });
    within("the first walk reaches its app", arrivals.next()).await;

    let (beyond, mut met) = mpsc::unbounded::<()>();
    let (go, start) = std::sync::mpsc::channel::<()>();
    let (second_returned, second_return) = oneshot::channel::<()>();
    let entered = beyond.clone();
    let after_the_first = Arc::new(Mutex::new(Some(first_ended)));
    let polls = second_polls.clone();
    let second = thread::spawn(move || {
        let _ = start.recv();
        let app = move || {
            let _ = entered.unbounded_send(());
            if let Some(first_ended) = after_the_first.lock().unwrap().take() {
                let _ = first_ended.recv();
            }
            let _ = counted_resource(polls.clone());
            view! { <p>"second"</p> }
        };
        let _ = crate::generate_route_list(app);
        let _ = second_returned.send(());
    });
    crate::routes::walk_gate::waits::on_wait(second.thread().id(), move || {
        let _ = beyond.unbounded_send(());
    });
    let _ = go.send(());
    within(
        "the second walk reaches its app or waits for the first",
        met.next(),
    )
    .await;
    gate.open();
    let _ = within("the first walk ends", first_return).await;
    let _ = within("the second walk ends", second_return).await;
    (
        first_polls.load(Ordering::SeqCst),
        second_polls.load(Ordering::SeqCst),
    )
}

lets_expect! {
    expect(run(two_walks)) as two_route_walks_on_two_threads {
        to leave_the_resources_of_both_apps_unloaded {
            equal((0, 0))
        }
    }
}

/// What a walk inside the app of a walk left.
#[derive(Debug, PartialEq, Eq)]
struct Nested {
    /// The paths of the routes of the inner app, when the inner walk
    /// returns within the step deadline.
    inner: Option<Vec<String>>,
    /// The paths of the routes that the outer walk returns, when it
    /// returns within the step deadline after the inner walk.
    outer: Option<Vec<String>>,
    /// The polls of the loader of a resource that the outer app creates
    /// before the inner walk.
    before: usize,
    /// The polls of the loader of a resource that the outer app creates
    /// after the inner walk returned.
    after: usize,
}

/// A walk of an app that creates a resource, walks an inner app, creates
/// another resource and then renders its own routes at `/outer`, on a
/// thread of its own; whether each walk returns is observed for the step
/// deadline and reported as a value. It runs on a System without a request
/// scope: part of the close of a request scope runs as application code on
/// the thread of the run, so it would wait for an inner walk that never
/// returns.
async fn walk_inside_a_walk() -> Nested {
    let before = Arc::new(AtomicUsize::new(0));
    let after = Arc::new(AtomicUsize::new(0));
    let (inner_returned, inner) = oneshot::channel::<Vec<String>>();
    let (outer_returned, outer) = oneshot::channel::<Vec<String>>();
    let (polls_before, polls_after) = (before.clone(), after.clone());
    thread::spawn(move || {
        let inner_returned = Arc::new(Mutex::new(Some(inner_returned)));
        let outer_app = move || {
            let _ = counted_resource(polls_before.clone());
            let paths = crate::generate_route_list(|| {
                view! {
                    <Router>
                        <Routes fallback=|| ()>
                            <Route path=path!("/inner") view=|| view! { <p>"inner"</p> }/>
                        </Routes>
                    </Router>
                }
            })
            .into_iter()
            .map(|route| route.path().to_owned())
            .collect();
            if let Some(returned) = inner_returned.lock().unwrap().take() {
                let _ = returned.send(paths);
            }
            let _ = counted_resource(polls_after.clone());
            view! {
                <Router>
                    <Routes fallback=|| ()>
                        <Route path=path!("/outer") view=|| view! { <p>"outer"</p> }/>
                    </Routes>
                </Router>
            }
        };
        let paths = crate::generate_route_list(outer_app)
            .into_iter()
            .map(|route| route.path().to_owned())
            .collect();
        let _ = outer_returned.send(paths);
    });
    let inner = by_the_deadline(inner).await.and_then(Result::ok);
    let outer = match inner {
        Some(_) => by_the_deadline(outer).await.and_then(Result::ok),
        None => None,
    };
    Nested {
        inner,
        outer,
        before: before.load(Ordering::SeqCst),
        after: after.load(Ordering::SeqCst),
    }
}

lets_expect! {
    expect(run_with(ntex::rt::DefaultRuntime, walk_inside_a_walk)) as a_route_walk_inside_the_app_of_a_walk {
        to returns_the_routes_of_the_inner_app {
            have(inner) equal(Some(vec![String::from("/inner")]))
        }
        to leaves_unloaded_a_resource_that_the_outer_app_creates_before_it {
            have(before) equal(0)
        }
        to ends_the_suppression_for_the_rest_of_the_outer_walk {
            have(after) equal(1)
        }
        to leaves_the_routes_that_the_outer_app_renders_after_it_out_of_the_outer_list {
            have(outer) equal(Some(vec![String::from("/")]))
        }
    }
}

/// A [`Creating`] that application closures, which are `Clone`, `Send` and
/// `Sync`, share: the value is destroyed with the last of their copies.
type Shared = Arc<Mutex<Creating>>;

/// The [`LeptosOptions`] of a run of `try_generate` whose site root is
/// `root`.
fn generation_options(root: &std::path::Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("route_walks")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build()
}

/// The payload of the panic of the application code of these scenarios.
const APP_PANIC: &str = "the app panics during the generation";

/// How the future of `StaticRouteGenerator::try_generate` of a generator
/// whose additional context holds the value ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Generation {
    /// The generator has no routes, and the future is polled until it
    /// completes.
    Completes,
    /// The generator has no routes; the additional context panics, through
    /// `resume_unwind`, when the generation calls it, and the future is
    /// polled until it completes.
    PanicsInItsApp,
    /// The generator has no routes, and the future is dropped before its
    /// first poll.
    IsDroppedBeforeItsFirstPoll,
    /// The generator has a static route whose parameters never come; the
    /// future is polled once, returns `Pending`, and is dropped.
    IsDroppedPendingAfterItsFirstPoll,
}

/// An application with the static route `/pending`, whose parameters never
/// come.
fn pending_app() -> impl IntoView {
    let route = StaticRoute::new().prerender_params(
        futures::future::pending::<leptos_router::static_routes::StaticParamsMap>,
    );
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route path=path!("/pending") ssr=SsrMode::Static(route) view=|| "pending page"/>
            </Routes>
        </Router>
    }
}

/// The future of `try_generate` of a generator whose additional context
/// holds `value`, ended as `generation` says, after `cue` let it go to that
/// end; the generator holds the only copies of the value.
async fn a_generation_ending(generation: Generation, value: Creating, cue: &mut Cue) {
    let held: Shared = Arc::new(Mutex::new(value));
    let context = move || {
        let _held = &held;
        if generation == Generation::PanicsInItsApp {
            std::panic::resume_unwind(Box::new(APP_PANIC));
        }
    };
    let generator = match generation {
        Generation::IsDroppedPendingAfterItsFirstPoll => {
            let (listing, generator) =
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    pending_app,
                    None,
                    context,
                );
            drop(listing);
            generator
        }
        _ => crate::StaticRouteGenerator::new(&leptos_router::RouteList::new(), || (), context),
    };
    let root = crate::tests::support::root::TempRoot::new("route_walks_generation");
    let options = generation_options(&root);
    let mut generating = Box::pin(generator.try_generate(&options));
    cue.destroy().await;
    match generation {
        Generation::Completes | Generation::PanicsInItsApp => {
            let _ = generating.await;
        }
        Generation::IsDroppedBeforeItsFirstPoll => drop(generating),
        Generation::IsDroppedPendingAfterItsFirstPoll => {
            let first = futures::poll!(generating.as_mut());
            assert!(
                first.is_pending(),
                "the generation waits for the parameters of its static route"
            );
            drop(generating);
        }
    }
}

/// [`a_walk_beside_a_destructor`], `first` starting first, of a value that
/// the generation of [`a_generation_ending`] holds.
async fn a_walk_beside_the_end_of_a_generation(
    alone: Alone,
    first: First,
    generation: Generation,
) -> bool {
    a_walk_beside_a_destructor(alone, first, move |value, mut cue| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            a_generation_ending(generation, value, &mut cue).await;
            cue.ended().await;
        })
    })
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the end of a generation", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_the_end_of_a_generation(alone, first, generation)))) as a_value_of_a_static_route_generator_as_its_generation_ends_and_a_route_walk_starts {
        let first = First::TheDestruction;
        let generation = Generation::Completes;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_walk_starts_first {
            let first = First::TheWalk;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_thread_ran_application_code_before_the_walk_started {
                let first = First::ApplicationCodeThenTheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
        when the_app_panics_during_the_generation {
            let generation = Generation::PanicsInItsApp;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_future_of_the_generation_is_dropped_before_its_first_poll {
            let generation = Generation::IsDroppedBeforeItsFirstPoll;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_walk_starts_first {
                let first = First::TheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
                when the_thread_ran_application_code_before_the_walk_started {
                    let first = First::ApplicationCodeThenTheWalk;
                    to loads_the_resource_that_its_destructor_creates {
                        equal(shown(true))
                    }
                }
            }
        }
        when the_future_of_the_generation_is_dropped_pending_after_its_first_poll {
            let generation = Generation::IsDroppedPendingAfterItsFirstPoll;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
    }
}

/// The payload of a panic that leaves the future of `try_generate` of a
/// generator without routes whose additional context panics with
/// [`APP_PANIC`], or `None` when the future completes.
async fn the_panic_of_a_generation_whose_app_panics() -> Option<String> {
    let generator = crate::StaticRouteGenerator::new(
        &leptos_router::RouteList::new(),
        || (),
        || std::panic::resume_unwind(Box::new(APP_PANIC)),
    );
    let root = crate::tests::support::root::TempRoot::new("route_walks_generation_panic");
    let options = generation_options(&root);
    futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(
        generator.try_generate(&options),
    ))
    .await
    .err()
    .map(|payload| {
        payload.downcast_ref::<&str>().map_or_else(
            || String::from("a payload of another type"),
            |text| (*text).to_owned(),
        )
    })
}

lets_expect! {
    expect(run(the_panic_of_a_generation_whose_app_panics)) as the_future_of_a_generation_whose_app_panics {
        to completes_without_continuing_the_panic {
            equal(None)
        }
    }
}

/// The public function of the adapter that builds the route whose handler
/// holds the value, and its argument that holds it.
#[derive(Clone, Copy, Debug)]
enum BuiltBy {
    /// `render_app_to_stream`, its app.
    RenderAppToStream,
    /// `render_app_to_stream_in_order`, its app.
    RenderAppToStreamInOrder,
    /// `render_app_async`, its app.
    RenderAppAsync,
    /// `render_app_to_stream_with_context`, its additional context.
    RenderAppToStreamWithContext,
    /// `render_app_to_stream_with_context_and_replace_blocks`, its
    /// additional context.
    RenderAppToStreamWithContextAndReplaceBlocks,
    /// `render_app_to_stream_in_order_with_context`, its additional
    /// context.
    RenderAppToStreamInOrderWithContext,
    /// `render_app_async_with_context`, its additional context.
    RenderAppAsyncWithContext,
    /// `file_and_error_handler`, its shell.
    FileAndErrorHandler,
    /// `file_and_error_handler_with_context`, its additional context.
    FileAndErrorHandlerWithContext,
    /// `handle_server_fns_with_context`, its additional context.
    HandleServerFnsWithContext,
    /// `LeptosRoutes::leptos_routes`, registered through the registrar,
    /// with the listing of a static route, its app.
    LeptosRoutesForAStaticListing(Registrar),
}

/// The service that ntex builds of an app with the route that `built`
/// builds with an argument that holds `value`; the route holds the only
/// copies of the value.
async fn a_service_of_a_route(built: BuiltBy, value: Creating) -> impl Sized {
    use leptos_router::Method::Get;
    let held: Shared = Arc::new(Mutex::new(value));
    let context = move || {
        let _held = &held;
    };
    let app = {
        let context = context.clone();
        move || context()
    };
    let route = |built_route| NtexApp::new().route("/held", built_route);
    let service = match built {
        BuiltBy::RenderAppToStream => route(crate::render_app_to_stream(app, Get)),
        BuiltBy::RenderAppToStreamInOrder => route(crate::render_app_to_stream_in_order(app, Get)),
        BuiltBy::RenderAppAsync => route(crate::render_app_async(app, Get)),
        BuiltBy::RenderAppToStreamWithContext => route(crate::render_app_to_stream_with_context(
            context,
            || (),
            Get,
        )),
        BuiltBy::RenderAppToStreamWithContextAndReplaceBlocks => route(
            crate::render_app_to_stream_with_context_and_replace_blocks(context, || (), Get, true),
        ),
        BuiltBy::RenderAppToStreamInOrderWithContext => route(
            crate::render_app_to_stream_in_order_with_context(context, || (), Get),
        ),
        BuiltBy::RenderAppAsyncWithContext => {
            route(crate::render_app_async_with_context(context, || (), Get))
        }
        BuiltBy::FileAndErrorHandler => route(crate::file_and_error_handler(move |_| app())),
        BuiltBy::FileAndErrorHandlerWithContext => {
            route(crate::file_and_error_handler_with_context(context, |_| ()))
        }
        BuiltBy::HandleServerFnsWithContext => {
            route(crate::handle_server_fns_with_context(context))
        }
        BuiltBy::LeptosRoutesForAStaticListing(registrar) => registrar.register(
            NtexApp::new(),
            vec![crate::NtexRouteListing::new(
                String::from("/held"),
                SsrMode::Static(StaticRoute::new()),
                [Get],
                Vec::new(),
            )],
            app,
        ),
    };
    test::init_service(service).await
}

/// How the service of the route of [`a_walk_beside_the_end_of_a_service`]
/// ends.
#[derive(Clone, Copy, Debug)]
enum ServiceEnd {
    /// The service of the app of [`a_service_of_a_route`] is dropped.
    Dropped,
    /// The worker of a server of `support::wire::server` whose app has
    /// the route of `render_app_to_stream` stops gracefully.
    TheWorkerStops,
}

/// A server of `support::wire::server` whose app has the route of
/// `render_app_to_stream`, whose app holds `value`: the app of the worker
/// that builds it first holds the only copies of the value.
async fn a_server_of_a_route(value: Creating) -> test::TestServer {
    let slot = Arc::new(Mutex::new(Some(value)));
    support::wire::server(move |_: &()| {
        let held = Arc::new(Mutex::new(slot.lock().unwrap().take()));
        async move {
            NtexApp::new().route(
                "/held",
                crate::render_app_to_stream(
                    move || {
                        let _held = &held;
                    },
                    leptos_router::Method::Get,
                ),
            )
        }
    })
}

/// [`a_walk_beside_a_destructor`], `first` starting first, of a value that
/// the handler of a route built as `built` holds, destroyed as `end` says.
async fn a_walk_beside_the_end_of_a_service(
    alone: Alone,
    first: First,
    built: BuiltBy,
    end: ServiceEnd,
) -> bool {
    a_walk_beside_a_destructor(alone, first, move |value, mut cue| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            match end {
                ServiceEnd::Dropped => {
                    let service = a_service_of_a_route(built, value).await;
                    cue.destroy().await;
                    drop(service);
                    cue.ended().await;
                }
                ServiceEnd::TheWorkerStops => {
                    let server = a_server_of_a_route(value).await;
                    cue.destroy().await;
                    server.stop().await;
                    cue.ended().await;
                    drop(server);
                }
            }
        })
    })
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the end of a service", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_the_end_of_a_service(alone, first, built, end)))) as a_value_of_the_handler_of_a_route_as_its_service_is_dropped_and_a_route_walk_starts {
        let first = First::TheDestruction;
        let built = BuiltBy::RenderAppToStream;
        let end = ServiceEnd::Dropped;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_walk_starts_first {
            let first = First::TheWalk;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_thread_ran_application_code_before_the_walk_started {
                let first = First::ApplicationCodeThenTheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
        when the_worker_of_a_server_with_the_route_stops {
            let end = ServiceEnd::TheWorkerStops;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_renders_in_order {
            let built = BuiltBy::RenderAppToStreamInOrder;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_renders_async {
            let built = BuiltBy::RenderAppAsync;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_streams_with_additional_context {
            let built = BuiltBy::RenderAppToStreamWithContext;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_streams_with_additional_context_and_replaced_blocks {
            let built = BuiltBy::RenderAppToStreamWithContextAndReplaceBlocks;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_renders_in_order_with_additional_context {
            let built = BuiltBy::RenderAppToStreamInOrderWithContext;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_renders_async_with_additional_context {
            let built = BuiltBy::RenderAppAsyncWithContext;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_is_the_file_and_error_handler {
            let built = BuiltBy::FileAndErrorHandler;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_is_the_file_and_error_handler_with_additional_context {
            let built = BuiltBy::FileAndErrorHandlerWithContext;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_handles_server_functions_with_additional_context {
            let built = BuiltBy::HandleServerFnsWithContext;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_route_serves_a_static_listing_of_leptos_routes {
            let built = BuiltBy::LeptosRoutesForAStaticListing(Registrar::TheApp);
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_routes_are_registered_on_a_service_config {
                let built = BuiltBy::LeptosRoutesForAStaticListing(Registrar::AServiceConfig);
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
    }
}

/// The argument of `LeptosRoutes::leptos_routes` that holds the value; the
/// call registers no route that holds it.
#[derive(Clone, Copy, Debug)]
enum Argument {
    /// The app, with no listing.
    TheAppFn,
    /// The `prerender_params` of the static route of a listing that is
    /// excluded.
    AnExcludedListing,
}

/// The app that `registrar` builds with `LeptosRoutes::leptos_routes`,
/// whose `argument` holds `value`; the call holds the only copies of the
/// value.
fn a_registration(registrar: Registrar, argument: Argument, value: Creating) -> impl Sized {
    let held: Shared = Arc::new(Mutex::new(value));
    let (paths, app_fn): (Vec<crate::NtexRouteListing>, Box<dyn Fn() + Send + Sync>) =
        match argument {
            Argument::TheAppFn => (
                Vec::new(),
                Box::new(move || {
                    let _held = &held;
                }),
            ),
            Argument::AnExcludedListing => {
                let route = StaticRoute::new().prerender_params(move || {
                    let _held = &held;
                    async { leptos_router::static_routes::StaticParamsMap(Vec::new()) }
                });
                let mut listing = crate::NtexRouteListing::new(
                    String::from("/held"),
                    SsrMode::Static(route),
                    [leptos_router::Method::Get],
                    Vec::new(),
                );
                listing.exclude = true;
                (vec![listing], Box::new(|| ()))
            }
        };
    let app_fn = Arc::new(app_fn);
    let app_fn = move || app_fn();
    registrar.register(NtexApp::default(), paths, app_fn)
}

/// [`a_walk_beside_a_destructor`], `first` starting first, of a value that
/// `argument` of a registration on `registrar` holds; the point at which the
/// value is destroyed is the registration.
async fn a_walk_beside_the_end_of_a_registration(
    alone: Alone,
    first: First,
    registrar: Registrar,
    argument: Argument,
) -> bool {
    a_walk_beside_a_destructor(alone, first, move |value, mut cue| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            cue.destroy().await;
            let _app = a_registration(registrar, argument, value);
            cue.ended().await;
        })
    })
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the end of a registration", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_the_end_of_a_registration(alone, first, registrar, argument)))) as a_value_of_an_argument_of_leptos_routes_as_the_registration_ends_and_a_route_walk_starts {
        let first = First::TheDestruction;
        let registrar = Registrar::TheApp;
        let argument = Argument::TheAppFn;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_walk_starts_first {
            let first = First::TheWalk;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_thread_ran_application_code_before_the_walk_started {
                let first = First::ApplicationCodeThenTheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
        when the_argument_is_an_excluded_listing {
            let argument = Argument::AnExcludedListing;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
        }
        when the_routes_are_registered_on_a_service_config {
            let registrar = Registrar::AServiceConfig;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_argument_is_an_excluded_listing {
                let argument = Argument::AnExcludedListing;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
    }
}

/// The value that the middleware of [`HeldByItsMiddleware`] takes as it
/// builds its service.
static MIDDLEWARE_VALUE: Mutex<Option<Creating>> = Mutex::new(None);

/// A server function whose middleware holds [`MIDDLEWARE_VALUE`].
#[server(name = HeldByItsMiddleware, prefix = "/route_walks", endpoint = "held", server = crate::NtexServerFnBackend)]
#[middleware(HoldsTheValue)]
async fn held_by_its_middleware() -> Result<(), ServerFnError> {
    Ok(())
}

/// A server-function middleware whose service takes [`MIDDLEWARE_VALUE`]
/// and holds it.
struct HoldsTheValue;

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse> for HoldsTheValue {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        server_fn::middleware::BoxedService::new(
            inner.ser,
            Holding {
                inner,
                _value: MIDDLEWARE_VALUE.lock().unwrap().take(),
            },
        )
    }
}

/// The service of [`HoldsTheValue`].
struct Holding {
    inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    _value: Option<Creating>,
}

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse> for Holding {
    fn run(
        &mut self,
        req: crate::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn Future<Output = crate::NtexServerResponse> + Send>> {
        self.inner.run(req)
    }
}

/// What holds the value of [`a_walk_beside_the_end_of_a_holder`].
#[derive(Clone, Copy, Debug)]
enum Holder {
    /// The function of a `PanicResponse` registered with `App::with_config`,
    /// destroyed as the service of the app is dropped.
    APanicResponse,
    /// The middleware of the server function of the service of
    /// `get_server_fn_service`, after one run of the service.
    TheServiceOfAServerFunction,
    /// As [`Holder::TheServiceOfAServerFunction`], with the service handed
    /// after its run to another runtime thread, which runs no application
    /// code through the adapter before it drops the service.
    TheServiceOfAServerFunctionOnAnotherThread,
}

/// [`a_walk_beside_a_destructor`], `first` starting first, of a value that
/// `holder` holds, destroyed as `holder` is dropped.
async fn a_walk_beside_the_end_of_a_holder(alone: Alone, first: First, holder: Holder) -> bool {
    a_walk_beside_a_destructor(alone, first, move |value, mut cue| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            match holder {
                Holder::APanicResponse => {
                    let held: Shared = Arc::new(Mutex::new(value));
                    let answer = crate::PanicResponse::new(move |_| {
                        let _held = &held;
                        ntex::web::HttpResponse::InternalServerError().build()
                    });
                    let service = test::init_service(
                        NtexApp::new()
                            .with_config(ntex::web::WebAppConfig::new().set_value(answer))
                            .configure(|_| {}),
                    )
                    .await;
                    cue.destroy().await;
                    drop(service);
                }
                Holder::TheServiceOfAServerFunction
                | Holder::TheServiceOfAServerFunctionOnAnotherThread => {
                    *MIDDLEWARE_VALUE.lock().unwrap() = Some(value);
                    let mut service = crate::get_server_fn_service(
                        <HeldByItsMiddleware as server_fn::ServerFn>::PATH,
                        &ntex::http::Method::POST,
                    )
                    .expect("the function is registered");
                    let req = test::TestRequest::post()
                        .uri(<HeldByItsMiddleware as server_fn::ServerFn>::PATH)
                        .to_http_request();
                    let _ = service
                        .run(crate::NtexRequest::from((req, ntex::http::Payload::None)))
                        .await;
                    if matches!(holder, Holder::TheServiceOfAServerFunctionOnAnotherThread) {
                        worker(move || async move {
                            let _ = crate::try_init_executor();
                            cue.destroy().await;
                            drop(service);
                            cue.ended().await;
                        })
                        .finished("the thread that drops the service ends")
                        .await;
                        return;
                    }
                    cue.destroy().await;
                    drop(service);
                }
            }
            cue.ended().await;
        })
    })
    .await
}

lets_expect! {
    expect(in_a_process_of_its_own("a walk starts beside the end of a holder", move |alone| run_with(ntex::rt::DefaultRuntime, move || a_walk_beside_the_end_of_a_holder(alone, first, holder)))) as a_value_of_an_application_handler_as_its_holder_is_dropped_and_a_route_walk_starts {
        let first = First::TheDestruction;
        let holder = Holder::APanicResponse;

        to loads_the_resource_that_its_destructor_creates {
            equal(shown(true))
        }
        when the_walk_starts_first {
            let first = First::TheWalk;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_thread_ran_application_code_before_the_walk_started {
                let first = First::ApplicationCodeThenTheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
            }
        }
        when the_holder_is_the_service_of_a_server_function {
            let holder = Holder::TheServiceOfAServerFunction;
            to loads_the_resource_that_its_destructor_creates {
                equal(shown(true))
            }
            when the_walk_starts_first {
                let first = First::TheWalk;
                to loads_the_resource_that_its_destructor_creates {
                    equal(shown(true))
                }
                when the_service_is_dropped_on_a_thread_that_ran_no_application_code {
                    let holder = Holder::TheServiceOfAServerFunctionOnAnotherThread;
                    to loads_the_resource_that_its_destructor_creates {
                        equal(shown(true))
                    }
                }
            }
        }
    }
}
