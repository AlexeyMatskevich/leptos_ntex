//! The static generation of a page and the request scope of the worker that
//! runs it: each worker is a thread with its own ntex System, and the workers
//! share the runtime of one route listing, as the workers of a server do.

use super::render_fixture::{RenderStop, StoppedRender, render_case};
use super::*;
use crate::{
    LeptosRoutes, RequestAccessError,
    tests::support::{
        runtime::{caught, run_with_deadline_ms, system, within},
        thread_end::{self, Opener, Side, ThreadEnd},
    },
};
use futures::channel::oneshot;
use leptos::prelude::*;
use leptos_router::{
    SsrMode,
    components::{Route as LeptosRoute, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::web::{App, test};
use std::{
    convert::identity,
    future::Future,
    rc::Rc,
    sync::{Weak, atomic::AtomicUsize},
    task::{Context, Poll},
};

const PAGE: &str = "/pages/held";

/// The text of the render of the page for [`PAGE`]: it names the path of
/// the render.
const PAGE_TEXT: &str = "Rendered for [/pages/held]";

/// The body of an answer for the page.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Body {
    Empty,
    /// A body that holds [`PAGE_TEXT`].
    ThePage,
    Other(String),
}

impl Body {
    /// The body whose bytes are `body`.
    fn of(body: &[u8]) -> Self {
        match String::from_utf8_lossy(body).into_owned() {
            text if text.is_empty() => Self::Empty,
            text if text.contains(PAGE_TEXT) => Self::ThePage,
            text => Self::Other(text),
        }
    }
}

/// The status and the body of an answer for the page.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Answer {
    status: StatusCode,
    body: Body,
}

/// The page, served.
const SERVED: Answer = Answer {
    status: StatusCode::OK,
    body: Body::ThePage,
};

/// What the file of the page holds right before a cache miss of the page, the
/// answer of that miss, and what the file holds once it is answered.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Miss {
    /// What the file of the page holds right before the miss is made; `None`
    /// when it does not read as a regular file.
    file_before: Option<Body>,
    answer: Answer,
    /// What the file of the page holds once the miss is answered; `None` when
    /// it does not read as a regular file.
    file: Option<Body>,
}

/// The page, absent before the miss, served and published by it.
const PUBLISHED: Miss = Miss {
    file_before: None,
    answer: SERVED,
    file: Some(Body::ThePage),
};

/// What happens to the worker that started the generation of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// Its System returns, and with it the request scope of `RequestRuntime`.
    ReturnsNormally,
    /// The root future of its System panics, outside the generation.
    Panics,
    /// It runs without `RequestRuntime` under a `RequestScope` opened by hand,
    /// and closes that scope while its System keeps running.
    ClosesItsScopeWhileRunning,
    /// It opened a second `RequestScope` inside the one of `RequestRuntime`
    /// before the cache miss, and closes the second one.
    ClosesANestedScope,
    /// The generation task of the page panics once its next render returned,
    /// and nothing else of the worker does: an event of the regeneration
    /// stream, the release of the render slot or the release of the held
    /// render starts that render. The worker returns once the generation
    /// ended.
    ItsGenerationTaskPanics,
    /// The view of the next render of the page panics, and nothing else of
    /// the worker does: that render starts as under
    /// [`Fate::ItsGenerationTaskPanics`]. The worker returns once the
    /// generation reported a failure and the cache miss of the worker, if
    /// any, was answered.
    TheNextRenderPanics,
}

/// Where the generation of the page stands when the fate of its worker
/// plays out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// A cache miss published the page and installed its regeneration
    /// stream; nobody waits.
    IdleSubscribed,
    /// `try_generate` published the page and installed its regeneration
    /// stream.
    SubscribedAtStartup,
    /// The render of the page runs for the cache miss that started it, and a
    /// cache miss on another worker joined it.
    RenderingForACaller,
    /// A cache miss published the page and installed its regeneration
    /// stream, the stream fired while something else held the render slot,
    /// and the refresh waits for that slot; nobody waits for the page.
    AwaitingSlotForRefresh,
}

/// Whether anything but the generation of the page holds the static runtime
/// of the route listing when the owner scope closes. A cache miss that waits
/// for the generation holds that runtime through the render it awaits, so the
/// generation is left alone with it only when nobody waits: as
/// [`Standing::IdleSubscribed`], [`Standing::SubscribedAtStartup`] or
/// [`Standing::AwaitingSlotForRefresh`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holders {
    /// The workers, the route listing and the generator keep holding it.
    Kept,
    /// The worker drops its application, and the route listing and the
    /// generator are dropped, before the scope closes.
    Released,
}

/// The generations of a static runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Generations {
    /// The works that are open.
    open: usize,
    /// The generation tasks that are neither destroyed nor left undestroyed
    /// by a scope that closes.
    tasks: usize,
}

/// No open work and no generation task.
const NO_GENERATION: Generations = Generations { open: 0, tasks: 0 };

/// The state of the shared runtime once the fate of the worker has played
/// out: after the thread of a worker that returned or panicked was joined;
/// when its fate closes a scope and a caller awaits the render, once the
/// render is gone and that caller answered; otherwise as soon as that scope
/// closed, before the worker yields to its runtime.
#[derive(Debug, Default, PartialEq)]
struct Aftermath {
    /// The generations of the static runtime of the listing; `None` once
    /// nothing holds that runtime. When the fate closes a scope, what the
    /// close left before the worker yields to its runtime.
    generations: Option<Generations>,
    /// Stream units of the policy in use.
    stream_units: u64,
    /// The policy hands out its one render slot, once the slot the
    /// specification held for [`Standing::AwaitingSlotForRefresh`] returned.
    slot_free: bool,
    /// The render of the page ran on after it was released.
    render_resumed: bool,
    /// The page is published under the site root.
    published: bool,
    /// Calls of the regeneration stream factory of the page.
    subscriptions: usize,
    /// Regeneration streams of the page not dropped yet.
    live_streams: usize,
    /// What the generation of the page holds for the application, observed on
    /// the thread of the worker that started it, before that thread exits:
    /// under [`Fate::ClosesItsScopeWhileRunning`] and
    /// [`Fate::ClosesANestedScope`], inside its System, which still runs, once
    /// the scope that the fate closes closed; under the other fates, once its
    /// System returned or panicked.
    held: Held,
    /// The status of the cache miss on another worker that joined the
    /// render; `None` when it did not come within the step deadline.
    joiner: Option<StatusCode>,
    /// The next cache miss of the page on that worker, made once the joiner
    /// was answered, with the file of the page right before and after it.
    next_miss: Option<Miss>,
    /// The answer of a request for the page on another worker, made once the
    /// fate of the worker played out, when the standing is not
    /// [`Standing::RenderingForACaller`] and the holders are [`Holders::Kept`];
    /// `None` when that request was not made, or its answer did not come within
    /// the step deadline.
    next_request: Option<Answer>,
    /// Calls of the regeneration stream factory of the page once that request
    /// was answered; `0` when it was not made.
    subscriptions_after_the_next_request: usize,
    /// The diagnostic lines of the static runtime of the listing; none once
    /// nothing holds that runtime.
    reports: Vec<String>,
    /// The diagnostic lines of that runtime written before the request scope
    /// that owns the generation closed; `None` while it is open.
    reports_when_its_scope_closed: Option<Vec<String>>,
}

/// What the application handed to the adapter and the adapter has not
/// dropped yet: what a generation holds while it is open.
#[derive(Debug, Default, PartialEq)]
struct Held {
    /// Copies of the application callbacks, the app function and
    /// `additional_context`, that the adapter made while the worker that
    /// started the generation served; a generation keeps one of each as its
    /// rendering callbacks, and a render runs with more.
    callbacks: usize,
    /// Regeneration streams of the page.
    streams: usize,
    /// Reactive scopes of renders of the page that were not cleaned up.
    render_scopes: usize,
}

/// Nothing of the application is held.
const NOTHING_HELD: Held = Held {
    callbacks: 0,
    streams: 0,
    render_scopes: 0,
};

/// What an open generation that published the page and installed its
/// regeneration stream holds: its rendering callbacks, the stream, and the
/// reactive scope of the render that installed the stream.
const SUBSCRIBED_GENERATION: Held = Held {
    callbacks: 2,
    streams: 1,
    render_scopes: 1,
};

