//! A route walk of `generate_route_list` beside a page that a route of the
//! adapter renders on another thread, among them a page that walks the
//! routes of an app itself, beside the cleanup of such a page, beside the
//! destruction of the payload of a panic of a task that `NtexExecutor` runs
//! on another thread, beside the end of a walk on another thread, beside
//! another walk, and inside the app of a walk.

use super::support::{
    gate::{Pass, gate},
    runtime::{Worker, run, run_with, within, worker},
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

/// The output of `event` when it comes within the step deadline.
async fn by_the_deadline<T>(event: impl Future<Output = T>) -> Option<T> {
    ntex::time::timeout(super::step_deadline(), event)
        .await
        .ok()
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
    fn start(walker: Walker, stop: Stop) -> Self {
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
                let service = test::init_service(NtexApp::new().leptos_routes(routes, app)).await;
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
/// beside a walk run by `walker`: once the page is registered, the walk
/// starts and stops in its app; the page is then requested and let on until
/// it creates its resource or waits for the walk at the gate between the
/// walk and the code that the adapter runs; then the walk is let through.
/// Whether the walk reaches its app and whether the page ends are observed
/// for the step deadline and reported as values.
///
/// It runs on a System without a request scope: part of the close of a
/// request scope runs as application code on the thread of the run, so it
/// would wait for a walk that never ends.
async fn beside_a_walk(walker: Walker, mode: SsrMode) -> Rendered {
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
        let service = test::init_service(NtexApp::new().leptos_routes(routes, app)).await;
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
    let walking = Walking::start(walker, stop);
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
    expect(run_with(ntex::rt::DefaultRuntime, move || beside_a_walk(walker, mode))) as a_page_rendered_while_a_route_walk_runs {
        let walker = Walker::AThreadOfItsOwn;
        let mode = SsrMode::Async;

        to loads_its_resource_once {
            equal(LOADED_ONCE)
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
/// step, before it creates its resource, and what it does once it passes.
#[derive(Clone)]
struct Inside(HeldPass, AfterItsStop);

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
    let Inside(pass, after) = expect_context::<Inside>();
    let held = pass.lock().unwrap().take();
    if let Some(pass) = held {
        pass.through_blocking();
        if let AfterItsStop::WalksRoutesFirst = after {
            let _ = crate::generate_route_list(inner_app);
        }
    }
    LoadingView()
}

/// An application whose page at `/page`, rendered in `mode`, stops in its
/// first step at `pass`, then does what `after` says, and creates a
/// resource that counts its loads in `loads`.
fn stopping_page_app(
    mode: SsrMode,
    pass: HeldPass,
    after: AfterItsStop,
    loads: Loads,
) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        provide_context(loads.clone());
        provide_context(Inside(pass.clone(), after));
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

/// The page at `/page`, rendered in `mode` on a runtime thread of its own,
/// which is inside its first step as a walk starts on another thread: the
/// page creates its resource once the walk reached its app or waits for
/// the page.
async fn a_walk_starting_beside_a_page_in_a_step(mode: SsrMode) -> Rendered {
    let (created, mut creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let (mut inside, inside_pass) = gate();
    let inside_pass: HeldPass = Arc::new(Mutex::new(Some(inside_pass)));
    let (ready, registered) = oneshot::channel::<()>();
    let (go, requested) = oneshot::channel::<()>();
    let (sent, done) = oneshot::channel::<String>();
    let worker = worker(move || async move {
        let app = stopping_page_app(mode, inside_pass, AfterItsStop::CreatesItsResource, loads);
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(NtexApp::new().leptos_routes(routes, app)).await;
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

    let (beyond, mut met) = mpsc::unbounded::<()>();
    let (gate, pass) = gate();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived: beyond.clone(),
    };
    let (start, started) = std::sync::mpsc::channel::<()>();
    let (returned, walk_return) = oneshot::channel::<()>();
    let walker = thread::spawn(move || {
        let _ = started.recv();
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    crate::routes::walk_gate::waits::on_wait(walker.thread().id(), move || {
        let _ = beyond.unbounded_send(());
    });
    let _ = start.send(());
    within("the walk reaches its app or waits for the page", met.next()).await;
    inside.open();
    within("the page creates its resource", creations.next()).await;
    gate.open();
    let _ = within("the walk ends", walk_return).await;
    page.rendered(true).await
}

lets_expect! {
    expect(run(move || a_walk_starting_beside_a_page_in_a_step(mode))) as a_page_inside_a_step_as_a_route_walk_starts {
        let mode = SsrMode::Async;

        to loads_its_resource_once {
            equal(LOADED_ONCE)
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
    }
}

/// The page at `/page`, rendered as `Async` on a runtime thread of its own,
/// which is inside its first step as a walk starts on another thread and
/// walks the routes of [`inner_app`] once it passes its stop: once the walk
/// waits at the gate, the page is let on; whether the walk then reaches its
/// app is observed for the step deadline and reported as a value; then the
/// walk is let through, and the page walks and creates its resource.
///
/// It runs on a System without a request scope, for the reason that
/// [`beside_a_walk`] gives.
async fn a_walk_starting_beside_a_page_that_walks() -> Rendered {
    let (created, _creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let (mut inside, inside_pass) = gate();
    let inside_pass: HeldPass = Arc::new(Mutex::new(Some(inside_pass)));
    let (ready, registered) = oneshot::channel::<()>();
    let (go, requested) = oneshot::channel::<()>();
    let (sent, done) = oneshot::channel::<String>();
    let worker = worker(move || async move {
        let app = stopping_page_app(
            SsrMode::Async,
            inside_pass,
            AfterItsStop::WalksRoutesFirst,
            loads,
        );
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(NtexApp::new().leptos_routes(routes, app)).await;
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

    let (waiting, mut waits) = mpsc::unbounded::<()>();
    let (gate, pass) = gate();
    let (arrived, mut arrivals) = mpsc::unbounded::<()>();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(pass))),
        arrived,
    };
    let (start, started) = std::sync::mpsc::channel::<()>();
    let (returned, walk_return) = oneshot::channel::<()>();
    let walker = thread::spawn(move || {
        let _ = started.recv();
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    crate::routes::walk_gate::waits::on_wait(walker.thread().id(), move || {
        let _ = waiting.unbounded_send(());
    });
    let _ = start.send(());
    within("the walk waits at the gate", waits.next()).await;
    inside.open();
    if by_the_deadline(arrivals.next()).await.is_none() {
        return page.rendered(false).await;
    }
    gate.open();
    let _ = within("the walk ends", walk_return).await;
    page.rendered(true).await
}

lets_expect! {
    expect(run_with(ntex::rt::DefaultRuntime, a_walk_starting_beside_a_page_that_walks)) as a_page_that_walks_routes_after_a_step_as_a_route_walk_starts {
        to loads_its_resource_once {
            equal(LOADED_ONCE)
        }
    }
}

/// The pass at which the `on_cleanup` hook of the page of [`cleaning_app`]
/// stops before it creates its resource, and what counts the loads of that
/// resource.
#[derive(Clone)]
struct Hook {
    pass: HeldPass,
    loads: Loads,
}

/// An application whose page at `/page`, rendered in `mode`, registers on
/// its root Owner an `on_cleanup` hook that stops at the pass that `hook`
/// holds when the hook runs and then creates a resource that counts its
/// loads in the loads of `hook`.
fn cleaning_app(mode: SsrMode, hook: Hook) -> impl Fn() -> AnyView + Clone + Send + 'static {
    move || {
        let hook = hook.clone();
        on_cleanup(move || {
            let held = hook.pass.lock().unwrap().take();
            if let Some(pass) = held {
                pass.through_blocking();
                let _ = counted_resource(hook.loads.polls.clone());
                let _ = hook.loads.created.unbounded_send(());
            }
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

/// The polls of the loader of the resource that the `on_cleanup` hook of
/// the page at `/page`, rendered in `mode` on a runtime thread of its own,
/// creates when the hook stops as a walk starts on another thread: the
/// hook goes on once the walk reached its app or waits at the gate, and
/// the walk goes on once the hook created its resource.
async fn a_walk_starting_beside_a_hook(mode: SsrMode) -> usize {
    let (created, mut creations) = mpsc::unbounded::<()>();
    let loads = Loads {
        polls: Arc::new(AtomicUsize::new(0)),
        created,
    };
    let polls = loads.polls.clone();
    let pass: HeldPass = Arc::new(Mutex::new(None));
    let hook = Hook {
        pass: pass.clone(),
        loads,
    };
    let (ready, registered) = oneshot::channel::<()>();
    let (go, requested) = oneshot::channel::<()>();
    let page = worker(move || async move {
        let app = cleaning_app(mode, hook);
        let routes = crate::generate_route_list(app.clone());
        let service = test::init_service(NtexApp::new().leptos_routes(routes, app)).await;
        let _ = ready.send(());
        let _ = requested.await;
        let response =
            test::call_service(&service, test::TestRequest::with_uri("/page").to_request()).await;
        let _ = test::read_body(response).await;
    });
    let _ = within("the page is registered", registered).await;
    let (mut inside, inside_pass) = gate();
    *pass.lock().unwrap() = Some(inside_pass);
    let _ = go.send(());
    inside.reached("the hook of the page stops").await;

    let (beyond, mut met) = mpsc::unbounded::<()>();
    let (gate, walk_pass) = gate();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(walk_pass))),
        arrived: beyond.clone(),
    };
    let (start, started) = std::sync::mpsc::channel::<()>();
    let (returned, walk_return) = oneshot::channel::<()>();
    let walker = thread::spawn(move || {
        let _ = started.recv();
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    crate::routes::walk_gate::waits::on_wait(walker.thread().id(), move || {
        let _ = beyond.unbounded_send(());
    });
    let _ = start.send(());
    within("the walk reaches its app or waits at the gate", met.next()).await;
    inside.open();
    within("the hook creates its resource", creations.next()).await;
    gate.open();
    let _ = within("the walk ends", walk_return).await;
    page.finished("the page ends").await;
    polls.load(Ordering::SeqCst)
}

lets_expect! {
    expect(run(move || a_walk_starting_beside_a_hook(mode))) as an_on_cleanup_hook_of_a_page_as_a_route_walk_starts {
        let mode = SsrMode::Async;

        to loads_the_resource_that_it_creates_once {
            equal(1)
        }
        when the_page_renders_in_order {
            let mode = SsrMode::InOrder;
            to loads_the_resource_that_it_creates_once {
                equal(1)
            }
        }
        when the_page_streams_out_of_order {
            let mode = SsrMode::OutOfOrder;
            to loads_the_resource_that_it_creates_once {
                equal(1)
            }
        }
        when the_page_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to loads_the_resource_that_it_creates_once {
                equal(1)
            }
        }
    }
}

/// A value whose destructor stops at `pass`, then creates a resource whose
/// loader sends on `loaded`, then announces on `created` that it created the
/// resource.
struct Creating {
    pass: Option<Pass>,
    loaded: Option<oneshot::Sender<()>>,
    created: mpsc::UnboundedSender<()>,
}

impl Drop for Creating {
    fn drop(&mut self) {
        if let Some(pass) = self.pass.take() {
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

/// Whether the resource that the destructor of a [`Creating`] creates loads,
/// when `destroying` starts a runtime thread of its own that destroys that
/// value, and a walk starts on another thread while that destructor stops:
/// the destructor goes on once the walk reached its app or waits at the
/// gate, and the walk goes on once the destructor created its resource. The
/// thread of `destroying` ends once it receives on its channel.
///
/// The scenarios of this function run one at a time in the process, so that
/// the walk of one of them does not wait at the gate for the walk of
/// another of them.
async fn a_walk_starting_beside_a_destructor(
    destroying: impl FnOnce(Creating, oneshot::Receiver<()>) -> Worker<()>,
) -> bool {
    static ONE_AT_A_TIME: std::sync::LazyLock<futures::lock::Mutex<()>> =
        std::sync::LazyLock::new(|| futures::lock::Mutex::new(()));
    let _alone = ONE_AT_A_TIME.lock().await;
    let (created, mut creations) = mpsc::unbounded::<()>();
    let (loaded, load) = oneshot::channel::<()>();
    let (mut inside, inside_pass) = gate();
    let value = Creating {
        pass: Some(inside_pass),
        loaded: Some(loaded),
        created,
    };
    let (end, ending) = oneshot::channel::<()>();
    let destroyer = destroying(value, ending);
    inside.reached("the destructor of the value stops").await;

    let (beyond, mut met) = mpsc::unbounded::<()>();
    let (gate, walk_pass) = gate();
    let stop = Stop {
        pass: Arc::new(Mutex::new(Some(walk_pass))),
        arrived: beyond.clone(),
    };
    let (start, started) = std::sync::mpsc::channel::<()>();
    let (returned, walk_return) = oneshot::channel::<()>();
    let walker = thread::spawn(move || {
        let _ = started.recv();
        let _ = crate::generate_route_list(stopping_app(stop));
        let _ = returned.send(());
    });
    crate::routes::walk_gate::waits::on_wait(walker.thread().id(), move || {
        let _ = beyond.unbounded_send(());
    });
    let _ = start.send(());
    within("the walk reaches its app or waits at the gate", met.next()).await;
    inside.open();
    within("the destructor creates its resource", creations.next()).await;
    gate.open();
    let _ = within("the walk ends", walk_return).await;
    let loaded = by_the_deadline(load).await.is_some_and(|sent| sent.is_ok());
    let _ = end.send(());
    destroyer
        .finished("the thread that destroys the value ends")
        .await;
    loaded
}

/// Where the task of [`a_walk_starting_beside_a_payload`] is spawned through
/// `leptos::task::spawn_local`, which `NtexExecutor` runs.
#[derive(Clone, Copy, Debug)]
enum Spawned {
    /// Outside every reactive scope of the adapter.
    InNoScope,
    /// In a life of the adapter that contains its panics and is alive when
    /// the task panics.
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
                let life = crate::owner::Life::root(
                    crate::owner::OnPanic::Contain,
                    crate::owner::Tasks::Run,
                    None,
                );
                let _ = life.enter(|| leptos::task::spawn_local(task));
                Some(life)
            }
        }
    }
}

/// [`a_walk_starting_beside_a_destructor`] of a task spawned as `spawned`
/// that panics with the value as its payload.
async fn a_walk_starting_beside_a_payload(spawned: Spawned) -> bool {
    a_walk_starting_beside_a_destructor(move |payload, ending| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            let life = spawned.spawn(async move {
                std::panic::resume_unwind(Box::new(payload));
            });
            let _ = ending.await;
            drop(life);
        })
    })
    .await
}

lets_expect! {
    expect(run_with(ntex::rt::DefaultRuntime, move || a_walk_starting_beside_a_payload(spawned))) as the_payload_of_a_panic_of_a_task_as_a_route_walk_starts {
        let spawned = Spawned::InNoScope;

        to loads_the_resource_that_its_destructor_creates {
            be_true
        }
        when the_task_runs_in_a_life_of_the_adapter {
            let spawned = Spawned::InALife;
            to loads_the_resource_that_its_destructor_creates {
                be_true
            }
        }
    }
}

/// The function of [`a_walk_starting_beside_the_end_of_a_walk`] that walks
/// the routes of the app that holds the value.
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

/// [`a_walk_starting_beside_a_destructor`] of a walk of `called`, of an app
/// that holds the value as `held` says, on a thread that runs no
/// application code through the adapter outside that walk.
async fn a_walk_starting_beside_the_end_of_a_walk(called: Called, held: HeldBy) -> bool {
    a_walk_starting_beside_a_destructor(move |value, ending| {
        worker(move || async move {
            let _ = crate::try_init_executor();
            let app = holding_app(held, value);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match called {
                Called::GenerateRouteList => drop(crate::generate_route_list(app)),
                Called::ExcludingTheStaticRoute => {
                    drop(crate::generate_route_list_with_exclusions(
                        app,
                        Some(vec![String::from("/static")]),
                    ))
                }
            }));
            let _ = ending.await;
        })
    })
    .await
}

lets_expect! {
    expect(run_with(ntex::rt::DefaultRuntime, move || a_walk_starting_beside_the_end_of_a_walk(called, held))) as a_value_of_the_app_of_a_walk_as_another_route_walk_starts {
        let called = Called::GenerateRouteList;
        let held = HeldBy::TheApp;

        to loads_the_resource_that_its_destructor_creates {
            be_true
        }
        when the_app_panics_during_the_walk {
            let held = HeldBy::AnAppThatPanics;
            to loads_the_resource_that_its_destructor_creates {
                be_true
            }
        }
        when the_walk_excludes_the_static_route {
            let called = Called::ExcludingTheStaticRoute;
            to loads_the_resource_that_its_destructor_creates {
                be_true
            }
            when the_value_is_held_by_the_regeneration_of_that_route {
                let held = HeldBy::TheRegenerationOfTheStaticRoute;
                to loads_the_resource_that_its_destructor_creates {
                    be_true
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
