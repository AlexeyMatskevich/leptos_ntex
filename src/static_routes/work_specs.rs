use super::render_fixture::{
    RenderStop, StoppedRender, render_case, stopped_render, until_stopped,
};
use super::report_specs::AtRead;
use super::*;
use crate::{LeptosRoutes, tests::support};
use futures::{
    Future, Stream,
    channel::{mpsc, oneshot},
};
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
    pin::Pin,
    sync::atomic::AtomicUsize,
    task::{Context, Poll},
};
use support::runtime::run;

fn options(root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_work_policy")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

#[derive(Default)]
struct Signals {
    created: AtomicUsize,
    active: AtomicUsize,
    senders: Mutex<Vec<mpsc::UnboundedSender<()>>>,
    dropped: Mutex<Option<oneshot::Sender<()>>>,
    /// Told when a stream is next polled and has no event, so that the
    /// generation that holds it waits for one.
    waiting: Mutex<Option<oneshot::Sender<()>>>,
    /// Told, when a stream is next dropped, the stream units of this policy
    /// in use.
    units_at_drop: Mutex<Option<(StaticRoutePolicy, oneshot::Sender<u64>)>>,
}
impl Signals {
    fn subscribe(self: &Arc<Self>) -> Subscription {
        let (sender, receiver) = mpsc::unbounded();
        self.senders.lock().unwrap().push(sender);
        self.created.fetch_add(1, Ordering::SeqCst);
        self.active.fetch_add(1, Ordering::SeqCst);
        Subscription {
            receiver,
            signals: self.clone(),
        }
    }
    fn close(&self) {
        self.senders.lock().unwrap().clear();
    }
}
struct Subscription {
    receiver: mpsc::UnboundedReceiver<()>,
    signals: Arc<Signals>,
}
impl Stream for Subscription {
    type Item = ();
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<()>> {
        let polled = Pin::new(&mut self.receiver).poll_next(cx);
        if polled.is_pending()
            && let Some(waiting) = self.signals.waiting.lock().unwrap().take()
        {
            let _ = waiting.send(());
        }
        polled
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some((policy, units)) = self.signals.units_at_drop.lock().unwrap().take() {
            let _ = units.send(policy.units_in_use().1);
        }
        self.signals.active.fetch_sub(1, Ordering::SeqCst);
        if let Some(sender) = self.signals.dropped.lock().unwrap().take() {
            let _ = sender.send(());
        }
    }
}
struct CloseSubscriptions(Arc<Signals>);
impl Drop for CloseSubscriptions {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn shell(
    renders: Arc<AtomicUsize>,
    signals: Arc<Signals>,
    subscribed: bool,
    large: bool,
) -> impl IntoView {
    let route = if subscribed {
        StaticRoute::new().regenerate(move |_| signals.subscribe())
    } else {
        StaticRoute::new()
    };
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/*tail") ssr=SsrMode::Static(route)
                view=move || {
                    renders.fetch_add(1, Ordering::SeqCst);
                    if large {
                        "x".repeat(8192)
                    } else {
                        let path = leptos_router::hooks::use_location().pathname.get_untracked();
                        format!("Rendered for [{path}]")
                    }
                }/>
        </Routes></Router>
    }
}
#[derive(Clone, Copy)]
enum RequestCase {
    Admitted,
    RenderFull,
    /// As `RenderFull`, with the policy bound after the handlers of the
    /// listings are registered and before the first request.
    RenderFullBoundAfterTheRegistration,
    WaiterFull,
    SubscriptionFull,
    Cached,
    StorageFull,
    /// The policy allows the entries that the root holds once the policy is
    /// installed, and no more.
    EntriesFull,
    Unbound,
    /// After the binding, the record of the root is removed and the policy
    /// is installed again with the same limits.
    Reinstalled,
    /// As `Reinstalled`, with other limits.
    ReinstalledWithOtherLimits,
    /// As `Reinstalled`, and then a directory with a policy of its own is
    /// moved into the root.
    ManagedInside,
}
/// The texts of the files of `/pages/one` and `/pages/two` that
/// [`RequestCase::Cached`] stores.
const CACHED: [&str; 2] = ["cached one", "cached two"];

/// The body of an answer of [`requests`].
#[derive(Debug, PartialEq, Eq)]
enum Content {
    Empty,
    /// A body that holds the page of [`shell`], which is not large, rendered
    /// for the path that it carries.
    TheRenderedPage(String),
    /// The text of [`CACHED`] that the body is.
    TheCachedPage(&'static str),
    Other(String),
}

impl Content {
    /// The content of the body `body`.
    fn of(body: &[u8]) -> Self {
        let text = String::from_utf8_lossy(body);
        if text.is_empty() {
            Self::Empty
        } else if let Some(cached) = CACHED.into_iter().find(|cached| *cached == text) {
            Self::TheCachedPage(cached)
        } else if let Some((path, _)) = text
            .split_once("Rendered for [")
            .and_then(|(_, rest)| rest.split_once(']'))
        {
            Self::TheRenderedPage(path.to_owned())
        } else {
            Self::Other(text.into_owned())
        }
    }
}

/// What two cache misses of a managed static route show.
#[derive(Debug, PartialEq)]
struct Misses {
    /// The status of the answer to each miss.
    statuses: Vec<StatusCode>,
    /// The body of the answer to each miss.
    bodies: Vec<Content>,
    /// What the file of each page holds once both misses are answered; `None`
    /// when it does not read as a regular file.
    files: Vec<Option<Content>>,
    /// How often the app rendered for the misses.
    renders: usize,
    /// Whether the asset that the site root held before is unchanged.
    asset_preserved: bool,
    /// How many regeneration streams were created.
    subscriptions: usize,
}

async fn requests(case: RequestCase) -> Misses {
    let root = crate::tests::support::root::TempRoot::new("static_policy_requests");
    let renders = Arc::new(AtomicUsize::new(0));
    let signals = Arc::new(Signals::default());
    let _close = CloseSubscriptions(signals.clone());
    fs::write(root.join("asset.txt"), "existing site asset").unwrap();
    if matches!(case, RequestCase::Cached) {
        fs::create_dir(root.join("pages")).unwrap();
        fs::write(root.join("pages/one.html"), CACHED[0]).unwrap();
        fs::write(root.join("pages/two.html"), CACHED[1]).unwrap();
    }
    let work = match case {
        RequestCase::RenderFull | RequestCase::RenderFullBoundAfterTheRegistration => {
            StaticWorkLimits::new().with_renders(0)
        }
        RequestCase::WaiterFull => StaticWorkLimits::new().with_waiters(0),
        RequestCase::SubscriptionFull => StaticWorkLimits::new().with_subscriptions(1),
        RequestCase::Cached => StaticWorkLimits::new()
            .with_renders(0)
            .with_waiters(0)
            .with_subscriptions(0),
        _ => StaticWorkLimits::new().with_renders(1).with_waiters(1),
    };
    let storage = match case {
        RequestCase::StorageFull => StaticStorageLimits::new().with_logical_file_bytes(1024),
        RequestCase::EntriesFull => StaticStorageLimits::new().with_namespace_entries(2),
        _ => StaticStorageLimits::new(),
    };
    let policy = StaticRoutePolicy::open(&*root, storage, work)
        .await
        .unwrap();
    let app_fn = {
        let renders = renders.clone();
        let signals = signals.clone();
        move || {
            shell(
                renders.clone(),
                signals.clone(),
                matches!(case, RequestCase::SubscriptionFull),
                matches!(case, RequestCase::StorageFull),
            )
        }
    };
    let mut routes = crate::generate_route_list(app_fn.clone());
    if matches!(case, RequestCase::SubscriptionFull) {
        let regeneration = routes[0].regenerate[0].clone();
        routes[0].regenerate.push(regeneration);
    }
    let late = matches!(case, RequestCase::RenderFullBoundAfterTheRegistration);
    if !late && !matches!(case, RequestCase::Unbound) {
        policy.configure_routes(&routes).unwrap();
    }
    renders.store(0, Ordering::SeqCst);
    let listed = routes.clone();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
            .leptos_routes(routes, app_fn),
    )
    .await;
    if late {
        policy.configure_routes(&listed).unwrap();
    }
    if matches!(
        case,
        RequestCase::Reinstalled
            | RequestCase::ReinstalledWithOtherLimits
            | RequestCase::ManagedInside
    ) {
        fs::remove_file(root.join(".leptos-static-policy.lock")).unwrap();
        let limits = if matches!(case, RequestCase::ReinstalledWithOtherLimits) {
            StaticStorageLimits::new().with_logical_file_bytes(1 << 20)
        } else {
            StaticStorageLimits::new()
        };
        StaticRoutePolicy::open(&*root, limits, StaticWorkLimits::new())
            .await
            .unwrap();
    }
    if matches!(case, RequestCase::ManagedInside) {
        let outside = crate::tests::support::root::TempRoot::new("static_policy_requests_managed");
        StaticRoutePolicy::open(
            outside.join("managed"),
            StaticStorageLimits::new(),
            StaticWorkLimits::new(),
        )
        .await
        .unwrap();
        fs::rename(outside.join("managed"), root.join("managed")).unwrap();
    }
    let mut statuses = Vec::new();
    let mut bodies = Vec::new();
    for path in ["/pages/one", "/pages/two"] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(path).to_request()).await;
        statuses.push(response.status());
        bodies.push(Content::of(&test::read_body(response).await));
    }
    let files = ["pages/one.html", "pages/two.html"]
        .map(|file| {
            fs::read(root.join(file))
                .ok()
                .map(|bytes| Content::of(&bytes))
        })
        .into();
    let preserved = fs::read_to_string(root.join("asset.txt")).unwrap() == "existing site asset";
    let created = signals.created.load(Ordering::SeqCst);
    signals.close();
    futures::future::poll_fn(|cx| {
        if signals.active.load(Ordering::SeqCst) == 0 {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    Misses {
        statuses,
        bodies,
        files,
        renders: renders.load(Ordering::SeqCst),
        asset_preserved: preserved,
        subscriptions: created,
    }
}

/// A cache miss of `/pages/one` under `StaticWorkLimits::with_renders(1)`
/// while the only render slot is held elsewhere. Whether the static work of
/// the miss waited for a render slot before the miss was answered, and the
/// status of the answer once the slot returns.
async fn miss_while_the_slot_is_held() -> (bool, StatusCode) {
    let root = crate::tests::support::root::TempRoot::new("static_policy_held_slot");
    let renders = Arc::new(AtomicUsize::new(0));
    let signals = Arc::new(Signals::default());
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_renders(1),
    )
    .await
    .unwrap();
    let app_fn = move || shell(renders.clone(), signals.clone(), false, false);
    let routes = crate::generate_route_list(app_fn.clone());
    policy.configure_routes(&routes).unwrap();
    let runtime = routes[0].runtime.clone();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
            .leptos_routes(routes, app_fn),
    )
    .await;
    let held = policy.render().unwrap();
    let mut call = Box::pin(test::call_service(
        &app,
        test::TestRequest::with_uri("/pages/one").to_request(),
    ));
    let (waited, answered) = match support::runtime::within(
        "the miss is answered or its work waits for the render slot",
        futures::future::select(
            call.as_mut(),
            std::pin::pin!(runtime.until(work::Works::awaiting_slot)),
        ),
    )
    .await
    {
        futures::future::Either::Left((response, _)) => (false, Some(response)),
        futures::future::Either::Right(_) => (true, None),
    };
    drop(held);
    let response = match answered {
        Some(response) => response,
        None => call.await,
    };
    (waited, response.status())
}

fn startup_shell(signals: Arc<Signals>, subscribed: bool, dynamic: bool) -> impl IntoView {
    let route = if subscribed {
        StaticRoute::new().regenerate(move |_| signals.subscribe())
    } else {
        StaticRoute::new()
    };
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/one") ssr=SsrMode::Static(route.clone()) view=|| "one"/>
            <LeptosRoute path=path!("/two") ssr=SsrMode::Static(route) view=|| "two"/>
            <LeptosRoute path=path!("/dynamic") ssr=if dynamic { SsrMode::Async } else { SsrMode::Static(StaticRoute::new()) } view=|| "dynamic"/>
        </Routes></Router>
    }
}
/// A route `/docs/:slug` whose prerendered values are `slugs`, in this order.
/// The page of the value `heavy` sets the field `x-pad` to 400000 bytes, so
/// that its metadata record is too large to publish.
fn docs_shell(slugs: &'static [&'static str]) -> impl IntoView {
    let route = StaticRoute::new().prerender_params(move || async move {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert(
            "slug",
            slugs.iter().map(|slug| (*slug).to_owned()).collect(),
        );
        params
    });
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/docs/:slug") ssr=SsrMode::Static(route) view=|| {
                let slug = leptos_router::hooks::use_params_map()
                    .with_untracked(|params| params.get("slug"));
                if slug.as_deref() == Some("heavy") {
                    expect_context::<ResponseOptions>().insert_header(
                        ntex::http::header::HeaderName::from_static("x-pad"),
                        ntex::http::header::HeaderValue::from_bytes(&vec![b'1'; 400_000]).unwrap(),
                    );
                }
                "doc"
            }/>
        </Routes></Router>
    }
}
#[derive(Clone, Copy)]
enum StartupCase {
    Admitted,
    Partial,
    Nonstatic,
    /// [`docs_shell`] with these values.
    Docs(&'static [&'static str]),
}
/// What `try_generate` returned: the completed pages, the paths of its
/// failures in their order, `None` when it returned `Ok`, and the errors of
/// those paths in the same order.
#[derive(Debug)]
struct Generated {
    completed: usize,
    failed: Option<Vec<String>>,
    errors: Vec<StaticPolicyError>,
}

/// `result`, a return of `try_generate`, as [`Generated`] holds it.
fn generated(result: Result<StaticGenerationReport, StaticGenerationError>) -> Generated {
    match result {
        Ok(report) => Generated {
            completed: report.completed,
            failed: None,
            errors: Vec::new(),
        },
        Err(error) => {
            let (failed, errors) = error.failures().iter().cloned().unzip();
            Generated {
                completed: error.completed(),
                failed: Some(failed),
                errors,
            }
        }
    }
}

/// How a startup generation of [`startup_shell`] or [`docs_shell`] ended.
#[derive(Debug)]
struct Startup {
    generated: Generated,
    /// The page files below the site root, as [`page_files`] lists them.
    pages: Vec<String>,
}

async fn startup(case: StartupCase) -> Startup {
    let root = crate::tests::support::root::TempRoot::new("static_policy_startup");
    let signals = Arc::new(Signals::default());
    let close = CloseSubscriptions(signals.clone());
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new()
            .with_renders(1)
            .with_subscriptions(1)
            .with_waiters(1),
    )
    .await
    .unwrap();
    let app_fn = {
        let signals = signals.clone();
        move || match case {
            StartupCase::Docs(slugs) => docs_shell(slugs).into_any(),
            _ => startup_shell(
                signals.clone(),
                matches!(case, StartupCase::Partial),
                !matches!(case, StartupCase::Admitted),
            )
            .into_any(),
        }
    };
    let (_, generator) = crate::generate_route_list_with_ssg(app_fn);
    policy.configure_generator(&generator).unwrap();
    let generated = generated(generator.try_generate(&options(&root)).await);
    let pages = page_files(&root);
    if signals.active.load(Ordering::SeqCst) != 0 {
        let (sender, receiver) = oneshot::channel();
        *signals.dropped.lock().unwrap() = Some(sender);
        drop(close);
        receiver.await.unwrap();
    }
    Startup { generated, pages }
}

/// One of the two paths that declare a stream is refused, and the page of
/// the other path is the only page.
fn refuse_one_of_the_two_paths_that_declare_a_stream(seen: &Startup) -> AssertionResult {
    let either = [("/two", "one.html"), ("/one", "two.html")]
        .map(|(refused, page)| (Some(vec![refused.to_owned()]), vec![page.to_owned()]));
    let seen = (seen.generated.failed.clone(), seen.pages.clone());
    if either.contains(&seen) {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected one of {either:?}, got {seen:?}"
        )]))
    }
}

/// Where the pages of [`slugs_shell`] lie below the site root.
#[derive(Clone, Copy, Debug)]
enum SlugsIn {
    /// `alpha.html`, `beta.html` and `gamma.html` in the site root.
    TheRoot,
    /// The same files in the directory `docs` of the site root.
    ADirectory,
}

/// Whether a policy is bound to the generator.
#[derive(Clone, Copy, Debug)]
enum Bound {
    /// No policy: the pages start together.
    Nothing,
    /// A policy: the pages start one after another, each after the
    /// publication of the page before it.
    APolicy,
}

/// How [`slugs_shell`] declares its pages.
#[derive(Clone, Copy, Debug)]
enum Declared {
    /// One route `/:slug`, or `/docs/:slug`, whose prerendered values are
    /// `alpha`, `beta` and `gamma`.
    OneRoute,
    /// The three routes `/alpha`, `/beta` and `/gamma`, or the same below
    /// `/docs`.
    ThreeRoutes,
}

/// The static routes of the pages `alpha`, `beta` and `gamma`, in `place`,
/// as `declared` says.
fn slugs_shell(place: SlugsIn, declared: Declared) -> impl IntoView {
    let route = StaticRoute::new().prerender_params(|| async {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert(
            "slug",
            ["alpha", "beta", "gamma"].map(str::to_owned).to_vec(),
        );
        params
    });
    let page = || SsrMode::Static(StaticRoute::new());
    match (place, declared) {
        (SlugsIn::TheRoot, Declared::OneRoute) => view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/:slug") ssr=SsrMode::Static(route) view=|| "slug"/>
            </Routes></Router>
        }
        .into_any(),
        (SlugsIn::ADirectory, Declared::OneRoute) => view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/docs/:slug") ssr=SsrMode::Static(route) view=|| "slug"/>
            </Routes></Router>
        }
        .into_any(),
        (SlugsIn::TheRoot, Declared::ThreeRoutes) => view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/alpha") ssr=page() view=|| "alpha"/>
                <LeptosRoute path=path!("/beta") ssr=page() view=|| "beta"/>
                <LeptosRoute path=path!("/gamma") ssr=page() view=|| "gamma"/>
            </Routes></Router>
        }
        .into_any(),
        (SlugsIn::ADirectory, Declared::ThreeRoutes) => view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/docs/alpha") ssr=page() view=|| "alpha"/>
                <LeptosRoute path=path!("/docs/beta") ssr=page() view=|| "beta"/>
                <LeptosRoute path=path!("/docs/gamma") ssr=page() view=|| "gamma"/>
            </Routes></Router>
        }
        .into_any(),
    }
}

/// What a second `try_generate` of [`slugs_shell`] read, after a first one
/// stored its pages.
#[derive(Debug)]
struct SecondGeneration {
    completed: usize,
    /// The passes of [`Observed::DirectoryListed`] for the directory of the
    /// pages.
    listings: u64,
    /// The passes of [`Observed::DirectoryListed`] for the site root, for
    /// [`SlugsIn::ADirectory`].
    listings_above: Option<u64>,
}

async fn second_generation(place: SlugsIn, declared: Declared, bound: Bound) -> SecondGeneration {
    let root = crate::tests::support::root::TempRoot::with_name_rule(
        "static_generation_listings",
        crate::tests::support::root::NameRule::Exact,
    );
    let policy = match bound {
        Bound::Nothing => None,
        Bound::APolicy => Some(
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .unwrap(),
        ),
    };
    let generator = || {
        let (_, generator) =
            crate::generate_route_list_with_ssg(move || slugs_shell(place, declared));
        if let Some(policy) = &policy {
            policy.configure_generator(&generator).unwrap();
        }
        generator
    };
    let first = generated(generator().try_generate(&options(&root)).await);
    assert_eq!(first.completed, 3, "the first generation stores the pages");
    let dir = match place {
        SlugsIn::TheRoot => root.to_path_buf(),
        SlugsIn::ADirectory => root.join("docs"),
    };
    let watch = |dir: &Path| {
        let object = crate::platform::object(&fs::metadata(dir).unwrap()).unwrap();
        crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(object))
    };
    let listings = watch(&dir);
    let listings_above = matches!(place, SlugsIn::ADirectory).then(|| watch(&root));
    let completed = generated(generator().try_generate(&options(&root)).await).completed;
    SecondGeneration {
        completed,
        listings: listings.passes(),
        listings_above: listings_above
            .as_ref()
            .map(crate::checkpoint::Watch::passes),
    }
}

/// Holds the render of `/one` that follows the installation of its
/// regeneration stream until the specification releases it.
#[derive(Default)]
struct RefreshHold {
    /// What the next render of `/one` waits for; set as the regeneration
    /// stream of `/one` is installed.
    armed: Mutex<Option<oneshot::Receiver<()>>>,
    /// Releases that render when it is sent or dropped.
    release: Mutex<Option<oneshot::Sender<()>>>,
    /// Told when that render starts to wait.
    holding: Mutex<Option<oneshot::Sender<()>>>,
}
impl RefreshHold {
    fn arm(&self) {
        let (release, armed) = oneshot::channel();
        *self.armed.lock().unwrap() = Some(armed);
        *self.release.lock().unwrap() = Some(release);
    }
    fn release(&self) {
        drop(self.release.lock().unwrap().take());
    }
    /// [`RefreshHold::arm`] was called and the hold was not released since.
    fn is_armed(&self) -> bool {
        self.release.lock().unwrap().is_some()
    }
}

/// Two pages with a regeneration subscription; the stream of the first page
/// has one event ready when it is installed, and `hold` holds the render of
/// the first page that follows that installation.
fn refreshed_shell(signals: Arc<Signals>, hold: Arc<RefreshHold>) -> impl IntoView {
    let refreshed = {
        let signals = signals.clone();
        let hold = hold.clone();
        StaticRoute::new().regenerate(move |_| {
            hold.arm();
            let subscription = signals.subscribe();
            if let Some(sender) = signals.senders.lock().unwrap().last() {
                sender.unbounded_send(()).unwrap();
            }
            subscription
        })
    };
    let quiet = StaticRoute::new().regenerate(move |_| signals.subscribe());
    let one = move || {
        let armed = hold.armed.lock().unwrap().take();
        let hold = hold.clone();
        Suspend::new(async move {
            if let Some(armed) = armed {
                if let Some(holding) = hold.holding.lock().unwrap().take() {
                    let _ = holding.send(());
                }
                let _ = armed.await;
            }
            "one"
        })
    };
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/one") ssr=SsrMode::Static(refreshed) view=one/>
            <LeptosRoute path=path!("/two") ssr=SsrMode::Static(quiet) view=|| "two"/>
        </Routes></Router>
    }
}

/// How startup generation with an early refresh ended.
#[derive(Debug)]
struct EarlyRefresh {
    generated: Generated,
    /// How many subscriptions were installed.
    installed: usize,
    /// What became of the refresh of `/one` by the time `try_generate`
    /// returned.
    refresh: Refresh,
}
impl EarlyRefresh {
    fn refresh(&self) -> &Refresh {
        &self.refresh
    }
}

/// What became of the refresh of `/one` in startup generation.
#[derive(Debug, PartialEq)]
enum Refresh {
    /// No regeneration stream of `/one` was installed, so nothing armed the
    /// hold of its refresh.
    NotArmed,
    /// The hold was armed, but no render slot was in use when
    /// `try_generate` returned.
    ArmedWithoutASlot,
    /// The hold was armed, a render slot was in use when
    /// `try_generate` returned, and no generation waited for a slot while
    /// the refresh was held.
    HeldWhileNobodyWaited,
    /// A generation waited for a render slot while the refresh was held,
    /// and the refresh was released for it.
    ReleasedForAWaitingGeneration,
}

/// Startup generation of `/one`, then `/two`, under
/// `StaticWorkLimits::with_renders(renders)`. Once installed, the
/// subscription of `/one` fires, and the render of `/one` that this starts,
/// its refresh, is held until a generation waits for a render slot or
/// `try_generate` returns, so that the refresh renders when `/two` wants its
/// first render slot. `Err` names the step that did not happen.
async fn startup_with_an_early_refresh(renders: u64) -> Result<EarlyRefresh, String> {
    use futures::future::Either;
    let root = crate::tests::support::root::TempRoot::new("static_policy_startup_refresh");
    let signals = Arc::new(Signals::default());
    let hold = Arc::new(RefreshHold::default());
    let (holding, held) = oneshot::channel();
    *hold.holding.lock().unwrap() = Some(holding);
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_renders(renders),
    )
    .await
    .unwrap();
    let slots = policy.clone();
    let app_fn = {
        let signals = signals.clone();
        let hold = hold.clone();
        move || refreshed_shell(signals.clone(), hold.clone())
    };
    let (_, generator) = crate::generate_route_list_with_ssg(app_fn);
    let runtime = generator.1.clone();
    let options = options(&root);
    policy.configure_generator(&generator).unwrap();
    let mut generate = std::pin::pin!(generator.try_generate(&options));
    // A work that waits for a slot once the refresh is held is not the
    // refresh, which holds a slot.
    let waits = async {
        if held.await.is_ok() {
            runtime.until(work::Works::awaiting_slot).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let waits = std::pin::pin!(waits);
    let raced = support::runtime::happened(
        "try_generate returns or a generation waits for a render slot while the refresh is held",
        futures::future::select(generate.as_mut(), waits),
    )
    .await;
    let (result, released_for_a_waiting_generation) = match raced {
        Ok(Either::Left((result, _))) => (result, false),
        Ok(Either::Right(((), _))) => {
            hold.release();
            let result = support::runtime::happened(
                "try_generate returns once the refresh is released",
                generate,
            )
            .await;
            match result {
                Ok(result) => (result, true),
                Err(step) => {
                    signals.close();
                    return Err(step);
                }
            }
        }
        Err(step) => {
            hold.release();
            signals.close();
            return Err(step);
        }
    };
    let refresh = if released_for_a_waiting_generation {
        Refresh::ReleasedForAWaitingGeneration
    } else if !hold.is_armed() {
        Refresh::NotArmed
    } else if slots.renders_in_use() > 0 {
        Refresh::HeldWhileNobodyWaited
    } else {
        Refresh::ArmedWithoutASlot
    };
    hold.release();
    let generated = generated(result);
    let installed = signals.created.load(Ordering::SeqCst);
    signals.close();
    futures::future::poll_fn(|cx| {
        if signals.active.load(Ordering::SeqCst) == 0 {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    Ok(EarlyRefresh {
        generated,
        installed,
        refresh,
    })
}

/// The side of a pair composed by hand through which the policy is bound.
#[derive(Clone, Copy)]
enum BoundThrough {
    /// `StaticRoutePolicy::configure_generator` of the generator.
    TheGenerator,
    /// `StaticRoutePolicy::configure_routes` of the listing.
    TheListing,
}

/// When the request for the page of a pair composed by hand comes.
#[derive(Clone, Copy)]
enum RequestComes {
    /// While the startup render of the page stands at its suspension.
    DuringTheStartupRender,
    /// After `try_generate` returned.
    AfterTheGeneration,
}

/// The application of [`hand_composed`]: one static route, `/pages/one`,
/// whose view counts its render in `renders`, tells `second` at the second
/// one, and suspends until `stop` lets it pass.
fn hand_composed_shell(
    renders: Arc<AtomicUsize>,
    second: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    stop: RenderStop,
) -> impl IntoView {
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/one") ssr=SsrMode::Static(StaticRoute::new())
                view=move || {
                    if renders.fetch_add(1, Ordering::SeqCst) == 1
                        && let Some(second) = second.lock().unwrap().take()
                    {
                        let _ = second.send(());
                    }
                    let stopped = stop.first();
                    Suspend::new(async move {
                        stopped.await;
                        "hand composed page"
                    })
                }/>
        </Routes></Router>
    }
}

/// What ended the wait for the request while the startup render of the page
/// stood at its suspension.
#[derive(Debug, PartialEq)]
enum WhileSuspended {
    /// The request joined the work of the startup render.
    Joined,
    /// The request was answered.
    Answered,
    /// The page was rendered a second time.
    RenderedAgain,
}

/// What [`hand_composed`] observes.
#[derive(Debug, PartialEq)]
struct HandComposed {
    /// The pages that `try_generate` completed.
    completed: usize,
    /// The renders of the page when `try_generate` returned.
    rendered_by_the_generation: usize,
    /// What ended the wait for a request that came during the startup
    /// render; `None` for a request that came after the generation.
    while_suspended: Option<WhileSuspended>,
    /// The status of the answer to the request.
    status: StatusCode,
    /// Whether the body of the answer holds the page of the view.
    page: bool,
    /// The renders of the page when the request was answered.
    renders: usize,
}

/// A generator built by `StaticRouteGenerator::new` from the route list of
/// [`hand_composed_shell`] and a listing of `/pages/one` built by
/// `NtexRouteListing::new`, under a policy of one render bound through
/// `bound`. `try_generate` runs, and a request for the page comes as `comes`
/// says.
///
/// The listing is built on another thread than the generator, since one
/// runtime serves the whole process; a pair built on one thread is covered
/// by that.
async fn hand_composed(bound: BoundThrough, comes: RequestComes) -> HandComposed {
    use futures::future::{Either, select};
    use support::runtime::within;
    let root = crate::tests::support::root::TempRoot::new("static_policy_hand_composed");
    let renders = Arc::new(AtomicUsize::new(0));
    let (second, rendered_again) = oneshot::channel();
    let second = Arc::new(Mutex::new(Some(second)));
    let (stop, StoppedRender { started, release }) = stopped_render();
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_renders(1).with_waiters(2),
    )
    .await
    .unwrap();
    let app_fn = {
        let renders = renders.clone();
        move || hand_composed_shell(renders.clone(), second.clone(), stop.clone())
    };
    let routes = crate::routes::walk_gate::exclusive(|| {
        let _restore = crate::owner::RestoreOwner::capture();
        Owner::new_root(None)
            .with(|| {
                provide_context(leptos_router::location::RequestUrl::new(""));
                provide_context(crate::ResponseOptions::default());
                provide_context(leptos_meta::ServerMetaContext::new().0);
                RouteList::generate(&app_fn)
            })
            .expect("the app has a route")
    });
    let generator = StaticRouteGenerator::new(&routes, app_fn.clone(), || {});
    let listings = std::thread::spawn(|| {
        vec![crate::NtexRouteListing::new(
            "/pages/one".to_owned(),
            SsrMode::Static(StaticRoute::new()),
            [leptos_router::Method::Get],
            vec![],
        )]
    })
    .join()
    .expect("the listing is built");
    match bound {
        BoundThrough::TheGenerator => policy.configure_generator(&generator),
        BoundThrough::TheListing => policy.configure_routes(&listings),
    }
    .unwrap();
    let runtime = generator.1.clone();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
            .leptos_routes(listings, app_fn),
    )
    .await;
    let mut request = Box::pin(async {
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/pages/one").to_request()).await;
        let status = response.status();
        let body = test::read_body(response).await;
        let page = String::from_utf8_lossy(&body).contains("hand composed page");
        (status, page, renders.load(Ordering::SeqCst))
    });
    let options = options(&root);
    let mut generate = Box::pin(generator.try_generate(&options));
    let (while_suspended, answer) = match comes {
        RequestComes::AfterTheGeneration => {
            drop(release);
            (None, None)
        }
        RequestComes::DuringTheStartupRender => {
            until_stopped(
                "the startup render of the page reaches its suspension",
                &mut generate,
                started,
            )
            .await;
            let canonical_root = root.canonicalize().unwrap();
            // The runtime is shared with the other leaves of the process, so
            // only the works below this root count.
            let joined =
                std::pin::pin!(runtime.until(|works| works.below(&canonical_root).a_work_holds(2)));
            let first = within(
                "the request joins the startup render, renders the page or is answered",
                select(request.as_mut(), select(joined, rendered_again)),
            )
            .await;
            drop(release);
            match first {
                Either::Left((answer, _)) => (Some(WhileSuspended::Answered), Some(answer)),
                Either::Right((Either::Left(_), _)) => (Some(WhileSuspended::Joined), None),
                Either::Right((Either::Right(_), _)) => (Some(WhileSuspended::RenderedAgain), None),
            }
        }
    };
    let completed = generated(within("try_generate returns", generate).await).completed;
    let rendered_by_the_generation = renders.load(Ordering::SeqCst);
    let (status, page, renders) = match answer {
        Some(answer) => answer,
        None => within("the request is answered", request).await,
    };
    HandComposed {
        completed,
        rendered_by_the_generation,
        while_suspended,
        status,
        page,
        renders,
    }
}

lets_expect! {
    // For the application author who composes a generator and a listing of
    // one page by hand: the startup generation and a request share one
    // render of the page.
    expect(run(move || hand_composed(bound, comes))) as hand_composed_managed_listing {
        let bound = BoundThrough::TheGenerator;
        let comes = RequestComes::DuringTheStartupRender;
        to renders_the_page_once_for_the_generation_and_the_request {
            equal(HandComposed {
                completed: 1,
                rendered_by_the_generation: 1,
                while_suspended: Some(WhileSuspended::Joined),
                status: StatusCode::OK,
                page: true,
                renders: 1,
            })
        }
        when the_request_comes_after_the_generation_returned {
            let comes = RequestComes::AfterTheGeneration;
            to serves_the_generated_page_without_rendering_it_again {
                equal(HandComposed {
                    completed: 1,
                    rendered_by_the_generation: 1,
                    while_suspended: None,
                    status: StatusCode::OK,
                    page: true,
                    renders: 1,
                })
            }
        }
        when the_policy_is_bound_through_the_listing {
            let bound = BoundThrough::TheListing;
            to renders_the_page_once_for_the_generation_and_the_request {
                equal(HandComposed {
                    completed: 1,
                    rendered_by_the_generation: 1,
                    while_suspended: Some(WhileSuspended::Joined),
                    status: StatusCode::OK,
                    page: true,
                    renders: 1,
                })
            }
            when the_request_comes_after_the_generation_returned {
                let comes = RequestComes::AfterTheGeneration;
                to serves_the_generated_page_without_rendering_it_again {
                    equal(HandComposed {
                        completed: 1,
                        rendered_by_the_generation: 1,
                        while_suspended: None,
                        status: StatusCode::OK,
                        page: true,
                        renders: 1,
                    })
                }
            }
        }
    }
}

lets_expect! {
    // For the HTTP client of a page of a static route under a policy: a
    // cache miss is answered with the page, or with a refusal whose status
    // says whether it clears on its own.
    expect(run(move || requests(case))) as managed_static_request {
        let case = RequestCase::Admitted;
        to publishes_successive_misses_with_reusable_capacity { equal(Misses { statuses: vec![StatusCode::OK; 2], bodies: vec![Content::TheRenderedPage("/pages/one".to_owned()), Content::TheRenderedPage("/pages/two".to_owned())], files: vec![Some(Content::TheRenderedPage("/pages/one".to_owned())), Some(Content::TheRenderedPage("/pages/two".to_owned()))], renders: 2, asset_preserved: true, subscriptions: 0 }) }
        when render_capacity_is_zero {
            let case = RequestCase::RenderFull;
            to refuses_without_invoking_the_factory { equal(Misses { statuses: vec![StatusCode::SERVICE_UNAVAILABLE; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 0, asset_preserved: true, subscriptions: 0 }) }
            when the_policy_is_bound_after_the_handlers_are_registered {
                let case = RequestCase::RenderFullBoundAfterTheRegistration;
                to refuses_without_invoking_the_factory { equal(Misses { statuses: vec![StatusCode::SERVICE_UNAVAILABLE; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 0, asset_preserved: true, subscriptions: 0 }) }
            }
        }
        when waiter_capacity_is_zero {
            let case = RequestCase::WaiterFull;
            to refuses_without_invoking_the_factory { equal(Misses { statuses: vec![StatusCode::SERVICE_UNAVAILABLE; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 0, asset_preserved: true, subscriptions: 0 }) }
        }
        when subscription_demand_exceeds_capacity {
            let case = RequestCase::SubscriptionFull;
            to refuses_without_constructing_subscriptions { equal(Misses { statuses: vec![StatusCode::SERVICE_UNAVAILABLE; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 0, asset_preserved: true, subscriptions: 0 }) }
        }
        when cached_artifacts_exist_with_zero_work_capacity {
            let case = RequestCase::Cached;
            to serves_the_cached_artifacts { equal(Misses { statuses: vec![StatusCode::OK; 2], bodies: vec![Content::TheCachedPage(CACHED[0]), Content::TheCachedPage(CACHED[1])], files: vec![Some(Content::TheCachedPage(CACHED[0])), Some(Content::TheCachedPage(CACHED[1]))], renders: 0, asset_preserved: true, subscriptions: 0 }) }
        }
        when publication_exceeds_storage_capacity {
            let case = RequestCase::StorageFull;
            to refuses_and_preserves_existing_data { equal(Misses { statuses: vec![StatusCode::SERVICE_UNAVAILABLE; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 2, asset_preserved: true, subscriptions: 0 }) }
            when the_limit_is_of_namespace_entries {
                let case = RequestCase::EntriesFull;
                to refuses_and_preserves_existing_data {
                    have(statuses) equal(vec![StatusCode::SERVICE_UNAVAILABLE; 2]),
                    have(asset_preserved) be_true
                }
            }
        }
        when the_publisher_is_not_bound_to_the_stored_policy {
            let case = RequestCase::Unbound;
            to reports_the_configuration_fault { equal(Misses { statuses: vec![StatusCode::INTERNAL_SERVER_ERROR; 2], bodies: vec![Content::Empty, Content::Empty], files: vec![None, None], renders: 2, asset_preserved: true, subscriptions: 0 }) }
        }
        when the_record_of_the_root_was_lost_and_installed_again {
            let case = RequestCase::Reinstalled;
            to answers_200_to_the_misses { have(statuses) equal(vec![StatusCode::OK; 2]), have(asset_preserved) be_true }
            when it_was_installed_with_other_limits {
                let case = RequestCase::ReinstalledWithOtherLimits;
                to answers_500_and_preserves_existing_data {
                    have(statuses) equal(vec![StatusCode::INTERNAL_SERVER_ERROR; 2]),
                    have(asset_preserved) be_true
                }
            }
            when a_managed_directory_was_moved_into_the_root {
                let case = RequestCase::ManagedInside;
                to answers_500_and_preserves_existing_data {
                    have(statuses) equal(vec![StatusCode::INTERNAL_SERVER_ERROR; 2]),
                    have(asset_preserved) be_true
                }
            }
        }
    }
    expect(run(miss_while_the_slot_is_held)) as a_managed_cache_miss_while_the_render_slot_is_held {
        to is_refused_without_waiting_for_the_slot { equal((false, StatusCode::SERVICE_UNAVAILABLE)) }
    }
    // try_generate under a bound policy, for the application author who runs
    // it at startup: generates each static path and says how many pages
    // completed and which paths failed.
    expect(run(move || startup(case))) as managed_static_startup {
        let case = StartupCase::Admitted;
        to reports_completed_paths {
            have(generated.completed) equal(3),
            have(generated.failed) equal(None),
            have(pages) equal(vec!["dynamic.html".to_owned(), "one.html".to_owned(), "two.html".to_owned()])
        }
        when a_later_path_exhausts_subscription_capacity {
            let case = StartupCase::Partial;
            to reports_typed_partial_failure_and_retains_completed_artifacts {
                have(generated.completed) equal(1),
                have(mut generated.errors.iter()) all(match_pattern!(StaticPolicyError::WorkCapacity { resource: "subscriptions", limit: 1 })),
                refuse_one_of_the_two_paths_that_declare_a_stream
            }
        }
        when a_listing_is_not_static {
            let case = StartupCase::Nonstatic;
            to skips_it_without_failure {
                have(generated.completed) equal(2),
                have(generated.failed) equal(None),
                have(pages) equal(vec!["one.html".to_owned(), "two.html".to_owned()])
            }
        }
        when a_path_between_two_others_cannot_name_a_page_file {
            let case = StartupCase::Docs(&["plain", "index", "more"]);
            to completes_both_other_paths {
                have(generated.completed) equal(2),
                have(generated.failed) equal(Some(vec!["/docs/index".to_owned()])),
                have(mut generated.errors.iter()) all(match_pattern!(StaticPolicyError::InvalidPath)),
                have(pages) equal(vec!["docs/more.html".to_owned(), "docs/plain.html".to_owned()])
            }
        }
        when the_first_path_cannot_name_a_page_file {
            let case = StartupCase::Docs(&["index", "plain"]);
            to completes_the_other_path {
                have(generated.completed) equal(1),
                have(generated.failed) equal(Some(vec!["/docs/index".to_owned()])),
                have(mut generated.errors.iter()) all(match_pattern!(StaticPolicyError::InvalidPath)),
                have(pages) equal(vec!["docs/plain.html".to_owned()])
            }
        }
        when the_publication_of_a_path_between_two_others_fails {
            let case = StartupCase::Docs(&["plain", "heavy", "more"]);
            to completes_both_other_paths {
                have(generated.completed) equal(2),
                have(generated.failed) equal(Some(vec!["/docs/heavy".to_owned()])),
                have(mut generated.errors.iter()) all(match_pattern!(StaticPolicyError::Storage(StaticStorageError::MetadataTooLarge { .. }))),
                have(pages) equal(vec!["docs/more.html".to_owned(), "docs/plain.html".to_owned()])
            }
        }
    }
    expect(support::runtime::run(move || startup_with_an_early_refresh(renders))) as managed_static_startup_with_an_early_refresh {
        let renders = 2;
        to completes_every_page {
            be_ok_and pages {
                have(generated.completed) equal(2),
                have(generated.failed) equal(None),
                have(installed) equal(2)
            }
        }
        to renders_the_later_page_beside_the_refresh { have(as_ref().map(EarlyRefresh::refresh)) equal(Ok(&Refresh::HeldWhileNobodyWaited)) }
        when a_refresh_of_an_earlier_page_holds_the_slot {
            let renders = 1;
            to completes_every_page {
                be_ok_and pages {
                    have(generated.completed) equal(2),
                    have(generated.failed) equal(None),
                    have(installed) equal(2)
                }
            }
            to queues_the_later_page_for_the_slot { have(as_ref().map(EarlyRefresh::refresh)) equal(Ok(&Refresh::ReleasedForAWaitingGeneration)) }
        }
        when render_capacity_is_zero {
            let renders = 0;
            to refuses_every_page {
                be_ok_and pages {
                    have(generated.completed) equal(0),
                    have(mut generated.errors.iter()) all(match_pattern!(StaticPolicyError::WorkCapacity { resource: "renders", limit: 0 })),
                    have(generated.failed) equal(Some(vec!["/one".to_owned(), "/two".to_owned()])),
                    have(installed) equal(0)
                }
            }
            to holds_no_refresh { have(as_ref().map(EarlyRefresh::refresh)) equal(Ok(&Refresh::NotArmed)) }
        }
    }
    // try_generate over pages that a generation stored before, for the
    // application author who runs it at each start: in a site root that
    // tells names apart byte for byte, the keys of its pages list the
    // directory of the pages, and each directory above it, once.
    expect(run(move || second_generation(place, declared, bound))) as a_generation_over_stored_pages {
        let place = SlugsIn::TheRoot;
        let declared = Declared::OneRoute;
        let bound = Bound::Nothing;
        to lists_the_directory_of_the_pages_once {
            have(completed) equal(3),
            have(listings) equal(1)
        }
        when a_policy_is_bound {
            let bound = Bound::APolicy;
            to lists_the_directory_of_the_pages_once {
                have(completed) equal(3),
                have(listings) equal(1)
            }
        }
        when the_pages_are_in_a_directory_of_the_site_root {
            let place = SlugsIn::ADirectory;
            to lists_the_directory_of_the_pages_and_the_site_root_once {
                have(completed) equal(3),
                have(listings) equal(1),
                have(listings_above) equal(Some(1))
            }
            when a_policy_is_bound {
                let bound = Bound::APolicy;
                to lists_the_directory_of_the_pages_and_the_site_root_once {
                    have(completed) equal(3),
                    have(listings) equal(1),
                    have(listings_above) equal(Some(1))
                }
            }
        }
        when the_pages_are_declared_by_three_routes {
            let declared = Declared::ThreeRoutes;
            to lists_the_directory_of_the_pages_once {
                have(completed) equal(3),
                have(listings) equal(1)
            }
            when a_policy_is_bound {
                let bound = Bound::APolicy;
                to lists_the_directory_of_the_pages_once {
                    have(completed) equal(3),
                    have(listings) equal(1)
                }
            }
            when the_pages_are_in_a_directory_of_the_site_root {
                let place = SlugsIn::ADirectory;
                to lists_the_directory_of_the_pages_and_the_site_root_once {
                    have(completed) equal(3),
                    have(listings) equal(1),
                    have(listings_above) equal(Some(1))
                }
                when a_policy_is_bound {
                    let bound = Bound::APolicy;
                    to lists_the_directory_of_the_pages_and_the_site_root_once {
                        have(completed) equal(3),
                        have(listings) equal(1),
                        have(listings_above) equal(Some(1))
                    }
                }
            }
        }
    }
}

/// A generation error with `failures` as its failed paths and `completed`
/// completed pages.
fn generation_error(
    failures: Vec<(&str, StaticPolicyError)>,
    completed: usize,
) -> StaticGenerationError {
    StaticGenerationError {
        completed,
        failures: failures
            .into_iter()
            .map(|(path, error)| (path.to_owned(), error))
            .collect(),
    }
}

/// The `Display` of an error with `failures` failed paths, each an invalid
/// path, and `completed` completed pages.
fn message(failures: usize, completed: usize) -> String {
    let failures = (0..failures)
        .map(|_| ("/one", StaticPolicyError::InvalidPath))
        .collect();
    generation_error(failures, completed).to_string()
}

/// The `source` of an error with these `failures`, as the error of a failure.
fn cause(failures: Vec<(&str, StaticPolicyError)>) -> Option<StaticPolicyError> {
    let error = generation_error(failures, 0);
    std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<StaticPolicyError>())
        .cloned()
}

// The report of a StaticGenerationError, for the application author who hands
// it to an error reporter: its own line with both counts, and below it the
// error of a failure.
lets_expect! {
    expect(message(failures, completed)) as the_message_of_a_generation_error {
        let failures = 1;
        let completed = 1;

        to counts_one_failure_and_one_page { equal("1 static generation failure, 1 page completed".to_owned()) }
        when no_page_completed {
            let completed = 0;
            to counts_no_page { equal("1 static generation failure, 0 pages completed".to_owned()) }
        }
        when several_pages_completed {
            let completed = 2;
            to counts_the_pages { equal("1 static generation failure, 2 pages completed".to_owned()) }
        }
        when several_paths_failed {
            let failures = 2;
            to counts_the_failures_and_one_page { equal("2 static generation failures, 1 page completed".to_owned()) }
            when no_page_completed {
                let completed = 0;
                to counts_no_page { equal("2 static generation failures, 0 pages completed".to_owned()) }
            }
            when several_pages_completed {
                let completed = 2;
                to counts_the_pages { equal("2 static generation failures, 2 pages completed".to_owned()) }
            }
        }
    }

    // The number of completed pages is not opened: `source` does not read it.
    expect(cause(failures)) as the_source_of_a_generation_error {
        let failures = vec![("/one", StaticPolicyError::UnlistedRoute)];

        to is_the_error_of_its_failure { match_pattern!(Some(StaticPolicyError::UnlistedRoute)) }
        when the_path_is_invalid {
            let failures = vec![("/one", StaticPolicyError::InvalidPath)];
            to is_the_error_of_its_failure { match_pattern!(Some(StaticPolicyError::InvalidPath)) }
        }
        when several_paths_failed {
            let failures = vec![
                ("/b", StaticPolicyError::InvalidPath),
                ("/a", StaticPolicyError::AlreadyStarted),
                ("/c", StaticPolicyError::UnlistedRoute),
            ];
            to is_the_error_of_one_of_the_failures {
                match_pattern!(Some(
                    StaticPolicyError::InvalidPath
                        | StaticPolicyError::AlreadyStarted
                        | StaticPolicyError::UnlistedRoute
                ))
            }
        }
    }
}

/// What a request whose render is destroyed at its suspension holds and
/// returns, under a policy of one render slot and one waiting unit.
#[derive(Debug, PartialEq, Eq)]
struct Abandoned {
    /// While the render stands at its suspension: the pool of render slots
    /// refuses another slot.
    render_slot_held: bool,
    /// At that moment: the pool of waiting units refuses another unit.
    waiting_unit_held: bool,
    /// Right after the request is dropped, before the task of its work is
    /// polled: a waiting unit is free.
    waiting_unit_returned: bool,
    /// Once the cleanup of the destroyed render has run: a render slot is
    /// free.
    render_slot_returned: bool,
}

/// Drops a request whose render stands at its suspension, and reads what it
/// held and returned as [`Abandoned`] says.
async fn abandoned_render() -> Abandoned {
    crate::entry::process();
    let root = crate::tests::support::root::TempRoot::new("static_policy_cancellation");
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_renders(1).with_waiters(1),
    )
    .await
    .unwrap();
    let runtime = Arc::new(StaticRuntime::default());
    policy.bind([&runtime]).unwrap();
    let (stop, StoppedRender { started, release }) = stopped_render();
    let (cleaned_tx, cleaned_rx) = oneshot::channel();
    let cleaned_tx = Arc::new(Mutex::new(Some(cleaned_tx)));
    let app_fn = move || {
        let wait = stop.take().unwrap();
        Suspend::new(async move {
            wait.pass().await;
            "released"
        })
    };
    let context = move || {
        let cleaned = cleaned_tx.lock().unwrap().take().unwrap();
        on_cleanup(move || {
            let _ = cleaned.send(());
        });
    };
    let mut pending = Box::pin(
        render_case(&root, "/pending", app_fn)
            .context(context)
            .on(&runtime),
    );
    until_stopped(
        "the render reaches its controlled suspension",
        &mut pending,
        started,
    )
    .await;
    let render_slot_held = policy.render().is_err();
    let waiting_unit_held = policy.waiter().is_err();
    drop(pending);
    let waiting_unit_returned = policy.waiter().is_ok();
    cleaned_rx.await.unwrap();
    let render_slot_returned = policy.render().is_ok();
    drop(release);
    Abandoned {
        render_slot_held,
        waiting_unit_held,
        waiting_unit_returned,
        render_slot_returned,
    }
}

struct ResumeOnDrop(Option<std::sync::mpsc::Sender<()>>);
impl ResumeOnDrop {
    fn resume(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}
impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        self.resume();
    }
}
async fn canceled_publication() -> (bool, bool) {
    let root = crate::tests::support::root::TempRoot::new("static_policy_blocking");
    let options = options(&root);
    let path = root.join("page.html");
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_renders(1),
    )
    .await
    .unwrap();
    let (started_tx, started_rx) = oneshot::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    let mut resume = ResumeOnDrop(Some(resume_tx));
    let keep_root = root.clone();
    let _digest = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::DigestStarting,
        crate::checkpoint::Key::Path(path.clone()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _root = keep_root;
            let _ = started_tx.send(());
            resume_rx.recv().map_err(io::Error::other)
        })),
    );
    let (committed_tx, committed_rx) = oneshot::channel();
    let _published = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(path.clone()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = committed_tx.send(());
            Ok(())
        })),
    );
    let mut pending = Box::pin(write_at_site_root(
        &options,
        None,
        "/page".into(),
        "written".into(),
        Some(policy.clone()),
        Some(policy.render().unwrap()),
    ));
    match futures::future::select(pending.as_mut(), started_rx).await {
        futures::future::Either::Right((Ok(()), _)) => {}
        _ => panic!("writer must reach its controlled suspension"),
    }
    drop(pending);
    let occupied = policy.render().is_err();
    resume.resume();
    committed_rx.await.unwrap();
    let read_root = root.to_path_buf();
    let valid = ntex::rt::spawn_blocking(move || {
        // The first HTML inode does not exist at the metadata checkpoint yet. Wait
        // for that publication lock before asking the reader to canonicalize it.
        let dir = cap_std::fs::Dir::open_ambient_dir(
            path.parent().unwrap(),
            cap_std::ambient_authority(),
        )
        .unwrap();
        drop(super::publication_fixture::publication_lock(&dir).unwrap());
        read_page(&read_root, &path).is_ok()
    })
    .await
    .unwrap();
    policy.wait_for_render().await;
    (occupied, valid && policy.render().is_ok())
}

struct Live {
    root: crate::tests::support::root::TempRoot,
    policy: StaticRoutePolicy,
    runtime: Arc<StaticRuntime>,
    signals: Arc<Signals>,
    renders: Arc<AtomicUsize>,
    _close: CloseSubscriptions,
}
async fn live() -> Live {
    let root = crate::tests::support::root::TempRoot::new("static_policy_live");
    let signals = Arc::new(Signals::default());
    let close = CloseSubscriptions(signals.clone());
    let renders = Arc::new(AtomicUsize::new(0));
    let policy = StaticRoutePolicy::open(
        &*root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new()
            .with_renders(1)
            .with_subscriptions(1),
    )
    .await
    .unwrap();
    let app_fn = {
        let renders = renders.clone();
        let signals = signals.clone();
        move || shell(renders.clone(), signals.clone(), true, false)
    };
    let routes = crate::generate_route_list(app_fn.clone());
    policy.configure_routes(&routes).unwrap();
    let runtime = routes[0].runtime.clone();
    renders.store(0, Ordering::SeqCst);
    render_case(&root, "/pages/live", app_fn)
        .regenerate(routes[0].regenerate.clone())
        .on(&runtime)
        .await
        .unwrap();
    Live {
        root,
        policy,
        runtime,
        signals,
        renders,
        _close: close,
    }
}
async fn subscription_eof() -> (bool, bool) {
    let live = live().await;
    let occupied = live.policy.subscribe(1).is_err();
    let (sender, receiver) = oneshot::channel();
    *live.signals.dropped.lock().unwrap() = Some(sender);
    live.signals.close();
    receiver.await.unwrap();
    (occupied, live.policy.subscribe(1).is_ok())
}
/// The stream units in use while the regeneration stream of a page with
/// the only stream unit of its policy is dropped, once the stream ended.
async fn stream_units_while_an_ended_stream_is_dropped() -> u64 {
    let live = live().await;
    let (units, told) = oneshot::channel();
    *live.signals.units_at_drop.lock().unwrap() = Some((live.policy.clone(), units));
    live.signals.close();
    told.await.unwrap()
}
/// What a refresh that waits for the render slot shows.
#[derive(Debug, PartialEq)]
struct WaitingRefresh {
    /// Whether a new waiter was refused for want of a render slot.
    new_waiter_refused: bool,
    /// How often the app rendered.
    renders: usize,
    /// Whether the page that the refresh published reads.
    page_reads: bool,
}

async fn pending_regeneration() -> WaitingRefresh {
    let live = live().await;
    let held = live.policy.render().unwrap();
    live.signals.senders.lock().unwrap()[0]
        .unbounded_send(())
        .unwrap();
    support::runtime::within(
        "the refresh awaits the render slot",
        live.runtime.until(work::Works::awaiting_slot),
    )
    .await;
    let mut new_waiter =
        Box::pin(render_case(&live.root, "/pages/live", || "unexpected").on(&live.runtime));
    let refused = match support::runtime::within(
        "the new waiter is answered or admitted",
        futures::future::select(
            new_waiter.as_mut(),
            std::pin::pin!(live.runtime.until(|works| works.callers() > 0)),
        ),
    )
    .await
    {
        futures::future::Either::Left((result, _)) => matches!(
            result.map_err(|failure| failure.error),
            Err(StaticPolicyError::WorkCapacity {
                resource: "renders",
                ..
            })
        ),
        futures::future::Either::Right(_) => false,
    };
    drop(new_waiter);
    let (published_tx, published_rx) = oneshot::channel();
    let path = live.root.join("pages/live.html");
    let _publication = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(path.clone()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = published_tx.send(());
            Ok(())
        })),
    );
    drop(held);
    published_rx.await.unwrap();
    let root = live.root.to_path_buf();
    let valid = ntex::rt::spawn_blocking(move || read_page(&root, &path).is_ok())
        .await
        .unwrap();
    let renders = live.renders.load(Ordering::SeqCst);
    let (sender, receiver) = oneshot::channel();
    *live.signals.dropped.lock().unwrap() = Some(sender);
    live.signals.close();
    receiver.await.unwrap();
    WaitingRefresh {
        new_waiter_refused: refused,
        renders,
        page_reads: valid,
    }
}

lets_expect! {
    expect(run(abandoned_render)) as a_request_whose_render_is_destroyed_at_its_suspension {
        to holds_a_render_slot_and_a_waiting_unit_and_returns_both {
            equal(Abandoned {
                render_slot_held: true,
                waiting_unit_held: true,
                waiting_unit_returned: true,
                render_slot_returned: true,
            })
        }
    }
    expect(run(canceled_publication)) as canceled_static_publication {
        to retains_render_capacity_until_the_blocking_writer_finishes { equal((true, true)) }
    }
    expect(run(subscription_eof)) as completed_static_subscription {
        to returns_its_stream_capacity { equal((true, true)) }
    }
    expect(run(stream_units_while_an_ended_stream_is_dropped)) as an_ended_regeneration_stream {
        to is_dropped_before_its_stream_unit_returns { equal(1) }
    }
    expect(run(pending_regeneration)) as static_refresh_waiting_for_capacity {
        to refuses_new_waiters_and_resumes_the_retained_refresh { equal(WaitingRefresh { new_waiter_refused: true, renders: 2, page_reads: true }) }
    }
}

/// What a cache miss whose first publication fails shows, without a policy.
#[derive(Debug, PartialEq)]
struct FailedPublication {
    /// The status of the answer.
    status: StatusCode,
    /// How many regeneration streams were created.
    subscriptions: usize,
    /// How many regeneration streams are still active once they were told
    /// to end.
    active_subscriptions: usize,
}

async fn default_failed_publication() -> FailedPublication {
    let root = crate::tests::support::root::TempRoot::new("default_static_io_failure");
    let signals = Arc::new(Signals::default());
    let _close = CloseSubscriptions(signals.clone());
    let renders = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let signals = signals.clone();
        move || shell(renders.clone(), signals.clone(), true, false)
    };
    let routes = crate::generate_route_list(app_fn.clone());
    let _failure = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::DigestStarting,
        crate::checkpoint::Key::Path(root.join("pages/live.html")),
        crate::checkpoint::BlockingAction::Run(Box::new(|| {
            Err(io::Error::other("controlled initial publication failure"))
        })),
    );
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
            .leptos_routes(routes, app_fn),
    )
    .await;
    let response = test::call_service(
        &app,
        test::TestRequest::with_uri("/pages/live").to_request(),
    )
    .await;
    let status = response.status();
    let _ = test::read_body(response).await;
    let created = signals.created.load(Ordering::SeqCst);
    signals.close();
    futures::future::poll_fn(|cx| {
        if signals.active.load(Ordering::SeqCst) == 0 {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    FailedPublication {
        status,
        subscriptions: created,
        active_subscriptions: signals.active.load(Ordering::SeqCst),
    }
}
lets_expect! {
    expect(run(default_failed_publication)) as default_static_publication {
        when initial_disk_write_fails {
            to returns_500_and_retains_regeneration_until_eof { equal(FailedPublication { status: StatusCode::INTERNAL_SERVER_ERROR, subscriptions: 1, active_subscriptions: 0 }) }
        }
    }
}

/// The page `/live` with one regeneration stream from `signals`.
fn regenerated_page(signals: Arc<Signals>) -> impl IntoView {
    let route = StaticRoute::new().regenerate(move |_| signals.subscribe());
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/live") ssr=SsrMode::Static(route) view=|| "live"/>
        </Routes></Router>
    }
}

/// What became of the regeneration of `/live`.
#[derive(Debug, PartialEq)]
struct RegenerationKept {
    /// How many times the regeneration factory of the page was called.
    subscriptions: usize,
    /// An event of the regeneration stream published the page again.
    republished: bool,
}

/// `try_generate` publishes `/live`, under a policy when `bounded`, and the
/// publication fails once; when `stored`, an earlier process left the page on
/// disk. Afterwards an event of the regeneration stream of the page, if one
/// was installed, publishes it again.
async fn first_publication_fails(bounded: bool, stored: bool) -> RegenerationKept {
    publication_fails_first(bounded, stored, AtRead::Nothing)
        .await
        .0
}

/// What became of the regeneration of `/live`, and the lines of the static
/// runtime.
#[derive(Debug)]
struct Looked {
    subscriptions: usize,
    reports: Vec<String>,
}

/// As [`first_publication_fails`], under a policy, with the page that an
/// earlier process left on disk; the first read of that page meets `look`.
async fn first_publication_fails_after_a_look(look: AtRead) -> Looked {
    let (kept, reports) = publication_fails_first(true, true, look).await;
    Looked {
        subscriptions: kept.subscriptions,
        reports,
    }
}

/// The run of [`first_publication_fails`], whose first read of the stored
/// page meets `look`, and the lines of the static runtime afterwards.
async fn publication_fails_first(
    bounded: bool,
    stored: bool,
    look: AtRead,
) -> (RegenerationKept, Vec<String>) {
    let root = crate::tests::support::root::TempRoot::new("static_first_publication_fails");
    let file = root.join("live.html");
    if stored {
        publish(&options(&root), None, "/live", "stored".to_owned())
            .await
            .unwrap();
    }
    let _reads = AtRead::at_reads(&file, &[look]);
    let signals = Arc::new(Signals::default());
    let close = CloseSubscriptions(signals.clone());
    let app_fn = {
        let signals = signals.clone();
        move || regenerated_page(signals.clone())
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
    if bounded {
        let policy = StaticRoutePolicy::open(
            &*root,
            StaticStorageLimits::new(),
            StaticWorkLimits::new()
                .with_renders(1)
                .with_subscriptions(1),
        )
        .await
        .unwrap();
        policy.configure_generator(&generator).unwrap();
    }
    let _failure = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::DigestStarting,
        crate::checkpoint::Key::Path(file.clone()),
        crate::checkpoint::BlockingAction::Run(Box::new(|| {
            Err(io::Error::other("the first publication fails"))
        })),
    );
    let generated = generator.try_generate(&options(&root)).await;
    assert!(generated.is_err(), "the first publication fails");
    let subscriptions = signals.created.load(Ordering::SeqCst);
    let republished = if subscriptions > 0 {
        let (published, publishing) = oneshot::channel();
        let _published = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::MetadataCommitted,
            crate::checkpoint::Key::Path(file),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                let _ = published.send(());
                Ok(())
            })),
        );
        for stream in signals.senders.lock().unwrap().iter() {
            stream.unbounded_send(()).unwrap();
        }
        publishing.await.is_ok()
    } else {
        false
    };
    if signals.active.load(Ordering::SeqCst) != 0 {
        let (sender, receiver) = oneshot::channel();
        *signals.dropped.lock().unwrap() = Some(sender);
        drop(close);
        receiver.await.unwrap();
    }
    (
        RegenerationKept {
            subscriptions,
            republished,
        },
        reports.notes(),
    )
}

lets_expect! {
    expect(run(move || first_publication_fails(bounded, stored))) as a_first_publication_that_fails {
        let bounded = false;

        when the_page_is_already_published {
            let stored = true;
            to keeps_the_regeneration_subscription { equal(RegenerationKept { subscriptions: 1, republished: true }) }
            when under_a_policy {
                let bounded = true;
                to keeps_the_regeneration_subscription { equal(RegenerationKept { subscriptions: 1, republished: true }) }
            }
        }
        when the_page_is_not_published {
            let stored = false;
            to keeps_the_regeneration_subscription { equal(RegenerationKept { subscriptions: 1, republished: true }) }
            when under_a_policy {
                let bounded = true;
                to keeps_no_subscription { equal(RegenerationKept { subscriptions: 0, republished: false }) }
            }
        }
    }

    expect(run(move || first_publication_fails_after_a_look(look))) as a_first_publication_under_a_policy_that_fails_over_a_page_already_published {
        let look = AtRead::Nothing;

        to keeps_the_regeneration_subscription { have(subscriptions) equal(1) }
        to reports_the_failure { have(reports) equal(vec!["static generation of /live failed: the first publication fails".to_owned()]) }

        when the_look_at_the_stored_page_fails {
            let look = AtRead::ItFails;
            to keeps_no_subscription { have(subscriptions) equal(0) }
            to reports_the_failure_and_the_look { have(reports) equal(vec![
                "static generation of /live failed: the first publication fails".to_owned(),
                "static generation of /live could not read the stored page: the stored page cannot be read; it proceeded as if no page were stored".to_owned(),
            ]) }
        }
        when the_task_of_the_look_panics {
            let look = AtRead::ItsTaskPanics;
            to keeps_no_subscription { have(subscriptions) equal(0) }
            to reports_the_failure_and_the_look { have(reports) equal(vec![
                "static generation of /live failed: the first publication fails".to_owned(),
                "static generation of /live could not read the stored page: static page read did not complete: its blocking task panicked or its thread pool stopped; it proceeded as if no page were stored".to_owned(),
            ]) }
        }
    }
}

/// What a refresh shows after a request with another factory was refused
/// for want of a render slot.
#[derive(Debug, PartialEq)]
struct RejectedFactory {
    /// Whether the request was refused for want of a render slot.
    request_refused: bool,
    /// How often the factory of the route rendered.
    renders: usize,
    /// How often the factory of the refused request rendered.
    rejected_factory_renders: usize,
    /// Whether the page that the refresh published reads.
    page_reads: bool,
}

async fn rejected_refresh_factory() -> RejectedFactory {
    let live = live().await;
    let held = live.policy.render().unwrap();
    let rejected = Arc::new(AtomicUsize::new(0));
    let rejected_factory = {
        let rejected = rejected.clone();
        move || {
            rejected.fetch_add(1, Ordering::SeqCst);
            "refused factory"
        }
    };
    let refused = matches!(
        render_case(&live.root, "/pages/live", rejected_factory)
            .on(&live.runtime)
            .await
            .map_err(|failure| failure.error),
        Err(StaticPolicyError::WorkCapacity {
            resource: "renders",
            ..
        })
    );
    let (published_tx, published_rx) = oneshot::channel();
    let path = live.root.join("pages/live.html");
    let _publication = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(path.clone()),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = published_tx.send(());
            Ok(())
        })),
    );
    drop(held);
    live.signals.senders.lock().unwrap()[0]
        .unbounded_send(())
        .unwrap();
    published_rx.await.unwrap();
    let root = live.root.to_path_buf();
    let valid = ntex::rt::spawn_blocking(move || read_page(&root, &path).is_ok())
        .await
        .unwrap();
    live.signals.close();
    futures::future::poll_fn(|cx| {
        if live.signals.active.load(Ordering::SeqCst) == 0 {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    RejectedFactory {
        request_refused: refused,
        renders: live.renders.load(Ordering::SeqCst),
        rejected_factory_renders: rejected.load(Ordering::SeqCst),
        page_reads: valid,
    }
}
lets_expect! {
    expect(run(rejected_refresh_factory)) as rejected_static_refresh_request {
        when render_capacity_is_exhausted {
            to uses_the_previous_factory_for_the_next_isr_event { equal(RejectedFactory { request_refused: true, renders: 2, rejected_factory_renders: 0, page_reads: true }) }
        }
    }
}

/// Callers of a cache miss whose future is dropped after the work admitted
/// it, before any render started for it.
async fn cancelled_miss() -> usize {
    let live = live().await;
    let (published_tx, published_rx) = oneshot::channel();
    let _publication = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(live.root.join("pages/live.html")),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = published_tx.send(());
            Ok(())
        })),
    );
    let cancelled = Arc::new(AtomicUsize::new(0));
    let cancelled_app = {
        let cancelled = cancelled.clone();
        move || {
            cancelled.fetch_add(1, Ordering::SeqCst);
            "cancelled miss"
        }
    };
    let miss = Box::pin(render_case(&live.root, "/pages/live", cancelled_app).on(&live.runtime));
    // The future is dropped in the poll that shows it admitted, before the
    // generation task can run again.
    match support::runtime::within(
        "the work admits the miss",
        futures::future::select(
            miss,
            std::pin::pin!(live.runtime.until(|works| works.callers() > 0)),
        ),
    )
    .await
    {
        futures::future::Either::Left(_) => panic!("the miss cannot complete before it is dropped"),
        futures::future::Either::Right((_, miss)) => drop(miss),
    }
    live.signals.senders.lock().unwrap()[0]
        .unbounded_send(())
        .unwrap();
    published_rx.await.unwrap();
    let invoked = cancelled.load(Ordering::SeqCst);
    let (sender, receiver) = oneshot::channel();
    *live.signals.dropped.lock().unwrap() = Some(sender);
    live.signals.close();
    receiver.await.unwrap();
    invoked
}
lets_expect! {
    expect(run(cancelled_miss)) as a_cache_miss_cancelled_before_its_render {
        to leaves_the_subscribed_callbacks_in_place { equal(0) }
    }
}

/// How the site root of a caller of a managed page is spelled.
#[derive(Clone, Copy)]
enum RootSpelling {
    /// The spelling of the root the policy was bound to.
    Bound,
    /// The directory that holds the root, to which no policy is bound, with
    /// the page below the name of the root, so that the page is the same
    /// file.
    TheDirectoryAbove,
    /// The root spelled through a directory in it that does not exist and
    /// `..`.
    ThroughMissingDirectory,
}

/// The site root that `spelling` names for the root `root`, and the route
/// of the page `route` of `root` under it.
fn spelled(root: &Path, spelling: RootSpelling, route: &str) -> (PathBuf, String) {
    match spelling {
        RootSpelling::Bound => (root.to_path_buf(), route.to_owned()),
        RootSpelling::ThroughMissingDirectory => {
            (root.join("missing").join(".."), route.to_owned())
        }
        RootSpelling::TheDirectoryAbove => {
            let name = root.file_name().unwrap().to_string_lossy();
            (
                root.parent().unwrap().to_path_buf(),
                format!("/{name}{route}"),
            )
        }
    }
}

/// Runs in a child process: a caller joins a managed work whose refresh
/// waits for the render slot, then the slot is released and the refresh
/// publishes. Observes how the caller was answered; each wait is a named
/// step, so that a child whose step does not happen ends by itself before
/// its parent stops waiting.
async fn unresolved_root_child(joiner: RootSpelling) {
    use support::runtime::within;
    let live = live().await;
    let held = live.policy.render().unwrap();
    live.signals.senders.lock().unwrap()[0]
        .unbounded_send(())
        .unwrap();
    within(
        "the refresh awaits the render slot",
        live.runtime.until(work::Works::awaiting_slot),
    )
    .await;
    let (root, route) = spelled(&live.root, joiner, "/pages/live");
    let answered = render_case(&root, &route, || "joiner").on(&live.runtime);
    let answer = match within("the joining caller is answered", answered)
        .await
        .map_err(|failure| failure.error)
    {
        Ok(_) => "rendered".to_owned(),
        Err(StaticPolicyError::WorkCapacity { resource, .. }) => format!("{resource} capacity"),
        Err(error) => format!("other: {error}"),
    };
    support::process::observed(format_args!("{answer}"));
    let (published_tx, published_rx) = oneshot::channel();
    let _publication = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(live.root.join("pages/live.html")),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = published_tx.send(());
            Ok(())
        })),
    );
    drop(held);
    within("the refresh publishes", published_rx).await.unwrap();
    let (sender, receiver) = oneshot::channel();
    *live.signals.dropped.lock().unwrap() = Some(sender);
    live.signals.close();
    within("the signals of the work drop", receiver)
        .await
        .unwrap();
}

/// The answer that the joining caller observed in a child process that ran
/// the scenario, or why that child did not exit with status 0 and that
/// answer.
fn unresolved_root(joiner: RootSpelling) -> Result<String, String> {
    support::process::play(|_| run(move || unresolved_root_child(joiner)));
    support::process::answered(
        &support::process::this_test(),
        "a caller joins a refresh that waits for a slot",
    )
    .map(|report| report.observation)
}
lets_expect! {
    expect(unresolved_root(joiner)) as a_caller_joining_a_refresh_that_waits_for_a_slot {
        let joiner = RootSpelling::Bound;
        to is_refused_for_capacity_and_the_process_survives { equal(Ok("renders capacity".to_owned())) }
        when its_site_root_has_no_policy {
            let joiner = RootSpelling::TheDirectoryAbove;
            to is_refused_for_capacity_and_the_process_survives { equal(Ok("renders capacity".to_owned())) }
        }
        when its_site_root_is_spelled_through_a_missing_directory {
            let joiner = RootSpelling::ThroughMissingDirectory;
            to is_refused_for_capacity_and_the_process_survives { equal(Ok("renders capacity".to_owned())) }
        }
    }
}

/// A page whose render waits until it is released, under a policy that
/// allows `waiters` waiting callers.
struct GatedPage {
    _directory: crate::tests::support::root::TempRoot,
    root: PathBuf,
    policy: StaticRoutePolicy,
    runtime: Arc<StaticRuntime>,
    started: Option<oneshot::Receiver<()>>,
    release: Option<oneshot::Sender<()>>,
    app_fn: Arc<dyn Fn() -> AnyView + Send + Sync>,
}

async fn gated_page(waiters: u64) -> GatedPage {
    crate::entry::process();
    // The directory above the root holds only the root, so a generation
    // under that directory publishes inside the fixture.
    let directory = crate::tests::support::root::TempRoot::new("static_policy_waiting_units");
    let root = directory.join("site");
    let policy = StaticRoutePolicy::open(
        &root,
        StaticStorageLimits::new(),
        StaticWorkLimits::new().with_waiters(waiters),
    )
    .await
    .unwrap();
    let runtime = Arc::new(StaticRuntime::default());
    policy.bind([&runtime]).unwrap();
    let (stop, StoppedRender { started, release }) = stopped_render();
    let app_fn = Arc::new(move || {
        let stopped = stop.first();
        Suspend::new(async move {
            stopped.await;
            "released"
        })
        .into_any()
    });
    GatedPage {
        _directory: directory,
        root,
        policy,
        runtime,
        started: Some(started),
        release: Some(release),
        app_fn,
    }
}

impl GatedPage {
    /// A caller of the page whose `site_root` is spelled as `root` says.
    fn caller(&self, root: RootSpelling) -> Pin<Box<dyn Future<Output = StaticResult>>> {
        let (site_root, route) = spelled(&self.root, root, "/gated");
        let app_fn = self.app_fn.clone();
        let runtime = self.runtime.clone();
        Box::pin(async move {
            render_case(&site_root, &route, move || app_fn())
                .on(&runtime)
                .await
        })
    }

    /// Polls `caller` until a work of the page holds `callers` admitted
    /// callers, then leaks it in the same poll, as a worker that stops
    /// polling a request leaves its future.
    async fn forget_once_admitted(
        &self,
        caller: Pin<Box<dyn Future<Output = StaticResult>>>,
        callers: usize,
    ) {
        let admitted = self.runtime.until(|works| works.a_work_holds(callers));
        match support::runtime::within(
            "the generation admits the caller",
            futures::future::select(caller, std::pin::pin!(admitted)),
        )
        .await
        {
            futures::future::Either::Left(_) => {
                panic!("the caller cannot finish before it is forgotten")
            }
            futures::future::Either::Right((_, caller)) => std::mem::forget(caller),
        }
    }

    /// Waits until the render runs.
    async fn render_started(&mut self) {
        self.started.take().unwrap().await.unwrap();
    }

    fn release(&mut self) {
        let _ = self.release.take().unwrap().send(());
    }

    /// Waits until the generation of the page has ended.
    async fn ended(&self) {
        support::runtime::within(
            "the generation of the page ends",
            self.runtime.until(work::Works::ended),
        )
        .await;
    }

    /// How many waiting units the policy hands out, up to `limit`.
    fn free_waiting_units(&self, limit: u64) -> u64 {
        let units = (0..limit)
            .map_while(|_| self.policy.waiter().ok())
            .collect::<Vec<_>>();
        units.len() as u64
    }
}

/// Which caller of a page's generation is never dropped.
#[derive(Clone, Copy)]
enum Forgotten {
    /// The caller that started the generation.
    TheCreator,
    /// A caller that joined the render of another caller.
    AJoinedCaller,
}

/// A caller is admitted by a generation, then its future is leaked; the
/// render completes and the generation ends. How many of the two waiting
/// units the policy hands out afterwards.
async fn forgotten_caller(forgotten: Forgotten) -> u64 {
    let mut page = gated_page(2).await;
    match forgotten {
        Forgotten::TheCreator => {
            page.forget_once_admitted(page.caller(RootSpelling::Bound), 1)
                .await;
            page.render_started().await;
            page.release();
        }
        Forgotten::AJoinedCaller => {
            let mut creator = page.caller(RootSpelling::Bound);
            let started = page.started.take().unwrap();
            until_stopped(
                "the render reaches its controlled suspension",
                &mut creator,
                started,
            )
            .await;
            page.forget_once_admitted(page.caller(RootSpelling::Bound), 2)
                .await;
            page.release();
            creator.await.unwrap();
        }
    }
    page.ended().await;
    page.free_waiting_units(2)
}

/// A caller arrives while the creator of the page's generation waits for its
/// render and the one waiting unit of the policy bound to the page's root is
/// taken: by the creator when the generation counts it, otherwise by the
/// fixture. How the caller is answered.
async fn second_caller(creator: RootSpelling, joiner: RootSpelling) -> String {
    let mut page = gated_page(1).await;
    let mut creator = page.caller(creator);
    let started = page.started.take().unwrap();
    until_stopped(
        "the render reaches its controlled suspension",
        &mut creator,
        started,
    )
    .await;
    let taken = std::iter::from_fn(|| page.policy.waiter().ok()).collect::<Vec<_>>();
    let mut second = page.caller(joiner);
    let admitted = page.runtime.until(|works| works.a_work_holds(2));
    let answer = match support::runtime::within(
        "the second caller is answered or admitted",
        futures::future::select(second.as_mut(), std::pin::pin!(admitted)),
    )
    .await
    {
        futures::future::Either::Left((result, _)) => {
            match result.map_err(|failure| failure.error) {
                Ok(_) => "rendered".to_owned(),
                Err(StaticPolicyError::WorkCapacity { resource, .. }) => {
                    format!("{resource} capacity")
                }
                Err(error) => format!("other: {error}"),
            }
        }
        futures::future::Either::Right(_) => "admitted".to_owned(),
    };
    drop(taken);
    page.release();
    // A creator outside the policy publishes into the directory above the
    // root; only the answer of the second caller is observed.
    let _ = creator.await;
    drop(second);
    answer
}

lets_expect! {
    expect(run(move || forgotten_caller(forgotten))) as a_caller_whose_future_is_never_dropped {
        let forgotten = Forgotten::TheCreator;
        to returns_its_waiting_capacity_with_the_delivery { equal(2) }
        when it_joined_the_render_of_another_caller {
            let forgotten = Forgotten::AJoinedCaller;
            to returns_its_waiting_capacity_with_the_delivery { equal(2) }
        }
    }
    expect(run(move || second_caller(creator, joiner))) as a_caller_joining_a_generation_while_the_bound_policy_has_no_waiting_unit {
        let joiner = RootSpelling::Bound;
        when the_generation_was_started_under_that_policy {
            let creator = RootSpelling::Bound;
            to is_refused_for_waiting_capacity { equal("waiters capacity".to_owned()) }
            when its_site_root_resolves_to_no_policy {
                let joiner = RootSpelling::TheDirectoryAbove;
                to is_refused_for_waiting_capacity_by_the_policy_of_the_generation { equal("waiters capacity".to_owned()) }
            }
            when its_site_root_is_spelled_through_a_missing_directory {
                let joiner = RootSpelling::ThroughMissingDirectory;
                to is_refused_for_waiting_capacity { equal("waiters capacity".to_owned()) }
            }
        }
        when the_generation_was_started_under_that_policy_through_a_missing_directory {
            let creator = RootSpelling::ThroughMissingDirectory;
            to is_refused_for_waiting_capacity { equal("waiters capacity".to_owned()) }
        }
        when the_generation_was_started_without_a_policy {
            let creator = RootSpelling::TheDirectoryAbove;
            to is_admitted_without_being_counted_by_its_own_policy { equal("admitted".to_owned()) }
            when its_site_root_resolves_to_no_policy {
                let joiner = RootSpelling::TheDirectoryAbove;
                to is_admitted { equal("admitted".to_owned()) }
            }
            when its_site_root_is_spelled_through_a_missing_directory {
                let joiner = RootSpelling::ThroughMissingDirectory;
                to is_admitted_without_being_counted_by_its_own_policy { equal("admitted".to_owned()) }
            }
        }
    }
}

/// The text of a page of [`status_shell`] that renders with the status `200`.
const SUCCESSFUL_RENDER: &str = "page of a successful render";
/// The text of a page of [`status_shell`] that renders with another status.
const ERROR_RENDER: &str = "page of an error render";
/// The text that the fixture writes to the file of a page itself, not
/// through a render.
const STORED_PAGE: &str = "page written outside a render";

/// The route `/pages/*tail` with one regeneration stream, whose prerendered
/// parameters list only the path `/pages/one`. Its page renders with the
/// status that `status` holds when it renders, setting it unless it is
/// `200`; `renders` counts its renders.
fn status_shell(
    renders: Arc<AtomicUsize>,
    signals: Arc<Signals>,
    status: Arc<Mutex<StatusCode>>,
) -> impl IntoView {
    let route = StaticRoute::new()
        .prerender_params(|| async {
            let mut params = leptos_router::static_routes::StaticParamsMap::new();
            params.insert("tail", vec!["one".to_owned()]);
            params
        })
        .regenerate(move |_| signals.subscribe());
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/*tail") ssr=SsrMode::Static(route)
                view=move || {
                    renders.fetch_add(1, Ordering::SeqCst);
                    let status = *status.lock().unwrap();
                    if status == StatusCode::OK {
                        SUCCESSFUL_RENDER
                    } else {
                        expect_context::<crate::ResponseOptions>().set_status(status);
                        ERROR_RENDER
                    }
                }/>
        </Routes></Router>
    }
}

/// The paths that the requests of [`requested_paths`] name, in order.
#[derive(Clone, Copy, Debug)]
enum Paths {
    TwoDistinct,
    OneTwice,
}

/// What a read of the stored page of `/pages/one` finds ([`Stored`]) when
/// the requests of [`requested_paths`] begin: one value for each arm that a
/// request can meet after a render of the page with the status of the
/// fixture, and for [`Stored::Page`] one for each way the page came there.
#[derive(Clone, Copy, Debug)]
enum Before {
    /// [`Stored::Absent`]: the site root is empty.
    Nothing,
    /// [`Stored::Page`]: a request published the page with the status
    /// `200`, and an event of its regeneration stream then rendered it again
    /// with the status of the fixture.
    TheGenerationPublishedThePage,
    /// [`Stored::Page`]: an earlier process left the page, without metadata,
    /// and `try_generate` then rendered it with the status of the fixture.
    AnEarlierProcessLeftThePage,
    /// [`Stored::Damaged`]: a request published the page with the status
    /// `200`, and its HTML was then written over, so that it does not match
    /// the digest that its metadata records.
    TheStoredHtmlNoLongerMatchesItsMetadata,
}

/// Which page a response body is.
#[derive(Debug, PartialEq, Eq)]
enum Body {
    OfASuccessfulRender,
    OfAnErrorRender,
    WrittenOutsideARender,
    Other,
}

impl Body {
    fn of(body: &[u8]) -> Self {
        let body = String::from_utf8_lossy(body);
        if body.contains(SUCCESSFUL_RENDER) {
            Self::OfASuccessfulRender
        } else if body.contains(ERROR_RENDER) {
            Self::OfAnErrorRender
        } else if body.contains(STORED_PAGE) {
            Self::WrittenOutsideARender
        } else {
            Self::Other
        }
    }
}

/// What the requests of [`requested_paths`] observe.
#[derive(Debug, PartialEq, Eq)]
struct RequestedPaths {
    statuses: Vec<StatusCode>,
    bodies: Vec<Body>,
    /// The renders of the page, from the first request or from what
    /// [`Before`] did, whichever comes first.
    renders: usize,
    /// The regeneration streams that are live once the last request is
    /// answered.
    live_streams: usize,
    /// Of the files of the pages `/pages/one` and `/pages/two`, those that
    /// exist once the last request is answered.
    pages_on_disk: usize,
}

/// Two requests for pages of [`status_shell`] with `status`, under
/// `StaticWorkLimits::with_subscriptions(units)` when `units` is set and
/// without a policy otherwise, after what `before` says.
async fn requested_paths(
    status: StatusCode,
    paths: Paths,
    units: Option<u64>,
    before: Before,
) -> RequestedPaths {
    let root = crate::tests::support::root::TempRoot::new("static_requested_paths");
    let options = options(&root);
    let page_file = |path| static_path(&options, path).unwrap();
    let renders = Arc::new(AtomicUsize::new(0));
    let signals = Arc::new(Signals::default());
    let _close = CloseSubscriptions(signals.clone());
    let rendered_status = Arc::new(Mutex::new(match before {
        Before::TheGenerationPublishedThePage | Before::TheStoredHtmlNoLongerMatchesItsMetadata => {
            StatusCode::OK
        }
        Before::Nothing | Before::AnEarlierProcessLeftThePage => status,
    }));
    let app_fn = {
        let renders = renders.clone();
        let signals = signals.clone();
        let rendered_status = rendered_status.clone();
        move || status_shell(renders.clone(), signals.clone(), rendered_status.clone())
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    if let Some(units) = units {
        let limits = StaticWorkLimits::new().with_subscriptions(units);
        let policy = StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), limits)
            .await
            .unwrap();
        policy.configure_routes(&routes).unwrap();
    }
    renders.store(0, Ordering::SeqCst);
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
            .leptos_routes(routes, app_fn),
    )
    .await;
    match before {
        Before::Nothing => {}
        Before::TheGenerationPublishedThePage => {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/pages/one").to_request())
                    .await;
            assert_eq!(response.status(), StatusCode::OK, "the page is published");
            let _ = test::read_body(response).await;
            *rendered_status.lock().unwrap() = status;
            for sender in signals.senders.lock().unwrap().iter() {
                sender.unbounded_send(()).unwrap();
            }
            // The generation polls its stream again once it has rendered
            // for the event and handled that render.
            let (waiting, waits) = oneshot::channel();
            *signals.waiting.lock().unwrap() = Some(waiting);
            waits.await.unwrap();
        }
        Before::AnEarlierProcessLeftThePage => {
            let file = page_file("/pages/one");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, STORED_PAGE).unwrap();
            let _ = generator.try_generate(&options).await;
        }
        Before::TheStoredHtmlNoLongerMatchesItsMetadata => {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/pages/one").to_request())
                    .await;
            assert_eq!(response.status(), StatusCode::OK, "the page is published");
            let _ = test::read_body(response).await;
            *rendered_status.lock().unwrap() = status;
            fs::write(page_file("/pages/one"), STORED_PAGE).unwrap();
        }
    }
    let uris = match paths {
        Paths::TwoDistinct => ["/pages/one", "/pages/two"],
        Paths::OneTwice => ["/pages/one", "/pages/one"],
    };
    let mut statuses = Vec::new();
    let mut bodies = Vec::new();
    for uri in uris {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        statuses.push(response.status());
        bodies.push(Body::of(&test::read_body(response).await));
    }
    let live_streams = signals.active.load(Ordering::SeqCst);
    let pages_on_disk = ["/pages/one", "/pages/two"]
        .into_iter()
        .filter(|path| page_file(path).exists())
        .count();
    signals.close();
    futures::future::poll_fn(|cx| {
        if signals.active.load(Ordering::SeqCst) == 0 {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    RequestedPaths {
        statuses,
        bodies,
        renders: renders.load(Ordering::SeqCst),
        live_streams,
        pages_on_disk,
    }
}

lets_expect! {
    expect(run(move || requested_paths(status, paths, units, before))) as requests_for_pages_of_a_static_route_with_regeneration {
        let status = StatusCode::NOT_FOUND;
        let paths = Paths::TwoDistinct;
        let units = None::<u64>;
        let before = Before::Nothing;

        to render_each_path_and_keep_a_regeneration_stream_for_each_without_publishing_a_page {
            equal(RequestedPaths {
                statuses: vec![StatusCode::NOT_FOUND; 2],
                bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                renders: 2,
                live_streams: 2,
                pages_on_disk: 0,
            })
        }
        when the_render_has_a_server_error {
            let status = StatusCode::INTERNAL_SERVER_ERROR;
            to render_each_path_and_keep_a_regeneration_stream_for_each_without_publishing_a_page {
                equal(RequestedPaths {
                    statuses: vec![StatusCode::INTERNAL_SERVER_ERROR; 2],
                    bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                    renders: 2,
                    live_streams: 2,
                    pages_on_disk: 0,
                })
            }
        }
        when the_render_succeeds {
            let status = StatusCode::OK;
            to render_publish_and_keep_a_regeneration_stream_for_each_path {
                equal(RequestedPaths {
                    statuses: vec![StatusCode::OK; 2],
                    bodies: vec![Body::OfASuccessfulRender, Body::OfASuccessfulRender],
                    renders: 2,
                    live_streams: 2,
                    pages_on_disk: 2,
                })
            }
        }
        when they_name_one_path {
            let paths = Paths::OneTwice;
            to render_it_for_each_request_and_keep_one_stream_without_publishing_it {
                equal(RequestedPaths {
                    statuses: vec![StatusCode::NOT_FOUND; 2],
                    bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                    renders: 2,
                    live_streams: 1,
                    pages_on_disk: 0,
                })
            }
            when the_render_succeeds {
                let status = StatusCode::OK;
                to render_and_publish_it_once_and_keep_one_stream {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::OK; 2],
                        bodies: vec![Body::OfASuccessfulRender, Body::OfASuccessfulRender],
                        renders: 1,
                        live_streams: 1,
                        pages_on_disk: 1,
                    })
                }
            }
            when the_generation_published_the_page_before_the_error_render {
                let before = Before::TheGenerationPublishedThePage;
                to serve_the_published_page_to_each_request {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::OK; 2],
                        bodies: vec![Body::OfASuccessfulRender, Body::OfASuccessfulRender],
                        renders: 2,
                        live_streams: 1,
                        pages_on_disk: 1,
                    })
                }
                when the_render_has_a_server_error {
                    let status = StatusCode::INTERNAL_SERVER_ERROR;
                    to serve_the_published_page_to_each_request {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::OK; 2],
                            bodies: vec![Body::OfASuccessfulRender, Body::OfASuccessfulRender],
                            renders: 2,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
            }
            when an_earlier_process_left_the_page_before_the_error_render {
                let before = Before::AnEarlierProcessLeftThePage;
                to serve_the_stored_page_to_each_request {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::OK; 2],
                        bodies: vec![Body::WrittenOutsideARender, Body::WrittenOutsideARender],
                        renders: 1,
                        live_streams: 1,
                        pages_on_disk: 1,
                    })
                }
                when the_render_has_a_server_error {
                    let status = StatusCode::INTERNAL_SERVER_ERROR;
                    to serve_the_stored_page_to_each_request {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::OK; 2],
                            bodies: vec![Body::WrittenOutsideARender, Body::WrittenOutsideARender],
                            renders: 1,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
            }
            when the_stored_html_no_longer_matches_its_metadata_before_the_error_render {
                let before = Before::TheStoredHtmlNoLongerMatchesItsMetadata;
                to render_it_for_each_request_and_leave_the_stored_file {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::NOT_FOUND; 2],
                        bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                        renders: 3,
                        live_streams: 1,
                        pages_on_disk: 1,
                    })
                }
                when the_render_has_a_server_error {
                    let status = StatusCode::INTERNAL_SERVER_ERROR;
                    to render_it_for_each_request_and_leave_the_stored_file {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::INTERNAL_SERVER_ERROR; 2],
                            bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                            renders: 3,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
            }
        }
        when a_policy_has_one_stream_unit {
            let units = Some(1_u64);
            to refuse_the_second_path_while_the_first_keeps_its_stream {
                equal(RequestedPaths {
                    statuses: vec![StatusCode::NOT_FOUND, StatusCode::SERVICE_UNAVAILABLE],
                    bodies: vec![Body::OfAnErrorRender, Body::Other],
                    renders: 1,
                    live_streams: 1,
                    pages_on_disk: 0,
                })
            }
            when the_render_succeeds {
                let status = StatusCode::OK;
                to refuse_the_second_path_while_the_first_keeps_its_stream {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::OK, StatusCode::SERVICE_UNAVAILABLE],
                        bodies: vec![Body::OfASuccessfulRender, Body::Other],
                        renders: 1,
                        live_streams: 1,
                        pages_on_disk: 1,
                    })
                }
            }
            when they_name_one_path {
                let paths = Paths::OneTwice;
                to render_it_for_each_request_and_keep_one_stream_without_publishing_it {
                    equal(RequestedPaths {
                        statuses: vec![StatusCode::NOT_FOUND; 2],
                        bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                        renders: 2,
                        live_streams: 1,
                        pages_on_disk: 0,
                    })
                }
                when the_generation_published_the_page_before_the_error_render {
                    let before = Before::TheGenerationPublishedThePage;
                    to serve_the_published_page_to_each_request {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::OK; 2],
                            bodies: vec![Body::OfASuccessfulRender, Body::OfASuccessfulRender],
                            renders: 2,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
                when an_earlier_process_left_the_page_before_the_error_render {
                    let before = Before::AnEarlierProcessLeftThePage;
                    to serve_the_stored_page_to_each_request {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::OK; 2],
                            bodies: vec![Body::WrittenOutsideARender, Body::WrittenOutsideARender],
                            renders: 1,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
                when the_stored_html_no_longer_matches_its_metadata_before_the_error_render {
                    let before = Before::TheStoredHtmlNoLongerMatchesItsMetadata;
                    to render_it_for_each_request_and_leave_the_stored_file {
                        equal(RequestedPaths {
                            statuses: vec![StatusCode::NOT_FOUND; 2],
                            bodies: vec![Body::OfAnErrorRender, Body::OfAnErrorRender],
                            renders: 3,
                            live_streams: 1,
                            pages_on_disk: 1,
                        })
                    }
                }
            }
        }
    }
}

/// Where the site root of a caller that offers its render to a resting
/// generation lies, relative to the site root of the generation, with the
/// page of the caller that names the page file of the generation.
#[derive(Clone, Copy, Debug)]
enum OfferingRoot {
    /// The site root of the generation, as the generation spells it.
    TheSameRoot,
    /// The site root of the generation, spelled through a directory in it
    /// that does not exist and `..`.
    ThroughMissingDirectory,
    /// The directory that holds the site root of the generation.
    TheDirectoryAbove,
    /// The directory that holds the directory that holds the site root of
    /// the generation.
    TwoDirectoriesAbove,
    /// A directory in the site root of the generation, which the process
    /// holds as a site root, with the page of the generation in it.
    TheDirectoryBelow,
}

/// Whether a policy is bound for the site root of the generation of
/// [`offered_render`].
#[derive(Clone, Copy, Debug)]
enum WorkPolicy {
    Bound,
    Unbound,
}

/// How the caller of [`offered_render`] reaches the resting generation.
#[derive(Clone, Copy, Debug)]
enum Offer {
    /// A request of its page once the page file was removed.
    ACacheMissOfTheRemovedPage,
    /// `try_generate` that lists only its page.
    AStartupPage,
}

/// How the caller of [`offered_render`] was answered.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// The status of the response and the render that its body holds.
    Response(StatusCode, Option<String>),
    /// The number of pages that `try_generate` completed, and of those it
    /// failed, `None` when it returned `Ok`.
    Report(usize, Option<usize>),
}

/// What [`offered_render`] observes.
#[derive(Debug, PartialEq, Eq)]
struct Offered {
    answer: Answer,
    /// The render in the page file of the generation once the caller is
    /// answered.
    entry: Option<String>,
    /// The page files below the outermost directory of the fixture then.
    pages: Vec<String>,
    /// The render in the page file of the generation once the generation
    /// handled the next event of its regeneration stream.
    regenerated: Option<String>,
    /// The page files below the outermost directory of the fixture then.
    pages_after_regeneration: Vec<String>,
}

/// What [`offered_render`] observes when the generation publishes the
/// renders of the page `page` of the caller into its own page file
/// `up/site/x.html`, and the caller was answered with `answer`.
fn published_into_the_page_of_the_generation(page: &str, answer: Answer) -> Offered {
    Offered {
        answer,
        entry: Some(format!("[{page}#2]")),
        pages: vec!["up/site/x.html".to_owned()],
        regenerated: Some(format!("[{page}#3]")),
        pages_after_regeneration: vec!["up/site/x.html".to_owned()],
    }
}

/// The application of [`offered_render`]: the pages `/x`, `/site/x` and
/// `/up/site/x`, each rendering `[<page>#<n>]`, where `n` counts the renders
/// of `renders`. Each is a static route with one regeneration stream of
/// `signals`, except that with `only` set, the pages other than `only` are
/// not static.
fn offering_shell(
    renders: Arc<AtomicUsize>,
    signals: Arc<Signals>,
    only: Option<&'static str>,
) -> impl IntoView {
    let mode = move |page: &'static str| {
        if only.is_none_or(|only| only == page) {
            let signals = signals.clone();
            SsrMode::Static(StaticRoute::new().regenerate(move |_| signals.subscribe()))
        } else {
            SsrMode::Async
        }
    };
    let view = move |page: &'static str| {
        let renders = renders.clone();
        move || format!("[{page}#{}]", renders.fetch_add(1, Ordering::SeqCst) + 1)
    };
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/x") ssr=mode("/x") view=view("/x")/>
            <LeptosRoute path=path!("/site/x") ssr=mode("/site/x") view=view("/site/x")/>
            <LeptosRoute path=path!("/up/site/x") ssr=mode("/up/site/x") view=view("/up/site/x")/>
        </Routes></Router>
    }
}

/// The render that `text` holds, as [`offering_shell`] writes it.
fn render_in(text: &str) -> Option<String> {
    let start = text.find('[')?;
    let end = start + text[start..].find(']')?;
    Some(text[start..=end].to_owned())
}

/// The page files below `root`, outside the metadata directories, as paths
/// relative to `root`: each regular file named `*.html`, and each entry that
/// is neither a directory nor a regular file, marked as such.
fn page_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, pages: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.file_name().unwrap() == METADATA_DIRECTORY {
                continue;
            }
            let kind = entry.file_type().unwrap();
            let relative = path.strip_prefix(root).unwrap().to_string_lossy();
            if kind.is_dir() {
                walk(root, &path, pages);
            } else if !kind.is_file() {
                pages.push(format!("{relative} (not a regular file)"));
            } else if path
                .extension()
                .is_some_and(|extension| extension == "html")
            {
                pages.push(relative.into_owned());
            }
        }
    }
    let mut pages = Vec::new();
    walk(root, root, &mut pages);
    pages.sort();
    pages
}

/// A generation of a page of [`offering_shell`] whose page file is
/// `R/up/site/x.html`, started by a request with the site root and page
/// that `root` names for the generation, under a policy of that site root
/// when `policy` is bound, with the directory `R/up/site` held as a site
/// root. Once the generation rests with its regeneration stream, a caller
/// with the site root and page that `root` names for the caller reaches it
/// as `offer` says, on the same runtime; then the regeneration stream
/// yields an event.
async fn offered_render(root: OfferingRoot, policy: WorkPolicy, offer: Offer) -> Offered {
    let outermost = crate::tests::support::root::TempRoot::new("static_offered_render");
    let (up, site) = (outermost.join("up"), outermost.join("up").join("site"));
    fs::create_dir_all(&site).unwrap();
    let _held = crate::fs_boundary::SiteRoot::existing(&site).unwrap();
    let ((generation_root, generation_page), (caller_root, caller_page)) = match root {
        OfferingRoot::TheSameRoot => ((site.clone(), "/x"), (site.clone(), "/x")),
        OfferingRoot::ThroughMissingDirectory => (
            (site.clone(), "/x"),
            (site.join("missing").join(".."), "/x"),
        ),
        OfferingRoot::TheDirectoryAbove => ((site.clone(), "/x"), (up.clone(), "/site/x")),
        OfferingRoot::TwoDirectoriesAbove => (
            (site.clone(), "/x"),
            (outermost.to_path_buf(), "/up/site/x"),
        ),
        OfferingRoot::TheDirectoryBelow => ((up.clone(), "/site/x"), (site.clone(), "/x")),
    };
    let renders = Arc::new(AtomicUsize::new(0));
    let signals = Arc::new(Signals::default());
    let _close = CloseSubscriptions(signals.clone());
    let app_fn = {
        let (renders, signals) = (renders.clone(), signals.clone());
        move || offering_shell(renders.clone(), signals.clone(), None)
    };
    let (listed, generator) = crate::generate_route_list_with_ssg({
        let (renders, signals) = (renders.clone(), signals.clone());
        move || offering_shell(renders.clone(), signals.clone(), Some(caller_page))
    });
    let runtime = listed[0].runtime.clone();
    let mut routes = crate::generate_route_list(app_fn.clone());
    for listing in &mut routes {
        listing.runtime = runtime.clone();
    }
    let _policy = match policy {
        WorkPolicy::Bound => {
            let policy = StaticRoutePolicy::open(
                &generation_root,
                StaticStorageLimits::new(),
                StaticWorkLimits::new(),
            )
            .await
            .unwrap();
            policy.configure_routes(&routes).unwrap();
            Some(policy)
        }
        WorkPolicy::Unbound => None,
    };
    renders.store(0, Ordering::SeqCst);
    let generation_app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&generation_root)))
            .leptos_routes(routes.clone(), app_fn.clone()),
    )
    .await;
    let caller_app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&caller_root)))
            .leptos_routes(routes, app_fn),
    )
    .await;
    // The generation polls its stream again once it has handled a render
    // that its stream started, or the first render, which installs it.
    let rests = || {
        let (waiting, waits) = oneshot::channel();
        *signals.waiting.lock().unwrap() = Some(waiting);
        waits
    };
    let rested = rests();
    let response = test::call_service(
        &generation_app,
        test::TestRequest::with_uri(generation_page).to_request(),
    )
    .await;
    let _ = test::read_body(response).await;
    rested.await.unwrap();
    let entry = site.join("x.html");
    // The caller is answered once the render that it offered is handled.
    let answer = match offer {
        Offer::ACacheMissOfTheRemovedPage => {
            fs::remove_file(&entry).unwrap();
            let response = test::call_service(
                &caller_app,
                test::TestRequest::with_uri(caller_page).to_request(),
            )
            .await;
            let status = response.status();
            let body = test::read_body(response).await;
            Answer::Response(status, render_in(&String::from_utf8_lossy(&body)))
        }
        Offer::AStartupPage => {
            let generated = generated(generator.try_generate(&options(&caller_root)).await);
            Answer::Report(
                generated.completed,
                generated.failed.map(|failed| failed.len()),
            )
        }
    };
    let read_entry = || {
        fs::read_to_string(&entry)
            .ok()
            .and_then(|text| render_in(&text))
    };
    let (entry_render, pages) = (read_entry(), page_files(&outermost));
    let rested = rests();
    for sender in signals.senders.lock().unwrap().iter() {
        sender.unbounded_send(()).unwrap();
    }
    rested.await.unwrap();
    Offered {
        answer,
        entry: entry_render,
        pages,
        regenerated: read_entry(),
        pages_after_regeneration: page_files(&outermost),
    }
}

lets_expect! {
    expect(run(move || offered_render(root, policy, offer))) as a_resting_generation_offered_the_render_of_a_caller_of_one_page_file {
        let policy = WorkPolicy::Bound;
        let offer = Offer::ACacheMissOfTheRemovedPage;
        when the_caller_spells_the_site_root_of_the_generation {
            let root = OfferingRoot::TheSameRoot;
            to publishes_it_into_its_own_page_file_and_serves_it {
                equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
            }
            when the_generation_has_no_policy {
                let policy = WorkPolicy::Unbound;
                to publishes_it_into_its_own_page_file_and_serves_it {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
                }
            }
            when the_caller_is_a_startup_page {
                let offer = Offer::AStartupPage;
                to publishes_it_into_its_own_page_file_and_completes_the_page {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                }
                when the_generation_has_no_policy {
                    let policy = WorkPolicy::Unbound;
                    to publishes_it_into_its_own_page_file_and_completes_the_page {
                        equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                    }
                }
            }
        }
        when the_caller_spells_it_through_a_missing_directory {
            let root = OfferingRoot::ThroughMissingDirectory;
            to publishes_it_into_its_own_page_file_and_serves_it {
                equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
            }
            when the_generation_has_no_policy {
                let policy = WorkPolicy::Unbound;
                to publishes_it_into_its_own_page_file_and_serves_it {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
                }
            }
            when the_caller_is_a_startup_page {
                let offer = Offer::AStartupPage;
                to publishes_it_into_its_own_page_file_and_completes_the_page {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                }
                when the_generation_has_no_policy {
                    let policy = WorkPolicy::Unbound;
                    to publishes_it_into_its_own_page_file_and_completes_the_page {
                        equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                    }
                }
            }
        }
        when the_site_root_of_the_caller_is_the_directory_above {
            let root = OfferingRoot::TheDirectoryAbove;
            to publishes_it_into_its_own_page_file_and_serves_it {
                equal(published_into_the_page_of_the_generation("/site/x", Answer::Response(StatusCode::OK, Some("[/site/x#2]".to_owned()))))
            }
            when the_generation_has_no_policy {
                let policy = WorkPolicy::Unbound;
                to publishes_it_into_its_own_page_file_and_serves_it {
                    equal(published_into_the_page_of_the_generation("/site/x", Answer::Response(StatusCode::OK, Some("[/site/x#2]".to_owned()))))
                }
            }
            when the_caller_is_a_startup_page {
                let offer = Offer::AStartupPage;
                to publishes_it_into_its_own_page_file_and_completes_the_page {
                    equal(published_into_the_page_of_the_generation("/site/x", Answer::Report(1, None)))
                }
                when the_generation_has_no_policy {
                    let policy = WorkPolicy::Unbound;
                    to publishes_it_into_its_own_page_file_and_completes_the_page {
                        equal(published_into_the_page_of_the_generation("/site/x", Answer::Report(1, None)))
                    }
                }
            }
        }
        when the_site_root_of_the_caller_is_two_directories_above {
            let root = OfferingRoot::TwoDirectoriesAbove;
            to publishes_it_into_its_own_page_file_and_serves_it {
                equal(published_into_the_page_of_the_generation("/up/site/x", Answer::Response(StatusCode::OK, Some("[/up/site/x#2]".to_owned()))))
            }
            when the_generation_has_no_policy {
                let policy = WorkPolicy::Unbound;
                to publishes_it_into_its_own_page_file_and_serves_it {
                    equal(published_into_the_page_of_the_generation("/up/site/x", Answer::Response(StatusCode::OK, Some("[/up/site/x#2]".to_owned()))))
                }
            }
            when the_caller_is_a_startup_page {
                let offer = Offer::AStartupPage;
                to publishes_it_into_its_own_page_file_and_completes_the_page {
                    equal(published_into_the_page_of_the_generation("/up/site/x", Answer::Report(1, None)))
                }
                when the_generation_has_no_policy {
                    let policy = WorkPolicy::Unbound;
                    to publishes_it_into_its_own_page_file_and_completes_the_page {
                        equal(published_into_the_page_of_the_generation("/up/site/x", Answer::Report(1, None)))
                    }
                }
            }
        }
        when the_site_root_of_the_caller_is_a_held_directory_below {
            let root = OfferingRoot::TheDirectoryBelow;
            to publishes_it_into_its_own_page_file_and_serves_it {
                equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
            }
            when the_generation_has_no_policy {
                let policy = WorkPolicy::Unbound;
                to publishes_it_into_its_own_page_file_and_serves_it {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Response(StatusCode::OK, Some("[/x#2]".to_owned()))))
                }
            }
            when the_caller_is_a_startup_page {
                let offer = Offer::AStartupPage;
                to publishes_it_into_its_own_page_file_and_completes_the_page {
                    equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                }
                when the_generation_has_no_policy {
                    let policy = WorkPolicy::Unbound;
                    to publishes_it_into_its_own_page_file_and_completes_the_page {
                        equal(published_into_the_page_of_the_generation("/x", Answer::Report(1, None)))
                    }
                }
            }
        }
    }
}