thread_local! {
    /// Set on the thread of the worker that starts the generation of the
    /// page once its application is built.
    static SERVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Captured by the application callbacks of the workers and the generator;
/// [`Held::callbacks`] counts the copies made on a thread while [`SERVING`]
/// is set there.
struct CallbackCopy {
    live: Arc<AtomicUsize>,
    counted: bool,
}
impl CallbackCopy {
    fn original(live: Arc<AtomicUsize>) -> Self {
        Self {
            live,
            counted: false,
        }
    }
}
impl Clone for CallbackCopy {
    fn clone(&self) -> Self {
        let counted = SERVING.with(std::cell::Cell::get);
        if counted {
            self.live.fetch_add(1, Ordering::SeqCst);
        }
        Self {
            live: self.live.clone(),
            counted,
        }
    }
}
impl Drop for CallbackCopy {
    fn drop(&mut self) {
        if self.counted {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The render of the page that takes the armed `stop` waits until it is
/// released, and the render that takes `gone` says when it is gone,
/// completed or destroyed.
#[derive(Default)]
struct Gate {
    stop: RenderStop,
    gone: Mutex<Option<oneshot::Sender<()>>>,
    /// Releases the render; kept here so that a worker that stops does not
    /// release it by dropping it.
    releaser: Mutex<Option<oneshot::Sender<()>>>,
    /// The render ran on after it was released.
    resumed: std::sync::atomic::AtomicBool,
    /// The next render that passes the gate panics; it clears this.
    panics: std::sync::atomic::AtomicBool,
    /// What the render read of its request once it was released.
    read: Mutex<Option<RequestRead>>,
    /// A value that the next render that passes the gate holds while it
    /// waits there.
    held_value: Mutex<Option<PanicsAsItDrops>>,
}

/// Sends on `dropped` when it is destroyed, then unwinds with `text` as the
/// payload, without the panic hook.
struct PanicsAsItDrops {
    dropped: std::sync::mpsc::Sender<()>,
    text: String,
}

impl Drop for PanicsAsItDrops {
    fn drop(&mut self) {
        let _ = self.dropped.send(());
        std::panic::resume_unwind(Box::new(std::mem::take(&mut self.text)));
    }
}

/// What a render of the page read of the request in its context.
#[derive(Debug, PartialEq)]
struct RequestRead {
    /// The request scope that the request is registered in.
    scope: crate::request::ScopeId,
    /// The path that `Request::with` read.
    path: Result<String, RequestAccessError>,
}

struct GoneOnDrop(Option<oneshot::Sender<()>>);
impl Drop for GoneOnDrop {
    fn drop(&mut self) {
        if let Some(gone) = self.0.take() {
            let _ = gone.send(());
        }
    }
}

/// Regeneration streams of the page: they fire only when told to, never
/// end, and count themselves while they live.
#[derive(Default)]
struct Streams {
    created: AtomicUsize,
    live: AtomicUsize,
    /// Tells each stream created so far to fire once.
    fire: Mutex<Vec<futures::channel::mpsc::UnboundedSender<()>>>,
}
impl Streams {
    fn fire(&self) {
        for fire in self.fire.lock().unwrap().iter() {
            let _ = fire.unbounded_send(());
        }
    }
}
struct Stream {
    streams: Arc<Streams>,
    fired: futures::channel::mpsc::UnboundedReceiver<()>,
}
impl futures::Stream for Stream {
    type Item = ();
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        match futures::StreamExt::poll_next_unpin(&mut self.fired, cx) {
            Poll::Ready(Some(())) => Poll::Ready(Some(())),
            Poll::Ready(None) | Poll::Pending => Poll::Pending,
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.streams.live.fetch_sub(1, Ordering::SeqCst);
    }
}

fn page(gate: Arc<Gate>, streams: Arc<Streams>, render_scopes: Arc<AtomicUsize>) -> impl IntoView {
    let route = StaticRoute::new().regenerate(move |_| {
        streams.created.fetch_add(1, Ordering::SeqCst);
        streams.live.fetch_add(1, Ordering::SeqCst);
        let (fire, fired) = futures::channel::mpsc::unbounded();
        streams.fire.lock().unwrap().push(fire);
        Stream {
            streams: streams.clone(),
            fired,
        }
    });
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/held") ssr=SsrMode::Static(route)
                view=move || {
                    render_scopes.fetch_add(1, Ordering::SeqCst);
                    let cleaned = render_scopes.clone();
                    on_cleanup(move || {
                        cleaned.fetch_sub(1, Ordering::SeqCst);
                    });
                    let wait = gate.stop.take();
                    let gone = GoneOnDrop(gate.gone.lock().unwrap().take());
                    let held_value = gate.held_value.lock().unwrap().take();
                    let resumed = gate.clone();
                    let request = use_context::<crate::Request>();
                    let path = leptos_router::hooks::use_location().pathname.get_untracked();
                    Suspend::new(async move {
                        let _gone = gone;
                        let _held_value = held_value;
                        if let Some(wait) = wait {
                            wait.pass().await;
                            resumed.resumed.store(true, Ordering::SeqCst);
                            *resumed.read.lock().unwrap() = request.map(|request| RequestRead {
                                scope: request.scope(),
                                path: request.with(|native| native.path().to_owned()),
                            });
                        }
                        if resumed.panics.swap(false, Ordering::SeqCst) {
                            // Unwinds without the panic hook, as the worker
                            // that panics does.
                            std::panic::resume_unwind(Box::new(RENDER_PANIC));
                        }
                        format!("Rendered for [{path}]")
                    })
                }/>
        </Routes></Router>
    }
}

/// One page with a regeneration stream, published by workers that share
/// one route listing, under a policy with one render slot.
#[derive(Clone)]
struct Site {
    root: crate::tests::support::root::TempRoot,
    gate: Arc<Gate>,
    policy: StaticRoutePolicy,
    /// Holds the static runtime of the page; `None` once released.
    routes: Arc<Mutex<Option<Vec<crate::NtexRouteListing>>>>,
    /// Shares the runtime of `routes`; taken by the worker that runs it.
    generator: Arc<Mutex<Option<StaticRouteGenerator>>>,
    /// The static runtime of `routes`, observed without being held.
    runtime: Weak<StaticRuntime>,
    /// The diagnostic lines of that runtime.
    reports: Arc<crate::checkpoint::Watch>,
    streams: Arc<Streams>,
    app_fn: Arc<dyn Fn() -> AnyView + Send + Sync>,
    /// The copies of the application callbacks that [`Held::callbacks`]
    /// counts.
    callback_copies: Arc<AtomicUsize>,
    /// The reactive scopes of renders of the page not cleaned up yet.
    render_scopes: Arc<AtomicUsize>,
    /// A render slot of the policy held outside the generation of the page.
    held_slot: Arc<Mutex<Option<policy::Permit>>>,
    witness: Arc<ScopeWitness>,
}

/// Keeps the diagnostic lines of a static runtime that were written before a
/// request scope closed. Bound to the scope before anything else, it is told
/// first when the scope closes, before the static runtime reports what ended
/// with the scope.
struct ScopeWitness {
    runtime: Weak<StaticRuntime>,
    reports: Arc<crate::checkpoint::Watch>,
    seen: Mutex<Option<Vec<String>>>,
}

impl crate::request::ScopeBound for ScopeWitness {
    fn scope_closed(
        &self,
        _: crate::request::ScopeId,
        _: crate::request::ScopeEnd,
        _: crate::request::Teardown,
    ) {
        let reports = self
            .runtime
            .upgrade()
            .map(|_| self.reports.notes())
            .unwrap_or_default();
        *self.seen.lock().unwrap() = Some(reports);
    }
}

impl Site {
    fn new(gate: Arc<Gate>) -> Self {
        let root = crate::tests::support::root::TempRoot::new("static_work_owner");
        let policy = futures::executor::block_on(StaticRoutePolicy::open(
            &*root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new()
                .with_renders(1)
                .with_waiters(4)
                .with_subscriptions(1),
        ))
        .unwrap();
        let streams = Arc::new(Streams::default());
        let render_scopes = Arc::new(AtomicUsize::new(0));
        let app_fn: Arc<dyn Fn() -> AnyView + Send + Sync> = {
            let streams = streams.clone();
            let gate = gate.clone();
            let render_scopes = render_scopes.clone();
            Arc::new(move || page(gate.clone(), streams.clone(), render_scopes.clone()).into_any())
        };
        let callback_copies = Arc::new(AtomicUsize::new(0));
        let (routes, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            {
                let app_fn = app_fn.clone();
                let copy = CallbackCopy::original(callback_copies.clone());
                move || {
                    let _copy = &copy;
                    app_fn()
                }
            },
            None,
            {
                let copy = CallbackCopy::original(callback_copies.clone());
                move || {
                    let _copy = &copy;
                }
            },
        );
        policy.configure_routes(&routes).unwrap();
        let runtime = Arc::downgrade(&routes[0].runtime);
        let reports = Arc::new(crate::checkpoint::watch_of(
            crate::checkpoint::Observed::Reported,
            &routes[0].runtime,
        ));
        let witness = Arc::new(ScopeWitness {
            runtime: runtime.clone(),
            reports: reports.clone(),
            seen: Mutex::default(),
        });
        Self {
            root,
            gate,
            policy,
            routes: Arc::new(Mutex::new(Some(routes))),
            generator: Arc::new(Mutex::new(Some(generator))),
            runtime,
            reports,
            streams,
            app_fn,
            callback_copies,
            render_scopes,
            held_slot: Arc::default(),
            witness,
        }
    }

    /// The generations of the static runtime of the listing; `None` once
    /// nothing holds that runtime.
    fn generations(&self) -> Option<Generations> {
        let works = self.runtime.upgrade()?.works();
        Some(Generations {
            open: works.open.len(),
            tasks: works.tasks,
        })
    }

    /// Waits, as the named step `step` of [`within`], until `holds` holds
    /// for the works of the static runtime of the listing, which it holds
    /// only while it waits.
    async fn until(&self, step: &'static str, holds: impl FnMut(&work::Works) -> bool) {
        let runtime = self
            .runtime
            .upgrade()
            .expect("the listing holds its static runtime while a step waits");
        within(step, runtime.until(holds)).await;
    }

    /// The route listing of the page.
    fn routes(&self) -> Vec<crate::NtexRouteListing> {
        self.routes
            .lock()
            .unwrap()
            .clone()
            .expect("the listing is held until it is released")
    }

    /// Drops the route listing and the generator of every clone of this site.
    fn release_the_listing(&self) {
        drop(self.routes.lock().unwrap().take());
        drop(self.generator.lock().unwrap().take());
    }

    /// What the application handed to the adapter and the adapter holds.
    fn held(&self) -> Held {
        Held {
            callbacks: self.callback_copies.load(Ordering::SeqCst),
            streams: self.streams.live.load(Ordering::SeqCst),
            render_scopes: self.render_scopes.load(Ordering::SeqCst),
        }
    }

    /// The diagnostic lines of the static runtime of the listing so far;
    /// none once nothing holds that runtime.
    fn reports(&self) -> Vec<String> {
        self.runtime
            .upgrade()
            .map(|_| self.reports.notes())
            .unwrap_or_default()
    }

    fn aftermath(&self) -> Aftermath {
        drop(self.held_slot.lock().unwrap().take());
        Aftermath {
            generations: self.generations(),
            stream_units: self.policy.units_in_use().1,
            slot_free: self.policy.render().is_ok(),
            render_resumed: self.gate.resumed.load(Ordering::SeqCst),
            published: self.root.join("pages/held.html").is_file(),
            subscriptions: self.streams.created.load(Ordering::SeqCst),
            live_streams: self.streams.live.load(Ordering::SeqCst),
            held: self.held(),
            joiner: None,
            next_miss: None,
            next_request: None,
            subscriptions_after_the_next_request: 0,
            reports: self.reports(),
            reports_when_its_scope_closed: self.witness.seen.lock().unwrap().clone(),
        }
    }
}

fn options(site: &Site) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_work_owner")
        .site_root(site.root.to_string_lossy().into_owned())
        .build()
}

/// The application of a worker, which serves `site`.
async fn app(
    site: Site,
) -> Rc<ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError>> {
    let app_fn = site.app_fn.clone();
    let app_copy = CallbackCopy::original(site.callback_copies.clone());
    let context_copy = CallbackCopy::original(site.callback_copies.clone());
    Rc::new(
        test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options(&site)))
                .leptos_routes_with_context(
                    site.routes(),
                    move || {
                        let _copy = &context_copy;
                    },
                    move || {
                        let _copy = &app_copy;
                        app_fn()
                    },
                ),
        )
        .await,
    )
}

/// The answer to a request for the page, a cache miss while it is not
/// published, served by `app` in a task of this worker.
fn miss(
    app: &Rc<ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError>>,
) -> ntex::rt::JoinHandle<Answer> {
    let app = app.clone();
    ntex::rt::spawn(async move {
        let response =
            test::call_service(&*app, test::TestRequest::with_uri(PAGE).to_request()).await;
        let status = response.status();
        let body = Body::of(&test::read_body(response).await);
        Answer { status, body }
    })
}

/// `future`, or `None` once [`crate::tests::step_deadline`] has passed.
async fn within_deadline<T>(future: impl Future<Output = T>) -> Option<T> {
    ntex::time::timeout(crate::tests::step_deadline(), future)
        .await
        .ok()
}

/// The panic of a worker whose fate is [`Fate::Panics`].
const WORKER_PANIC: &str = "the worker panics";

/// The panic of a render of the page under [`Fate::TheNextRenderPanics`].
const RENDER_PANIC: &str = "the render of the page panics";

/// The panic of the generation task of the page under
/// [`Fate::ItsGenerationTaskPanics`].
const GENERATION_TASK_PANIC: &str = "the generation task of the page panics";

impl Fate {
    /// The panic that this fate makes the System of the worker end with, if
    /// any; [`caught`] states which panics a leaf takes for it.
    fn panic(self) -> Option<&'static str> {
        match self {
            Self::Panics => Some(WORKER_PANIC),
            Self::ReturnsNormally
            | Self::ClosesItsScopeWhileRunning
            | Self::ClosesANestedScope
            | Self::ItsGenerationTaskPanics
            | Self::TheNextRenderPanics => None,
        }
    }
}

/// What `thread` returned; a panic of the thread is resumed with its
/// payload.
fn joined<T>(thread: std::thread::JoinHandle<T>) -> T {
    thread
        .join()
        .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
}

/// A payload that the System of the worker may panic with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Payload {
    /// The panic of [`Fate::Panics`].
    TheWorkerPanics,
    /// The panic of [`Fate::TheNextRenderPanics`].
    TheRenderPanics,
    /// Another `&'static str` message.
    AnotherStaticMessage,
    /// A named step of a scenario that did not happen.
    AStepThatDidNotHappen,
    /// A value that is not text.
    NotText,
}

const PAYLOADS: [Payload; 5] = [
    Payload::TheWorkerPanics,
    Payload::TheRenderPanics,
    Payload::AnotherStaticMessage,
    Payload::AStepThatDidNotHappen,
    Payload::NotText,
];

/// The step deadline of the scenario whose step does not happen, in
/// milliseconds.
const EXPIRING_STEP_MS: u64 = 100;

impl Payload {
    /// This payload; [`Payload::AStepThatDidNotHappen`] as a run throws it
    /// whose step waits for an event that never comes.
    fn thrown(self) -> Box<dyn std::any::Any + Send> {
        match self {
            Self::TheWorkerPanics => Box::new(WORKER_PANIC),
            Self::TheRenderPanics => Box::new(RENDER_PANIC),
            Self::AnotherStaticMessage => Box::new("called `Option::unwrap()` on a `None` value"),
            Self::AStepThatDidNotHappen => std::panic::catch_unwind(|| {
                run_with_deadline_ms(EXPIRING_STEP_MS, || {
                    within("an event that never comes", std::future::pending::<()>())
                })
            })
            .expect_err("a step whose event never comes fails"),
            Self::NotText => Box::new(()),
        }
    }
}

/// How the panic of the System of a worker ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    /// It was taken for the fate of the worker.
    TakenForItsFate,
    /// It was resumed.
    Resumed,
}

/// How [`caught`], which runs the System of a worker in [`aftermath`], ends
/// a panic of that System under `fate`, whose panic it expects, for each of
/// [`PAYLOADS`].
fn endings(fate: Fate) -> [(Payload, Ending); 5] {
    PAYLOADS.map(|payload| {
        let thrown = payload.thrown();
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            caught::<()>(|| std::panic::resume_unwind(thrown), fate.panic())
        }));
        let ending = match ended {
            Ok(_) => Ending::TakenForItsFate,
            Err(_) => Ending::Resumed,
        };
        (payload, ending)
    })
}

/// Every payload of [`PAYLOADS`] resumed.
const RESUMED_WHATEVER_ITS_PAYLOAD: [(Payload, Ending); 5] = [
    (Payload::TheWorkerPanics, Ending::Resumed),
    (Payload::TheRenderPanics, Ending::Resumed),
    (Payload::AnotherStaticMessage, Ending::Resumed),
    (Payload::AStepThatDidNotHappen, Ending::Resumed),
    (Payload::NotText, Ending::Resumed),
];

/// The step of a worker that waits for the answer of the cache miss that
/// starts the generation of the page.
const FIRST_MISS_ANSWERED: &str = "the cache miss that starts the generation is answered";

/// The worker that starts the generation of the page, meets `fate` once the
/// generation stands as `standing` says, and returns what it observed when
/// its fate leaves it running. When its fate closes a scope, `holders` says
/// whether anything but the generation holds the static runtime then.
async fn owner(
    site: Site,
    fate: Fate,
    standing: Standing,
    holders: Holders,
    gate: Arc<Gate>,
    joiner: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
) -> Option<Aftermath> {
    let mut scope = (fate == Fate::ClosesItsScopeWhileRunning).then(crate::RequestScope::new);
    let mut nested = (fate == Fate::ClosesANestedScope).then(crate::RequestScope::new);
    let witness: Weak<dyn crate::request::ScopeBound> =
        Arc::downgrade(&site.witness) as Weak<ScopeWitness>;
    crate::request::bind_to_scope(crate::request::executor_scope().unwrap(), witness).unwrap();
    let app = app(site.clone()).await;
    SERVING.with(|serving| serving.set(true));
    let gone = {
        let (gone, gone_rx) = oneshot::channel();
        *gate.gone.lock().unwrap() = Some(gone);
        gone_rx
    };
    let started = (standing == Standing::RenderingForACaller).then(|| {
        let StoppedRender { started, release } = gate.stop.arm();
        *gate.releaser.lock().unwrap() = Some(release);
        started
    });
    let mut first = (standing != Standing::SubscribedAtStartup).then(|| miss(&app));
    let gone = match standing {
        Standing::IdleSubscribed => {
            let first = within(FIRST_MISS_ANSWERED, first.take().unwrap())
                .await
                .unwrap();
            assert_eq!(first.status, StatusCode::OK, "the page is published");
            None
        }
        Standing::SubscribedAtStartup => {
            let generator = site.generator.lock().unwrap().take().unwrap();
            let report = within(
                "try_generate publishes the page",
                generator.try_generate(&options(&site)),
            )
            .await
            .unwrap();
            assert_eq!(report.completed, 1, "the page is published");
            None
        }
        Standing::AwaitingSlotForRefresh => {
            let first = within(FIRST_MISS_ANSWERED, first.take().unwrap())
                .await
                .unwrap();
            assert_eq!(first.status, StatusCode::OK, "the page is published");
            *site.held_slot.lock().unwrap() = Some(site.policy.render().unwrap());
            site.streams.fire();
            site.until(
                "the refresh of the page waits for the render slot",
                work::Works::awaiting_slot,
            )
            .await;
            None
        }
        Standing::RenderingForACaller => {
            within(
                "the render of the page starts",
                started.expect("a rendering page has an armed stop"),
            )
            .await
            .unwrap();
            let (go, admitted) = joiner.expect("a rendering page has a joiner");
            let _ = go.send(());
            within("a cache miss on another worker joins the render", admitted)
                .await
                .unwrap();
            Some(gone)
        }
    };
    match fate {
        Fate::ReturnsNormally => None,
        Fate::Panics => {
            // Unwinds without the panic hook, so that the output of a run
            // shows only the panics a specification does not expect.
            std::panic::resume_unwind(Box::new(WORKER_PANIC))
        }
        Fate::ItsGenerationTaskPanics | Fate::TheNextRenderPanics => {
            let _armed = (fate == Fate::ItsGenerationTaskPanics).then(|| {
                crate::checkpoint::arm_async(
                    crate::checkpoint::AsyncStep::RenderReturned,
                    crate::checkpoint::Key::path(&site.root),
                    // Unwinds without the panic hook, while the result of the
                    // render is held: a panic in the task outside the
                    // reactive scopes of the application.
                    crate::checkpoint::AsyncAction::Run(Box::new(|| {
                        std::panic::resume_unwind(Box::new(GENERATION_TASK_PANIC))
                    })),
                )
            });
            if fate == Fate::TheNextRenderPanics {
                gate.panics.store(true, Ordering::SeqCst);
            }
            match standing {
                Standing::IdleSubscribed | Standing::SubscribedAtStartup => site.streams.fire(),
                Standing::AwaitingSlotForRefresh => drop(site.held_slot.lock().unwrap().take()),
                Standing::RenderingForACaller => {
                    if let Some(release) = gate.releaser.lock().unwrap().take() {
                        let _ = release.send(());
                    }
                }
            }
            let _ = within_deadline(async {
                if fate == Fate::ItsGenerationTaskPanics {
                    site.until("the generation of the page ends", work::Works::ended)
                        .await;
                } else {
                    site.until("the generation of the page reports a failure", |_| {
                        !site.reports().is_empty()
                    })
                    .await;
                }
                if let Some(first) = first.take() {
                    let _ = first.await;
                }
            })
            .await;
            None
        }
        Fate::ClosesItsScopeWhileRunning | Fate::ClosesANestedScope => {
            if holders == Holders::Released {
                drop(app);
                site.release_the_listing();
            }
            drop(scope.take());
            drop(nested.take());
            let generations = site.generations();
            if let Some(release) = gate.releaser.lock().unwrap().take() {
                let _ = release.send(());
            }
            // When a caller awaits the render, the rest of the aftermath
            // waits until the render is gone and that caller answered;
            // otherwise it is what the close left before this worker yields
            // to its runtime.
            if let Some(gone) = gone {
                let _ = within_deadline(async {
                    let _ = gone.await;
                    if let Some(first) = first.take() {
                        let _ = first.await;
                    }
                })
                .await;
            }
            Some(Aftermath {
                generations,
                ..site.aftermath()
            })
        }
    }
}

/// The worker whose cache miss joins the render of the owner: once the owner
/// says the render runs, it misses and says when it was admitted. It reports
/// the answer of its miss and, once the aftermath of the owner is observed,
/// its next miss with the file of the page read right before and after it.
async fn joiner(
    site: Site,
    go: oneshot::Receiver<()>,
    admitted: oneshot::Sender<()>,
    observed: oneshot::Receiver<()>,
) -> (Option<StatusCode>, Option<Miss>) {
    let app = app(site.clone()).await;
    within("the owner says that the render runs", go)
        .await
        .unwrap();
    let joined = miss(&app);
    site.until("the cache miss joins the render", |works| {
        works.a_work_holds(2)
    })
    .await;
    let _ = admitted.send(());
    let answer = within_deadline(joined)
        .await
        .map(|answer| answer.unwrap().status);
    within("the aftermath of the owner is observed", observed)
        .await
        .unwrap();
    let file = || {
        std::fs::read(site.root.join("pages/held.html"))
            .ok()
            .map(|bytes| Body::of(&bytes))
    };
    let next = match answer {
        Some(_) => {
            let file_before = file();
            within_deadline(miss(&app))
                .await
                .map(Result::unwrap)
                .map(|answer| Miss {
                    file_before,
                    answer,
                    file: file(),
                })
        }
        None => None,
    };
    (answer, next)
}

#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of the Systems of the joiner, the owner and the visitor, each on a thread of its own"
)]
fn aftermath(fate: Fate, standing: Standing, holders: Holders) -> Aftermath {
    fn worker_system(fate: Fate) -> ntex::rt::SystemRunner {
        if fate == Fate::ClosesItsScopeWhileRunning {
            system("owner", identity, ntex::rt::DefaultRuntime)
        } else {
            system(
                "owner",
                identity,
                crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
            )
        }
    }

    let gate = Arc::new(Gate::default());
    let site = Site::new(gate.clone());
    let joining = (standing == Standing::RenderingForACaller).then(|| {
        let (go, go_rx) = oneshot::channel();
        let (admitted, admitted_rx) = oneshot::channel();
        let (observed, observed_rx) = oneshot::channel();
        let site = site.clone();
        let thread = std::thread::spawn(move || {
            let runner = system(
                "joiner",
                identity,
                crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
            );
            crate::tests::support::runtime::block_on(runner, || {
                joiner(site, go_rx, admitted, observed_rx)
            })
        });
        (thread, observed, (go, admitted_rx))
    });
    let (joiner_thread, channels) = match joining {
        Some((thread, observed, channels)) => (Some((thread, observed)), Some(channels)),
        None => (None, None),
    };
    // On the thread of the worker, before the thread exits: the aftermath
    // that `owner` observed inside the System, or, when it observed none,
    // what the generation holds once the System returned or panicked.
    let owner_thread = {
        let site = site.clone();
        std::thread::spawn(move || {
            let observed = caught(
                || {
                    crate::tests::support::runtime::block_on(worker_system(fate), || {
                        owner(site.clone(), fate, standing, holders, gate, channels)
                    })
                },
                fate.panic(),
            );
            (observed, site.held())
        })
    };
    let (observed, held) = joined(owner_thread);
    let mut aftermath = observed.unwrap_or_else(|| Aftermath {
        held,
        ..site.aftermath()
    });
    if let Some((thread, observed)) = joiner_thread {
        let _ = observed.send(());
        let (answer, next) = joined(thread);
        aftermath.joiner = answer;
        aftermath.next_miss = next;
    }
    if standing != Standing::RenderingForACaller && holders == Holders::Kept {
        let visitor = site.clone();
        aftermath.next_request = joined(std::thread::spawn(move || {
            let runner = system(
                "visitor",
                identity,
                crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
            );
            crate::tests::support::runtime::block_on(runner, || async move {
                let app = app(visitor).await;
                within_deadline(miss(&app)).await.map(Result::unwrap)
            })
        }));
        aftermath.subscriptions_after_the_next_request =
            site.streams.created.load(Ordering::SeqCst);
    }
    aftermath
}

/// The capacity of the policy of the page that other work holds while the
/// page is missed: nothing, or every unit of the pool of
/// [`StaticRoutePolicy::work_pools`] that has this resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsedUp {
    Nothing,
    Pool(&'static str),
}

impl UsedUp {
    /// Takes every unit of the pool `self` names from `policy` and holds them
    /// until the result is dropped.
    fn hold(self, policy: &StaticRoutePolicy) -> Vec<policy::Permit> {
        let Self::Pool(resource) = self else {
            return Vec::new();
        };
        let (_, pool) = policy
            .work_pools()
            .into_iter()
            .find(|(name, _)| *name == resource)
            .expect("the policy has the pool");
        let held = (0..16)
            .map_while(|_| pool.acquire_one().ok())
            .collect::<Vec<_>>();
        assert!(
            pool.acquire_one().is_err(),
            "these specifications use up the work pools that `Site::new` bounds; \
             bound the pool of {resource} there"
        );
        held
    }
}

/// Three cache misses of a page on a thread without a System and without a
/// request scope, at the point that cache misses and the pages of
/// `try_generate` share. A child process of the leaf runs them for each
/// field and observes that part of them, as `Debug` writes it; `Err` with why
/// the child did not exit with status 0.
#[derive(Debug)]
struct Unowned {
    /// What each miss received.
    answers: Result<String, String>,
    /// The generations the runtime started for them.
    started: Result<String, String>,
    /// The diagnostic lines of the runtime.
    reports: Result<String, String>,
}

/// A part of what the misses of [`Unowned`] give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Answers,
    Started,
    Reports,
}

const PARTS: [Part; 3] = [Part::Answers, Part::Started, Part::Reports];

/// The case of the child that observes `part` of the misses while
/// `used_up` holds.
fn unowned_case(used_up: UsedUp, part: Part) -> String {
    format!("{part:?} while {used_up:?}")
}

/// [`Unowned`] for each pool of [`StaticRoutePolicy::work_pools`], observed
/// while every unit of that pool is held, with the resource of the pool.
#[derive(Debug, Default)]
struct UnownedPerPool {
    /// What the misses received.
    answers: Vec<(&'static str, Result<String, String>)>,
    /// The generations the runtime started for the misses.
    started: Vec<(&'static str, Result<String, String>)>,
}

fn misses_without_a_scope_per_used_up_pool() -> UnownedPerPool {
    let resources = Site::new(Arc::new(Gate::default()))
        .policy
        .work_pools()
        .into_iter()
        .map(|(resource, _)| resource)
        .collect::<Vec<_>>();
    let mut per_pool = UnownedPerPool::default();
    for resource in resources {
        let unowned = misses_without_a_scope(UsedUp::Pool(resource));
        per_pool.answers.push((resource, unowned.answers));
        per_pool.started.push((resource, unowned.started));
    }
    per_pool
}

/// The observation of the misses under each pool is `due`.
fn observed_as(
    due: &'static str,
) -> impl Fn(&(&'static str, Result<String, String>)) -> AssertionResult {
    move |(resource, seen)| {
        equal(Ok::<String, String>(due.to_owned()))(seen).map_err(|error| {
            AssertionError::new(vec![format!(
                "the pool of {resource}: {}",
                error.message.join(" ")
            )])
        })
    }
}

/// The three refusals of [`Unowned::answers`], as `Debug` writes them.
const THREE_MISSING_SCOPE_REFUSALS: &str =
    "[Err(Request(MissingScope)), Err(Request(MissingScope)), Err(Request(MissingScope))]";

fn misses_without_a_scope(used_up: UsedUp) -> Unowned {
    use crate::tests::support::process;
    process::play(|case| {
        crate::entry::process();
        let site = Site::new(Arc::new(Gate::default()));
        let (used_up, part) = std::iter::once(UsedUp::Nothing)
            .chain(
                site.policy
                    .work_pools()
                    .into_iter()
                    .map(|(resource, _)| UsedUp::Pool(resource)),
            )
            .flat_map(|used_up| PARTS.map(|part| (used_up, part)))
            .find(|&(used_up, part)| unowned_case(used_up, part) == case)
            .expect("the case names a part and nothing or a pool of the policy");
        let routes = site.routes();
        let runtime = routes[0].runtime.clone();
        let regenerate = routes[0].regenerate.clone();
        assert_eq!(
            regenerate.len(),
            1,
            "the page declares one regeneration stream"
        );
        let held = used_up.hold(&site.policy);
        // Without a System, the timer of `within` does not run: the misses
        // are awaited on an executor that is not ntex.
        let answers = futures::executor::block_on({
            let runtime = runtime.clone();
            let site = site.clone();
            async move {
                let mut answers = Vec::new();
                for _ in 0..3 {
                    let app_fn = site.app_fn.clone();
                    let answer = render_case(&site.root, PAGE, move || app_fn())
                        .regenerate(regenerate.clone())
                        .on(&runtime)
                        .await;
                    answers.push(answer.map(drop).map_err(|failure| failure.error));
                }
                answers
            }
        });
        drop(held);
        match part {
            Part::Answers => process::observed(answers),
            Part::Started => process::observed(runtime.works_started()),
            Part::Reports => process::observed(site.reports()),
        }
    });
    let part = |part| {
        process::answered(&process::this_test(), &unowned_case(used_up, part))
            .map(|report| report.observation)
    };
    Unowned {
        answers: part(Part::Answers),
        started: part(Part::Started),
        reports: part(Part::Reports),
    }
}

/// The line of a worker that panicked while it ran the generation of the
/// page.
const WORKER_PANICKED: &str =
    "static generations ended with the request scope that ran them, which a panic closed: 1";

/// The line of a request scope that closed while a cache miss on another
/// worker waited for the generation of the page.
const AWAITED_GENERATION_ENDED: &str =
    "static generations ended with the request scope that ran them while callers waited: 1";

/// The line of a generation whose task panicked.
const GENERATION_TASK_PANICKED: &str = "static generation of /pages/held ended before it completed";

/// The line of a render of the page whose view panicked.
const RENDER_FAILED: &str = "static generation of /pages/held failed: application code panicked while rendering /pages/held";

/// The request scopes open on the thread of the worker, besides the one that
/// owns the generation of the page, when a render of the page is first
/// polled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scopes {
    /// None.
    OnlyItsOwner,
    /// A scope opened after it, which stays open through the render.
    ANestedScopeThatStaysOpen,
    /// A scope opened after it, which closes while the render waits.
    ANestedScopeThatClosesDuringTheRender,
}

/// Which render of the page the specification holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Render {
    /// The first render, for the cache miss that started the generation; the
    /// nested scope, if any, was opened before that miss.
    TheFirst,
    /// The render that an event of the regeneration stream starts once the
    /// first one published the page; the nested scope, if any, was opened
    /// after the first render.
    ARegeneration,
}

/// Which of the request scopes of the worker a request is registered in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    TheOneThatOwnsTheGeneration,
    TheNestedOne,
    Another,
}

/// What the render held by the gate read of its request once released,
/// while the request scope that owns the generation was open.
#[derive(Debug, PartialEq)]
struct RenderRequest {
    /// The scope the request is registered in; `None` when the render read
    /// no request.
    scope: Option<Scope>,
    /// The path that `Request::with` read; `None` when the render read no
    /// request.
    path: Option<Result<String, RequestAccessError>>,
}

/// One worker, under a `RequestScope` opened by hand that owns the
/// generation of the page, holds the render that `render` names at the gate
/// with `scopes` open, closes the nested scope there when `scopes` says so,
/// and then releases the render.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is a System, not built for testing, under a scope that the fixture opens by hand"
)]
fn render_request(scopes: Scopes, render: Render) -> RenderRequest {
    crate::entry::process();
    let gate = Arc::new(Gate::default());
    let runner = system("owner", identity, ntex::rt::DefaultRuntime);
    crate::tests::support::runtime::block_on(runner, move || {
        let site = Site::new(gate.clone());
        let routes = site.routes();
        let runtime = routes[0].runtime.clone();
        let regenerate = routes[0].regenerate.clone();
        async move {
            let owner = crate::RequestScope::new();
            let miss = || {
                let runtime = runtime.clone();
                let site = site.clone();
                let regenerate = regenerate.clone();
                ntex::rt::spawn(async move {
                    let app_fn = site.app_fn.clone();
                    render_case(&site.root, PAGE, move || app_fn())
                        .regenerate(regenerate)
                        .on(&runtime)
                        .await
                        .map(drop)
                })
            };
            if render == Render::ARegeneration {
                let first = within_deadline(miss()).await.map(Result::unwrap);
                assert!(matches!(first, Some(Ok(()))), "the page is published");
            }
            let mut nested = (scopes != Scopes::OnlyItsOwner).then(crate::RequestScope::new);
            let StoppedRender { started, release } = gate.stop.arm();
            let gone = {
                let (gone, gone_rx) = oneshot::channel();
                *gate.gone.lock().unwrap() = Some(gone);
                gone_rx
            };
            let held = match render {
                Render::TheFirst => Some(miss()),
                Render::ARegeneration => {
                    site.streams.fire();
                    None
                }
            };
            let _ = within_deadline(started).await;
            let nested_id = nested.as_ref().map(crate::RequestScope::id);
            if scopes == Scopes::ANestedScopeThatClosesDuringTheRender {
                drop(nested.take());
            }
            let _ = release.send(());
            let _ = within_deadline(async {
                let _ = gone.await;
                if let Some(held) = held {
                    let _ = held.await;
                }
            })
            .await;
            let read = gate.read.lock().unwrap().take();
            drop(nested);
            let owner_id = owner.id();
            drop(owner);
            RenderRequest {
                scope: read.as_ref().map(|read| {
                    if read.scope == owner_id {
                        Scope::TheOneThatOwnsTheGeneration
                    } else if Some(read.scope) == nested_id {
                        Scope::TheNestedOne
                    } else {
                        Scope::Another
                    }
                }),
                path: read.map(|read| read.path),
            }
        }
    })
}

/// Where the generation of the page stands when the thread that owns it
/// ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Its render waits at the gate.
    Rendering,
    /// Its publication waits before it writes the page.
    AwaitingTheWrite,
    /// Its publication wrote the metadata of the page and waits before it
    /// puts the HTML in place.
    Publishing,
    /// It published the page and waits for an event of its regeneration
    /// stream.
    Subscribed,
}

/// Who waits for the generation of the page when the thread that owns it
/// ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    Nobody,
    /// The cache miss that started it, on that thread.
    ItsThread,
    /// That cache miss, and a cache miss on another thread that joined it.
    ItsThreadAndAnother,
    /// Nobody: the cache miss on another thread joined it, then it and the
    /// cache miss that started it left while the thread ran.
    NobodySinceBothLeft,
}

/// Each [`Stage`] with each [`Waiting`] that it has: a render or a
/// publication runs for the cache miss that started it, a publication goes
/// on once its callers left, and a subscribed generation is waited for by
/// nobody.
const STANDS: [(Stage, Waiting); 9] = [
    (Stage::Rendering, Waiting::ItsThread),
    (Stage::Rendering, Waiting::ItsThreadAndAnother),
    (Stage::AwaitingTheWrite, Waiting::ItsThread),
    (Stage::AwaitingTheWrite, Waiting::ItsThreadAndAnother),
    (Stage::AwaitingTheWrite, Waiting::NobodySinceBothLeft),
    (Stage::Publishing, Waiting::ItsThread),
    (Stage::Publishing, Waiting::ItsThreadAndAnother),
    (Stage::Publishing, Waiting::NobodySinceBothLeft),
    (Stage::Subscribed, Waiting::Nobody),
];

/// The stored page of the site.
#[derive(Debug, PartialEq)]
enum Page {
    Absent,
    Readable,
    Unreadable(String),
}

/// What the generation of the page leaves once the thread that owns it
/// ended, the request scope of that thread closed and its publication, if
/// any, was let go.
#[derive(Debug, PartialEq)]
struct Remains {
    /// What the cache miss on another thread received, as `Debug` writes
    /// it; `None` without that miss or once it left.
    other: Option<String>,
    reports: Vec<String>,
    generations: Option<Generations>,
    /// The request scopes whose ended works are still to be reported.
    unreported_scopes: usize,
    held: Held,
    stream_units: u64,
    slot_free: bool,
    page: Page,
}

/// The answer of a cache miss on another thread that joins the generation,
/// as [`Remains::other`] holds it.
const LOST_TASK_ANSWER: &str = r#"Some(Err(Render("static render task ended before completion")))"#;

/// What [`remains_at`] gives: the runtime of the thread destroys the task of
/// the generation before the request scope of the thread closes, so the
/// generation ends as its task lost, under every opener of the scope. The
/// scope reports it as [`thread_end::closes_as_a_panic`] says, and otherwise
/// when a caller waited, also on that thread. A publication that the end
/// caught completes once it is let go.
fn due(end: ThreadEnd, stage: Stage, waiting: Waiting) -> Remains {
    let reports = if thread_end::closes_as_a_panic(end) {
        vec![WORKER_PANICKED.to_owned()]
    } else {
        match waiting {
            Waiting::Nobody | Waiting::NobodySinceBothLeft => Vec::new(),
            Waiting::ItsThread | Waiting::ItsThreadAndAnother => {
                vec![AWAITED_GENERATION_ENDED.to_owned()]
            }
        }
    };
    Remains {
        other: (waiting == Waiting::ItsThreadAndAnother).then(|| LOST_TASK_ANSWER.to_owned()),
        reports,
        generations: Some(NO_GENERATION),
        unreported_scopes: 0,
        held: NOTHING_HELD,
        stream_units: 0,
        slot_free: true,
        page: match stage {
            Stage::Rendering => Page::Absent,
            Stage::AwaitingTheWrite | Stage::Publishing | Stage::Subscribed => Page::Readable,
        },
    }
}

/// Sends on its channel when the request scope it is bound to closes.
struct SaysWhenItsScopeCloses(Mutex<std::sync::mpsc::Sender<()>>);

impl crate::request::ScopeBound for SaysWhenItsScopeCloses {
    fn scope_closed(
        &self,
        _: crate::request::ScopeId,
        _: crate::request::ScopeEnd,
        _: crate::request::Teardown,
    ) {
        let _ = self.0.lock().unwrap().send(());
    }
}

/// `call`, or `None` once `leaves` receives; a dropped sender of `leaves`
/// lets `call` go on.
async fn unless_it_leaves<T>(
    call: impl Future<Output = T>,
    leaves: oneshot::Receiver<()>,
) -> Option<T> {
    match futures::future::select(std::pin::pin!(call), leaves).await {
        futures::future::Either::Left((answer, _)) => Some(answer),
        futures::future::Either::Right((Ok(()), _)) => None,
        futures::future::Either::Right((Err(oneshot::Canceled), call)) => Some(call.await),
    }
}

/// A cache miss of the page, the render of the static runtime of `site`.
fn render_of(site: &Site) -> impl Future<Output = Result<(), StaticPolicyError>> + use<> {
    let routes = site.routes();
    let runtime = routes[0].runtime.clone();
    let app_fn = site.app_fn.clone();
    let case =
        render_case(&site.root, PAGE, move || app_fn()).regenerate(routes[0].regenerate.clone());
    async move {
        case.on(&runtime)
            .await
            .map(drop)
            .map_err(|failure| failure.error)
    }
}

/// [`remains_at`] with the render of the page holding `held_value` while it
/// waits at the gate.
#[allow(
    clippy::disallowed_methods,
    reason = "the subject is the end of the thread of a System that owns the generation, and a cache miss on a System of its own"
)]
fn remains_holding(
    opener: Opener,
    end: ThreadEnd,
    stage: Stage,
    waiting: Waiting,
    held_value: Option<PanicsAsItDrops>,
) -> Remains {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    crate::entry::process();
    let gate = Arc::new(Gate::default());
    *gate.held_value.lock().unwrap() = held_value;
    let site = Site::new(gate.clone());
    let file = site.root.join("pages/held.html");
    let started = (stage == Stage::Rendering).then(|| {
        let StoppedRender { started, release } = gate.stop.arm();
        *gate.releaser.lock().unwrap() = Some(release);
        started
    });
    let (reached, reached_rx) = oneshot::channel();
    let (committed, committed_rx) = std::sync::mpsc::channel::<()>();
    let step = match stage {
        Stage::AwaitingTheWrite => Some(BlockingStep::DigestStarting),
        Stage::Publishing => Some(BlockingStep::MetadataCommitted),
        Stage::Rendering | Stage::Subscribed => None,
    };
    // Dropping the gate of the publication on a way out releases it.
    let (publication, _held_step) = match step {
        Some(step) => {
            let (publication, held_at_step) = crate::tests::support::gate::gate();
            let held_step = arm_blocking(
                step,
                Key::Path(file.clone()),
                BlockingAction::Run(Box::new(move || {
                    let _ = reached.send(());
                    held_at_step.through_blocking();
                    Ok(())
                })),
            );
            (Some(publication), Some(held_step))
        }
        None => (None, None),
    };
    let _committed = (stage == Stage::AwaitingTheWrite).then(|| {
        arm_blocking(
            BlockingStep::MetadataCommitted,
            Key::Path(file.clone()),
            BlockingAction::Run(Box::new(move || {
                let _ = committed.send(());
                Ok(())
            })),
        )
    });
    let (closed, closed_rx) = std::sync::mpsc::channel();
    let other: Arc<Mutex<Option<std::thread::JoinHandle<Option<String>>>>> = Arc::default();
    let bind: thread_end::Bind = {
        let site = site.clone();
        let other = other.clone();
        Box::new(move || {
            let runtime = site.routes()[0].runtime.clone();
            let (first_leaves, leaves) = oneshot::channel();
            let first = ntex::rt::spawn(unless_it_leaves(render_of(&site), leaves));
            Box::pin(async move {
                match stage {
                    Stage::Rendering => within(
                        "the render of the page starts",
                        started.expect("a page held while rendering has an armed stop"),
                    )
                    .await
                    .unwrap(),
                    Stage::AwaitingTheWrite | Stage::Publishing => {
                        within("the publication of the page reaches its step", reached_rx)
                            .await
                            .unwrap();
                    }
                    Stage::Subscribed => {
                        let first = within(FIRST_MISS_ANSWERED, first).await.unwrap();
                        assert!(matches!(first, Some(Ok(()))), "the page is published");
                    }
                }
                let (other_leaves, leaves) = oneshot::channel();
                if matches!(
                    waiting,
                    Waiting::ItsThreadAndAnother | Waiting::NobodySinceBothLeft
                ) {
                    let visitor = site.clone();
                    *other.lock().unwrap() = Some(std::thread::spawn(move || {
                        let runner = system(
                            "visitor",
                            identity,
                            crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
                        );
                        crate::tests::support::runtime::block_on(runner, || async move {
                            unless_it_leaves(within_deadline(render_of(&visitor)), leaves)
                                .await
                                .map(|answer| format!("{answer:?}"))
                        })
                    }));
                    within(
                        "a cache miss on another thread joins the generation",
                        runtime.until_waiting_callers(2),
                    )
                    .await;
                }
                if waiting == Waiting::NobodySinceBothLeft {
                    let _ = other_leaves.send(());
                    within(
                        "the cache miss on another thread leaves",
                        runtime.until(|works| works.callers() == 1),
                    )
                    .await;
                    let _ = first_leaves.send(());
                    within(
                        "the task of the generation is polled after its callers left",
                        runtime.until(|works| works.a_deserted_work_is_polled()),
                    )
                    .await;
                }
                let says = Arc::new(SaysWhenItsScopeCloses(Mutex::new(closed)));
                let bound: Weak<dyn crate::request::ScopeBound> =
                    Arc::downgrade(&says) as Weak<SaysWhenItsScopeCloses>;
                crate::request::bind_to_scope(crate::request::executor_scope().unwrap(), bound)
                    .unwrap();
                std::mem::forget(says);
            })
        })
    };
    thread_end::on_a_thread(Box::new(move || {
        thread_end::ending_under(opener, end, bind);
    }));
    crate::tests::support::blocking::bounded("the request scope of the thread closes", move || {
        closed_rx.recv()
    })
    .expect("the thread binds to its request scope before it ends");
    let other = other.lock().unwrap().take().and_then(joined);
    if let Some(held) = publication {
        held.open();
    }
    if step.is_some() {
        if stage == Stage::AwaitingTheWrite {
            crate::tests::support::blocking::bounded(
                "the publication of the page commits its metadata",
                move || committed_rx.recv(),
            )
            .expect("the step of the committed metadata stays armed until it passes");
        }
        let policy = site.policy.clone();
        crate::tests::support::runtime::run(move || async move {
            drop(
                within(
                    "the publication of the page returns its render slot",
                    policy.wait_for_render(),
                )
                .await,
            );
        });
    }
    let page = if file.exists() {
        let directory = cap_std::fs::Dir::open_ambient_dir(
            file.parent().unwrap(),
            cap_std::ambient_authority(),
        )
        .unwrap();
        drop(super::publication_fixture::publication_lock(&directory).unwrap());
        match read_page(&site.root, &file) {
            Ok(_) => Page::Readable,
            Err(error) => Page::Unreadable(error.to_string()),
        }
    } else {
        Page::Absent
    };
    Remains {
        other,
        reports: site.reports(),
        generations: site.generations(),
        unreported_scopes: site
            .runtime
            .upgrade()
            .map_or(0, |runtime| runtime.unreported_scopes()),
        held: site.held(),
        stream_units: site.policy.units_in_use().1,
        slot_free: site.policy.render().is_ok(),
        page,
    }
}

/// What the generation of the page leaves when the thread of a System whose
/// request scope `opener` opens and which owns the generation ends as `end`
/// says while the generation stands at `stage` and `waiting` wait for it.
fn remains_at(opener: Opener, end: ThreadEnd, stage: Stage, waiting: Waiting) -> Remains {
    remains_holding(opener, end, stage, waiting, None)
}

/// The first end of a thread of `side` and the first stand of [`STANDS`] at
/// which [`remains_at`] for the scope that `opener` opens departs from
/// [`due`], with both; `None` when none departs.
fn departure_at_the_end_of_its_thread(opener: Opener, side: Side) -> Option<String> {
    for end in thread_end::ends_on(side) {
        for (stage, waiting) in STANDS {
            let seen = remains_at(opener, end, stage, waiting);
            let due = due(end, stage, waiting);
            if seen != due {
                return Some(format!(
                    "{end:?}, {stage:?}, {waiting:?}: {seen:?}, not {due:?}"
                ));
            }
        }
    }
    None
}

/// What the end of a thread does to a value of the application whose
/// destructor panics, held by the render that the thread runs: how often it
/// was destroyed, the lines of the static runtime, and the reports of its
/// panic.
type DestroyedValue = (usize, Vec<String>, Vec<crate::owner::Boundary>);

/// The first end of a thread of `side` at which the render that the thread
/// runs for a cache miss on it, in the request scope that the adapter
/// opens, holds a value whose destructor panics, and the value departs from
/// one destruction, the lines of [`due`] and one report at
/// [`crate::owner::Boundary::Destructor`], with what it did; `None` when
/// none departs. A panic that left the destructor while the thread unwinds
/// would abort the process.
fn departure_of_a_panicking_value(side: Side) -> Option<String> {
    for end in thread_end::ends_on(side) {
        let text = format!("a value of the render panics as its thread ends: {end:?}");
        let (dropped, destroyed) = std::sync::mpsc::channel();
        let remains = remains_holding(
            Opener::TheAdapter,
            end,
            Stage::Rendering,
            Waiting::ItsThread,
            Some(PanicsAsItDrops {
                dropped,
                text: text.clone(),
            }),
        );
        let seen: DestroyedValue = (
            destroyed.try_iter().count(),
            remains.reports,
            crate::owner::journal::reports_of(&text),
        );
        let due: DestroyedValue = (
            1,
            due(end, Stage::Rendering, Waiting::ItsThread).reports,
            vec![crate::owner::Boundary::Destructor],
        );
        if seen != due {
            return Some(format!("{end:?}: {seen:?}, not {due:?}"));
        }
    }
    None
}

lets_expect! {
    expect(render_request(scopes, render)) as the_request_of_a_static_render {
        let scopes = Scopes::OnlyItsOwner;
        let render = Render::TheFirst;

        when it_is_the_first_render {
            when only_the_scope_that_owns_the_generation_is_open {
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
            when a_nested_scope_stays_open {
                let scopes = Scopes::ANestedScopeThatStaysOpen;
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
            when a_nested_scope_closes_during_the_render {
                let scopes = Scopes::ANestedScopeThatClosesDuringTheRender;
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
        }
        when it_is_a_regeneration {
            let render = Render::ARegeneration;
            when only_the_scope_that_owns_the_generation_is_open {
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
            when a_nested_scope_stays_open {
                let scopes = Scopes::ANestedScopeThatStaysOpen;
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
            when a_nested_scope_closes_during_the_render {
                let scopes = Scopes::ANestedScopeThatClosesDuringTheRender;
                to is_registered_in_the_scope_that_owns_the_generation { have(scope) equal(Some(Scope::TheOneThatOwnsTheGeneration)) }
                to can_be_read_while_the_generation_is_open { have(path) equal(Some(Ok(PAGE.to_owned()))) }
            }
        }
    }

    expect(aftermath(fate, standing, holders)) as a_static_generation {
        let fate = Fate::ReturnsNormally;
        let standing = Standing::IdleSubscribed;
        let holders = Holders::Kept;

        when its_owner_returns_normally {
            when idle_subscribed {
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_stream_capacity { have(stream_units) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
            }
            when subscribed_at_startup {
                let standing = Standing::SubscribedAtStartup;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_stream_capacity { have(stream_units) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
            }
            when rendering_for_a_caller {
                let standing = Standing::RenderingForACaller;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_awaited_generations_ended { have(reports) equal(vec![AWAITED_GENERATION_ENDED.to_owned()]) }
                to answers_the_caller_on_another_worker_with_500 { have(joiner) equal(Some(StatusCode::INTERNAL_SERVER_ERROR)) }
                to lets_the_next_cache_miss_publish_the_page { have(next_miss) equal(Some(PUBLISHED)) }
                to returns_its_render_slot { have(slot_free) equal(true) }
            }
            when awaiting_a_slot_for_a_refresh {
                let standing = Standing::AwaitingSlotForRefresh;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to leaves_the_slot_reusable { have(slot_free) equal(true) }
            }
        }
        when its_owner_panics {
            let fate = Fate::Panics;
            when idle_subscribed {
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_generations_ended { have(reports) equal(vec![WORKER_PANICKED.to_owned()]) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_stream_capacity { have(stream_units) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
            }
            when subscribed_at_startup {
                let standing = Standing::SubscribedAtStartup;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_generations_ended { have(reports) equal(vec![WORKER_PANICKED.to_owned()]) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_stream_capacity { have(stream_units) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
            }
            when rendering_for_a_caller {
                let standing = Standing::RenderingForACaller;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_generations_ended { have(reports) equal(vec![WORKER_PANICKED.to_owned()]) }
                to answers_the_caller_on_another_worker_with_500 { have(joiner) equal(Some(StatusCode::INTERNAL_SERVER_ERROR)) }
                to lets_the_next_cache_miss_publish_the_page { have(next_miss) equal(Some(PUBLISHED)) }
            }
            when awaiting_a_slot_for_a_refresh {
                let standing = Standing::AwaitingSlotForRefresh;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_generations_ended { have(reports) equal(vec![WORKER_PANICKED.to_owned()]) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to leaves_the_slot_reusable { have(slot_free) equal(true) }
            }
        }
        when its_owner_closes_its_scope_while_running {
            let fate = Fate::ClosesItsScopeWhileRunning;
            when idle_subscribed {
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_stream_capacity { have(stream_units) equal(0) }
                to drops_its_regeneration_stream { have(live_streams) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
                when nothing_else_holds_its_static_runtime {
                    let holders = Holders::Released;
                    to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                    to returns_its_stream_capacity { have(stream_units) equal(0) }
                    to drops_its_regeneration_stream { have(live_streams) equal(0) }
                }
            }
            when subscribed_at_startup {
                let standing = Standing::SubscribedAtStartup;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to drops_its_regeneration_stream { have(live_streams) equal(0) }
                to serves_the_page_to_the_next_request { have(next_request) equal(Some(SERVED)) }
                to installs_no_regeneration_stream_for_the_next_request { have(subscriptions_after_the_next_request) equal(1) }
                when nothing_else_holds_its_static_runtime {
                    let holders = Holders::Released;
                    to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                    to returns_its_stream_capacity { have(stream_units) equal(0) }
                    to drops_its_regeneration_stream { have(live_streams) equal(0) }
                }
            }
            when rendering_for_a_caller {
                let standing = Standing::RenderingForACaller;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_once_how_many_awaited_generations_ended { have(reports) equal(vec![AWAITED_GENERATION_ENDED.to_owned()]) }
                to runs_no_more_of_the_render { have(render_resumed) equal(false) }
                to publishes_nothing { have(published) equal(false) }
                to installs_no_regeneration_stream { have(subscriptions) equal(0) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to returns_its_render_slot { have(slot_free) equal(true) }
                to answers_the_caller_on_another_worker_with_500 { have(joiner) equal(Some(StatusCode::INTERNAL_SERVER_ERROR)) }
                to lets_the_next_cache_miss_publish_the_page { have(next_miss) equal(Some(PUBLISHED)) }
            }
            when awaiting_a_slot_for_a_refresh {
                let standing = Standing::AwaitingSlotForRefresh;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
                to drops_its_regeneration_stream { have(live_streams) equal(0) }
                to leaves_the_slot_reusable { have(slot_free) equal(true) }
            }
        }
        when its_owner_closes_a_nested_scope {
            let fate = Fate::ClosesANestedScope;
            when idle_subscribed {
                to keeps_what_it_holds_for_the_application { have(held) equal(SUBSCRIBED_GENERATION) }
                to reports_nothing { have(reports) equal(Vec::<String>::new()) }
                to keeps_the_work_open { have(generations) equal(Some(Generations { open: 1, tasks: 1 })) }
            }
        }
        when its_generation_task_panics {
            let fate = Fate::ItsGenerationTaskPanics;
            when idle_subscribed {
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![GENERATION_TASK_PANICKED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![GENERATION_TASK_PANICKED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
            when subscribed_at_startup {
                let standing = Standing::SubscribedAtStartup;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![GENERATION_TASK_PANICKED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![GENERATION_TASK_PANICKED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
            when rendering_for_a_caller {
                let standing = Standing::RenderingForACaller;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![GENERATION_TASK_PANICKED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![GENERATION_TASK_PANICKED.to_owned()])) }
                to answers_the_caller_on_another_worker_with_500 { have(joiner) equal(Some(StatusCode::INTERNAL_SERVER_ERROR)) }
            }
            when awaiting_a_slot_for_a_refresh {
                let standing = Standing::AwaitingSlotForRefresh;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![GENERATION_TASK_PANICKED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![GENERATION_TASK_PANICKED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
        }
        when the_next_render_of_its_page_panics {
            let fate = Fate::TheNextRenderPanics;
            when idle_subscribed {
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![RENDER_FAILED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![RENDER_FAILED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
            when subscribed_at_startup {
                let standing = Standing::SubscribedAtStartup;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![RENDER_FAILED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![RENDER_FAILED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
            when rendering_for_a_caller {
                let standing = Standing::RenderingForACaller;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![RENDER_FAILED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![RENDER_FAILED.to_owned()])) }
                to answers_the_caller_on_another_worker_with_500 { have(joiner) equal(Some(StatusCode::INTERNAL_SERVER_ERROR)) }
            }
            when awaiting_a_slot_for_a_refresh {
                let standing = Standing::AwaitingSlotForRefresh;
                to keeps_nothing_of_the_application { have(held) equal(NOTHING_HELD) }
                to reports_the_path_once { have(reports) equal(vec![RENDER_FAILED.to_owned()]) }
                to reports_it_before_its_scope_closes { have(reports_when_its_scope_closed) equal(Some(vec![RENDER_FAILED.to_owned()])) }
                to leaves_no_open_work { have(generations) equal(Some(NO_GENERATION)) }
            }
        }
    }

    // Each leaf walks the five ends of its kind of thread and the stands of
    // the generation, and names the first cell that departs from `due`.
    expect(departure_at_the_end_of_its_thread(opener, side)) as a_static_generation_at_each_end_of_the_thread_that_owns_it {
        let opener = Opener::TheAdapter;
        let side = Side::TheSystem;
        to ends_as_its_task_lost_and_is_reported_alike_on_each_runtime { equal(None) }
        when it_is_on_a_worker {
            let side = Side::AWorker;
            to ends_as_its_task_lost_and_is_reported_alike_on_each_runtime { equal(None) }
        }
        when its_scope_is_the_scope_of_request_runtime {
            let opener = Opener::RequestRuntime;
            to ends_as_its_task_lost_and_is_reported_alike_on_each_runtime { equal(None) }
            when it_is_on_a_worker {
                let side = Side::AWorker;
                to ends_as_its_task_lost_and_is_reported_alike_on_each_runtime { equal(None) }
            }
        }
    }

    expect(departure_of_a_panicking_value(side)) as a_value_of_a_render_whose_destructor_panics_as_the_thread_of_the_render_ends {
        let side = Side::TheSystem;
        to is_destroyed_once_and_its_panic_reported_once { equal(None) }
        when it_is_on_a_worker {
            let side = Side::AWorker;
            to is_destroyed_once_and_its_panic_reported_once { equal(None) }
        }
    }

    expect(endings(fate)) as a_panic_of_the_worker_that_starts_the_generation {
        when its_fate_returns_normally {
            let fate = Fate::ReturnsNormally;
            to is_resumed_whatever_its_payload { equal(RESUMED_WHATEVER_ITS_PAYLOAD) }
        }
        when its_fate_panics {
            let fate = Fate::Panics;
            to is_taken_for_its_fate_only_with_the_payload_of_the_worker {
                equal([
                    (Payload::TheWorkerPanics, Ending::TakenForItsFate),
                    (Payload::TheRenderPanics, Ending::Resumed),
                    (Payload::AnotherStaticMessage, Ending::Resumed),
                    (Payload::AStepThatDidNotHappen, Ending::Resumed),
                    (Payload::NotText, Ending::Resumed),
                ])
            }
        }
        when its_fate_closes_its_scope_while_running {
            let fate = Fate::ClosesItsScopeWhileRunning;
            to is_resumed_whatever_its_payload { equal(RESUMED_WHATEVER_ITS_PAYLOAD) }
        }
        when its_fate_closes_a_nested_scope {
            let fate = Fate::ClosesANestedScope;
            to is_resumed_whatever_its_payload { equal(RESUMED_WHATEVER_ITS_PAYLOAD) }
        }
        when its_fate_is_that_its_generation_task_panics {
            let fate = Fate::ItsGenerationTaskPanics;
            to is_resumed_whatever_its_payload { equal(RESUMED_WHATEVER_ITS_PAYLOAD) }
        }
        when its_fate_is_that_the_next_render_of_its_page_panics {
            let fate = Fate::TheNextRenderPanics;
            to is_resumed_whatever_its_payload { equal(RESUMED_WHATEVER_ITS_PAYLOAD) }
        }
    }

    expect(misses_without_a_scope(used_up)) as cache_misses_without_a_request_scope {
        let used_up = UsedUp::Nothing;

        to are_each_refused_for_the_missing_scope { have(answers) equal(Ok(THREE_MISSING_SCOPE_REFUSALS.to_owned())) }
        to start_no_generation { have(started) equal(Ok("0".to_owned())) }
        to adds_no_line_per_miss { have(reports) equal(Ok("[]".to_owned())) }
    }

    expect(misses_without_a_scope_per_used_up_pool()) as cache_misses_without_a_request_scope_while_a_work_pool_is_used_up {
        to are_each_refused_for_the_missing_scope { have(mut answers.iter()) all(observed_as(THREE_MISSING_SCOPE_REFUSALS)) }
        to start_no_generation { have(mut started.iter()) all(observed_as("0")) }
    }
}

/// What is done with the render of [`a_render_whose_scope_closes`] once
/// its request scope closed.
#[derive(Clone, Copy)]
enum AfterTheClose {
    /// It is dropped.
    Dropped,
    /// It is polled.
    Polled,
}

/// The runs of an `on_cleanup` hook that the `additional_context` callback
/// of the render of a page registers, counted once the request scope that
/// owns the render closed while the render waited for a `Suspend` that never
/// resolves; and, when `after` polls the render then, the error of its
/// failure, or `None` while it waits.
fn a_render_whose_scope_closes(after: AfterTheClose) -> (usize, Option<StaticPolicyError>) {
    crate::tests::support::runtime::run(move || async move {
        // The precondition of the render, as `entry::process` says.
        crate::entry::process();
        let scope = crate::RequestScope::new();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = runs.clone();
        let mut render = Box::pin(StaticRouteGenerator::render_route(
            RoutePath::canonical(PAGE).unwrap(),
            scope.id(),
            || {
                view! {
                    <Suspense fallback=|| "loading">
                        {Suspend::new(std::future::pending::<&'static str>())}
                    </Suspense>
                }
            },
            crate::environment::AppContext::new(move || {
                let counted = counted.clone();
                on_cleanup(move || {
                    counted.fetch_add(1, Ordering::SeqCst);
                });
            }),
        ));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(
            render.as_mut().poll(&mut cx).is_pending(),
            "the render waits for its Suspend"
        );
        drop(scope);
        let at_close = runs.load(Ordering::SeqCst);
        let next = match after {
            AfterTheClose::Dropped => None,
            AfterTheClose::Polled => match render.as_mut().poll(&mut cx) {
                Poll::Ready(Err(failure)) => Some(failure.error),
                Poll::Ready(Ok(_)) => panic!("the page of the fixture waits for its Suspend"),
                Poll::Pending => None,
            },
        };
        (at_close, next)
    })
}

lets_expect! {
    expect(a_render_whose_scope_closes(after)) as the_render_of_a_page_whose_request_scope_closes {
        let after = AfterTheClose::Dropped;
        to runs_its_hooks_at_the_close { match_pattern!((1, None)) }
        when it_is_polled_after_the_close {
            let after = AfterTheClose::Polled;
            to fails_as_the_close_of_its_request_scope {
                match_pattern!((1, Some(StaticPolicyError::Request(RequestAccessError::Closed))))
            }
        }
    }

    expect(errors_of_each_stop()) as the_error_of_static_work_whose_life_stopped {
        to is_the_close_of_the_request_scope_for_its_close_and_a_render_failure_for_a_panic {
            equal(vec![
                (Stopped::Panicked, vec![
                    r#"Render("application code panicked while rendering /pages/held")"#.to_owned(),
                    r#"Render("try_generate did not wait for the generation of /pages/held: application code panicked in a reactive scope of its calls into the application")"#.to_owned(),
                    r#"Render("the paths of the route were not resolved: application code panicked in a reactive scope of the calls of try_generate into the application")"#.to_owned(),
                ]),
                (Stopped::ScopeClosed, vec![
                    "Request(Closed)".to_owned(),
                    "Request(Closed)".to_owned(),
                    "Request(Closed)".to_owned(),
                ]),
            ])
        }
    }
}

/// Each cause that stops a life. The match has no default arm, so that a new
/// cause does not compile until it is here.
fn stops() -> Vec<Stopped> {
    [Stopped::Panicked, Stopped::ScopeClosed]
        .into_iter()
        .inspect(|cause| match cause {
            Stopped::Panicked | Stopped::ScopeClosed => {}
        })
        .collect()
}

/// For each of [`stops`], the errors, as `Debug` writes them, of a render of
/// [`PAGE`], of its generation by `try_generate` and of the paths of a route
/// that the stop ends.
fn errors_of_each_stop() -> Vec<(Stopped, Vec<String>)> {
    stops()
        .into_iter()
        .map(|cause| {
            let route = RoutePath::canonical(PAGE).unwrap();
            let errors = [
                render_stopped(&route, cause).error,
                generation_stopped(PAGE, cause),
                paths_stopped(cause),
            ];
            (
                cause,
                errors.iter().map(|error| format!("{error:?}")).collect(),
            )
        })
        .collect()
}
