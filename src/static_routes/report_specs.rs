//! What static generation reports about its outcomes, and how often: the
//! diagnostic lines that the static runtime of a route listing emitted while
//! one fixture ran.

use super::*;
use crate::LeptosRoutes;
use crate::static_routes::outcome_fixture::{Generated, IoValue, PolicyErrorValue};
use crate::tests::support::runtime::run;
use futures::channel::{mpsc, oneshot};
use leptos::prelude::*;
use leptos_router::{
    SsrMode,
    components::{Route as LeptosRoute, Router, Routes},
    path,
    static_routes::{StaticParamsMap, StaticRoute},
};
use lets_expect::*;
use ntex::web::{App, test};
use std::sync::atomic::{AtomicBool, AtomicUsize};

const PAGE: &str = "/pages/live";

/// The text of the render of [`Page`] for [`PAGE`]: it names the path of
/// the render.
const PAGE_TEXT: &str = "Rendered for [/pages/live]";

/// The text of a page that an earlier process stored.
const STORED_TEXT: &str = "stored";

/// The body of an answer for [`PAGE`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Body {
    Empty,
    /// [`STORED_TEXT`].
    TheStoredPage,
    /// A body that holds [`PAGE_TEXT`].
    ThePage,
    Other(String),
}

impl Body {
    /// The body whose bytes are `body`.
    fn of(body: &[u8]) -> Self {
        match String::from_utf8_lossy(body).into_owned() {
            text if text.is_empty() => Self::Empty,
            text if text == STORED_TEXT => Self::TheStoredPage,
            text if text.contains(PAGE_TEXT) => Self::ThePage,
            text => Self::Other(text),
        }
    }
}

/// The line of a generation of [`PAGE`] whose publication the disk refused.
const WRITE_REFUSED: &str = "static generation of /pages/live failed: the disk refuses the page";
/// The line of a generation of [`PAGE`] whose blocking publication task
/// panicked.
const PUBLICATION_PANICKED: &str = "static generation of /pages/live failed: static page publication did not complete: its blocking task panicked or its thread pool stopped";
/// The line of an error render of [`PAGE`] while its published page stays.
const KEPT_PUBLISHED: &str = "static generation of /pages/live rendered the status 404 Not Found; the published page was not replaced";
/// The line of a generation of [`PAGE`] whose route declares regeneration
/// while its render provided no route parameters.
const REGENERATION_UNAVAILABLE: &str = "static generation of /pages/live installed no regeneration: its render provided no route parameters to subscribe with";
/// The line that opens an episode of refusals for the render limit 1.
const RENDERS_EXHAUSTED: &str = "static renders capacity exhausted (limit 1); further refusals are not reported until a unit of it returns and no waiting generation takes it";
/// The line of a stored page of [`PAGE`] that could not be read.
const UNSERVED: &str =
    "static page /pages/live could not be served: the stored page cannot be read";
/// The line of a read of the stored page of [`PAGE`] whose blocking task
/// panicked.
const UNSERVED_INCOMPLETE: &str = "static page /pages/live could not be served: static page read did not complete: its blocking task panicked or its thread pool stopped";
/// The line of a read of the stored page of [`PAGE`] whose HTML does not
/// match the digest that its metadata records.
const UNSERVED_INCONSISTENT: &str =
    "static page /pages/live could not be served: inconsistent static representation";
/// The line of a request that finds no file of [`PAGE`] after its
/// generation published the page.
const UNSERVED_AFTER_PUBLICATION: &str = "static page /pages/live could not be served: static representation unavailable after publication";
/// The line of a generation of [`PAGE`] whose look for the stored page
/// failed.
const LOOK_FAILED: &str = "static generation of /pages/live could not read the stored page: the stored page cannot be read; it proceeded as if no page were stored";
/// The line of a generation of [`PAGE`] whose look for the stored page did
/// not complete.
const LOOK_INCOMPLETE: &str = "static generation of /pages/live could not read the stored page: static page read did not complete: its blocking task panicked or its thread pool stopped; it proceeded as if no page were stored";
/// The staging name of the page file `live.html` of [`PAGE`]: the SHA-256
/// digest of `live.html` between `.leptos-` and `.tmp`.
const PAGE_STAGING_NAME: &str =
    ".leptos-14ac15a1272fb2427f2d27e9ff43f2726cae89cbb62734c0b45a02b82f27045e.tmp";
/// The staging name of the metadata of `live.html`: the SHA-256 digest of
/// `.leptos-static-metadata/live.html` between `.leptos-` and `.tmp`.
const METADATA_STAGING_NAME: &str =
    ".leptos-10572cb465b42e81514dbab9ec153bfe12dcf83b22dfe0d019b613c467cb6556.tmp";
/// The line of a generation of [`PAGE`] that a directory under
/// [`PAGE_STAGING_NAME`] refused.
const PAGE_STAGING_NAME_TAKEN: &str = "static generation of /pages/live failed: cannot stage live.html: the staging entry .leptos-14ac15a1272fb2427f2d27e9ff43f2726cae89cbb62734c0b45a02b82f27045e.tmp beside live.html is not a regular file";
/// The line of a generation of [`PAGE`] that a directory under
/// [`METADATA_STAGING_NAME`] refused.
const METADATA_STAGING_NAME_TAKEN: &str = "static generation of /pages/live failed: cannot stage .leptos-static-metadata/live.html: the staging entry .leptos-10572cb465b42e81514dbab9ec153bfe12dcf83b22dfe0d019b613c467cb6556.tmp beside live.html is not a regular file";
/// The line of a resolved path that cannot name the file of a static page.
const NEVER_ADMITTED: &str = "static generation of /docs/index failed: invalid static route path";

fn options(root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_reports")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

/// The regeneration streams of the page: each fires when told to, and all of
/// them stay open until the System of the fixture stops.
#[derive(Default)]
struct Streams {
    fire: Mutex<Vec<mpsc::UnboundedSender<()>>>,
}

impl Streams {
    fn fire(&self) {
        for stream in self.fire.lock().unwrap().iter() {
            let _ = stream.unbounded_send(());
        }
    }
}

/// The page [`PAGE`] with one regeneration stream. It renders with the status
/// `404` while `missing` holds, and tells `on_render` when it renders.
#[derive(Clone, Default)]
struct Page {
    streams: Arc<Streams>,
    missing: Arc<AtomicBool>,
    on_render: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl Page {
    fn view(&self) -> impl IntoView + use<> {
        let streams = self.streams.clone();
        let route = StaticRoute::new().regenerate(move |_| {
            let (fire, fired) = mpsc::unbounded();
            streams.fire.lock().unwrap().push(fire);
            fired
        });
        let missing = self.missing.clone();
        let on_render = self.on_render.clone();
        view! {
            <Router><Routes fallback=|| "missing">
                <LeptosRoute path=path!("/pages/*tail") ssr=SsrMode::Static(route)
                    view=move || {
                        if missing.load(Ordering::SeqCst) {
                            expect_context::<ResponseOptions>().set_status(StatusCode::NOT_FOUND);
                        }
                        if let Some(rendered) = on_render.lock().unwrap().take() {
                            let _ = rendered.send(());
                        }
                        let path = leptos_router::hooks::use_location().pathname.get_untracked();
                        format!("Rendered for [{path}]")
                    }/>
            </Routes></Router>
        }
    }

    /// Ready once the page has rendered again.
    fn rendered(&self) -> oneshot::Receiver<()> {
        let (rendered, receiver) = oneshot::channel();
        *self.on_render.lock().unwrap() = Some(rendered);
        receiver
    }
}

/// Ready once the next publication of `file` has written its metadata.
fn published(file: PathBuf) -> (oneshot::Receiver<()>, crate::checkpoint::Armed) {
    let (published, receiver) = oneshot::channel();
    let registration = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::MetadataCommitted,
        crate::checkpoint::Key::Path(file),
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            let _ = published.send(());
            Ok(())
        })),
    );
    (receiver, registration)
}

/// A site that serves [`Page`], under a policy of `limits` when there are
/// any; its static runtime, the policy, and the application.
async fn site(
    page: &Page,
    root: &Path,
    limits: Option<StaticWorkLimits>,
) -> (
    Arc<StaticRuntime>,
    Option<StaticRoutePolicy>,
    ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError>,
) {
    let app_fn = {
        let page = page.clone();
        move || page.view()
    };
    let routes = crate::generate_route_list(app_fn.clone());
    let policy = match limits {
        Some(limits) => {
            let policy = StaticRoutePolicy::open(root, StaticStorageLimits::new(), limits)
                .await
                .unwrap();
            policy.configure_routes(&routes).unwrap();
            Some(policy)
        }
        None => None,
    };
    let runtime = routes[0].runtime.clone();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(root)))
            .leptos_routes(routes, app_fn),
    )
    .await;
    (runtime, policy, app)
}

/// The status and the bytes of the body of the answer of `app` to a request
/// for [`PAGE`].
async fn miss(
    app: &ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError>,
) -> (StatusCode, Vec<u8>) {
    let response = test::call_service(app, test::TestRequest::with_uri(PAGE).to_request()).await;
    let status = response.status();
    (status, test::read_body(response).await.to_vec())
}

/// Who waits for the generation of the page that fails.
#[derive(Clone, Copy, Debug)]
enum Waiting {
    /// The page is published and subscribed; an event of its regeneration
    /// stream starts the generation.
    Nobody,
    /// This many cache misses of the page share its first generation.
    Callers(usize),
}

/// How the publication of the generation fails.
#[derive(Clone, Copy, Debug)]
enum Failure {
    /// Writing the page fails with an error.
    WriteFails,
    /// The blocking task that writes the page panics.
    BlockingTaskPanics,
}

/// One generation of the page that fails as `failure` says while `waiting`
/// callers wait for it; the lines of the static runtime afterwards.
async fn failed_generation(waiting: Waiting, failure: Failure) -> Vec<String> {
    let root = crate::tests::support::root::TempRoot::new("static_reports_failed");
    let page = Page::default();
    let (runtime, _, app) = site(&page, &root, None).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    let file = root.join("pages/live.html");
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (entered, entering) = oneshot::channel();
    let fail = move || {
        let _ = entered.send(());
        // Until the fixture releases it, or drops the release on its way out.
        let _ = released.recv();
        match failure {
            Failure::WriteFails => Err(io::Error::other("the disk refuses the page")),
            // Unwinds without the panic hook, so that the output of a run
            // shows only the panics a specification does not expect.
            Failure::BlockingTaskPanics => {
                std::panic::resume_unwind(Box::new("the blocking task of the publication panics"))
            }
        }
    };
    match waiting {
        Waiting::Nobody => {
            assert_eq!(miss(&app).await.0, StatusCode::OK, "the page is published");
            let _failure = crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::DigestStarting,
                crate::checkpoint::Key::Path(file.clone()),
                crate::checkpoint::BlockingAction::Run(Box::new(fail)),
            );
            page.streams.fire();
            entering.await.unwrap();
            // The next event regenerates the page once the failed generation
            // has delivered its result; its publication is the point by which
            // the failure has been reported.
            let (published, _registration) = published(file);
            page.streams.fire();
            release.send(()).unwrap();
            published.await.unwrap();
        }
        Waiting::Callers(callers) => {
            let _failure = crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::DigestStarting,
                crate::checkpoint::Key::Path(file),
                crate::checkpoint::BlockingAction::Run(Box::new(fail)),
            );
            let misses =
                futures::future::join_all((0..callers).map(|_| async { miss(&app).await.0 }));
            let release_once_they_wait = async {
                entering.await.unwrap();
                crate::tests::support::runtime::within(
                    "every caller waits for the generation",
                    runtime.until(|works| works.a_work_holds(callers)),
                )
                .await;
                release.send(()).unwrap();
            };
            let (statuses, ()) = futures::join!(misses, release_once_they_wait);
            assert_eq!(
                statuses,
                vec![StatusCode::INTERNAL_SERVER_ERROR; callers],
                "every caller receives the failure of the one generation"
            );
        }
    }
    reports.notes()
}

/// The page is published; an event of its regeneration stream renders it
/// with the status `404`, and the next event publishes it again. The lines
/// of the static runtime afterwards.
async fn error_render_of_a_published_page() -> Vec<String> {
    let root = crate::tests::support::root::TempRoot::new("static_reports_kept");
    let page = Page::default();
    let (runtime, _, app) = site(&page, &root, None).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    assert_eq!(miss(&app).await.0, StatusCode::OK, "the page is published");
    page.missing.store(true, Ordering::SeqCst);
    let rendered = page.rendered();
    page.streams.fire();
    rendered.await.unwrap();
    page.missing.store(false, Ordering::SeqCst);
    let (published, _registration) = published(root.join("pages/live.html"));
    page.streams.fire();
    published.await.unwrap();
    reports.notes()
}

/// What happens between the cache misses refused for the render slot.
#[derive(Clone, Copy, Debug)]
enum Between {
    /// The only render slot stays held across three misses.
    Nothing,
    /// The held slot returns and is taken again after the first miss.
    TheCapacityReturns,
}

/// Three cache misses of the page under a render limit of 1 while the
/// fixture holds the slot; the lines of the static runtime afterwards.
async fn refused_misses(between: Between) -> Vec<String> {
    let root = crate::tests::support::root::TempRoot::new("static_reports_refused");
    let page = Page::default();
    let limits = StaticWorkLimits::new().with_renders(1).with_waiters(4);
    let (runtime, policy, app) = site(&page, &root, Some(limits)).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    let policy = policy.unwrap();
    let mut held = policy.render().unwrap();
    assert_eq!(miss(&app).await.0, StatusCode::SERVICE_UNAVAILABLE);
    if let Between::TheCapacityReturns = between {
        drop(held);
        held = policy.render().unwrap();
    }
    assert_eq!(miss(&app).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(miss(&app).await.0, StatusCode::SERVICE_UNAVAILABLE);
    drop(held);
    reports.notes()
}

/// What the file of [`PAGE`] holds once a cache miss of it is answered,
/// compared with the body of that answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PageFile {
    /// The file does not read as a regular file.
    Unreadable,
    /// The file holds the bytes of the body of the answer.
    TheBodyOfTheAnswer,
    /// The file holds other bytes, whose body is this.
    Other(Body),
}

/// A cache miss of [`PAGE`]: its answer and what it left.
#[derive(Debug)]
struct Served {
    status: StatusCode,
    body: Body,
    /// What the file of the page holds once the miss is answered, compared
    /// with the body of the answer.
    file: PageFile,
    /// The lines of the static runtime afterwards.
    reports: Vec<String>,
}

impl Served {
    /// A miss under the site root `root` answered with `status` and the bytes
    /// `body`, after which the static runtime wrote `reports`.
    fn after(root: &Path, (status, body): (StatusCode, Vec<u8>), reports: Vec<String>) -> Self {
        let file = match fs::read(root.join("pages/live.html")) {
            Err(_) => PageFile::Unreadable,
            Ok(file) if file == body => PageFile::TheBodyOfTheAnswer,
            Ok(file) => PageFile::Other(Body::of(&file)),
        };
        Self {
            status,
            body: Body::of(&body),
            file,
            reports,
        }
    }
}

/// A page stored before this process started, without metadata, whose
/// reading fails once.
async fn unreadable_stored_page() -> Served {
    let root = crate::tests::support::root::TempRoot::new("static_reports_unreadable");
    fs::create_dir(root.join("pages")).unwrap();
    let file = root.join("pages/live.html");
    fs::write(&file, STORED_TEXT).unwrap();
    let page = Page::default();
    let (runtime, _, app) = site(&page, &root, None).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    let _pin = crate::checkpoint::arm_blocking(
        crate::checkpoint::BlockingStep::LocklessHtmlPinned,
        crate::checkpoint::Key::Path(file.canonicalize().unwrap()),
        crate::checkpoint::BlockingAction::Run(Box::new(|| {
            Err(io::Error::other("the stored page cannot be read"))
        })),
    );
    Served::after(&root, miss(&app).await, reports.notes())
}

/// What happens at the start of a read of a stored page.
#[derive(Clone, Copy, Debug)]
pub(super) enum AtRead {
    Nothing,
    /// The page file is removed.
    TheFileIsRemoved,
    /// Text of another length is written over the page file.
    TheFileIsOverwritten,
    /// The read fails with an error.
    ItFails,
    /// The blocking task of the read panics.
    ItsTaskPanics,
}

impl AtRead {
    /// Arms `looks` in order at the starts of the next reads of the stored
    /// page `file`, one for each read. A read names its start by the path of
    /// the page under the canonical path of the site root, which a name of
    /// `file` that is absent, below a regular file or too long for the file
    /// system ends.
    pub(super) fn at_reads(file: &Path, looks: &[Self]) -> Vec<crate::checkpoint::Armed> {
        let (canonical, missing) = crate::fs_boundary::existing_prefix(file, |error| {
            matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::NotADirectory
                    | io::ErrorKind::InvalidFilename
            )
        })
        .unwrap();
        let read = missing.iter().fold(canonical, |path, name| path.join(name));
        looks
            .iter()
            .map(|look| {
                crate::checkpoint::arm_blocking(
                    crate::checkpoint::BlockingStep::ReadStarting,
                    crate::checkpoint::Key::path(&read),
                    crate::checkpoint::BlockingAction::Run(look.action(file.to_path_buf())),
                )
            })
            .collect()
    }

    fn action(self, file: PathBuf) -> Box<dyn FnOnce() -> io::Result<()> + Send> {
        Box::new(move || match self {
            Self::Nothing => Ok(()),
            Self::TheFileIsRemoved => fs::remove_file(&file),
            Self::TheFileIsOverwritten => fs::write(&file, "written over the page"),
            Self::ItFails => Err(io::Error::other("the stored page cannot be read")),
            // Unwinds without the panic hook, so that the output of a run
            // shows only the panics a specification does not expect.
            Self::ItsTaskPanics => {
                std::panic::resume_unwind(Box::new("the blocking task of the read panics"))
            }
        })
    }
}

/// A request for [`PAGE`], whose page an earlier process stored without
/// metadata when `stored` holds. Its first read of the stored page meets
/// `first`; when it renders the page, its read of the page that the
/// generation published meets `reopened`.
async fn requested(stored: bool, first: AtRead, reopened: AtRead) -> Served {
    let root = crate::tests::support::root::TempRoot::new("static_reports_read");
    let file = root.join("pages/live.html");
    if stored {
        fs::create_dir(root.join("pages")).unwrap();
        fs::write(&file, STORED_TEXT).unwrap();
    }
    let page = Page::default();
    let (runtime, _, app) = site(&page, &root, None).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    let _reads = AtRead::at_reads(&file, &[first, reopened]);
    Served::after(&root, miss(&app).await, reports.notes())
}

/// A cache miss of [`PAGE`] while a directory is under the staging name of
/// `part` of its page file.
async fn staging_name_taken(part: scratch::Part) -> Served {
    let root = crate::tests::support::root::TempRoot::new("static_reports_staging");
    let name = match part {
        scratch::Part::Html => PAGE_STAGING_NAME,
        scratch::Part::Metadata => METADATA_STAGING_NAME,
    };
    fs::create_dir_all(root.join("pages").join(name)).unwrap();
    let page = Page::default();
    let (runtime, _, app) = site(&page, &root, None).await;
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    Served::after(&root, miss(&app).await, reports.notes())
}

/// A route `/docs/:slug` whose prerendered values are `plain` and `index`.
fn docs() -> impl IntoView {
    let slugs = StaticRoute::new().prerender_params(|| async {
        let mut params = StaticParamsMap::new();
        params.insert("slug", vec!["plain".to_owned(), "index".to_owned()]);
        params
    });
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/docs/:slug") ssr=SsrMode::Static(slugs) view=|| "doc"/>
        </Routes></Router>
    }
}

/// What `try_generate` over [`docs`] left.
#[derive(Debug)]
struct NeverAdmitted {
    /// What `try_generate` returned.
    generated: Generated,
    /// The lines of the static runtime afterwards.
    reports: Vec<String>,
}

/// `try_generate` over [`docs`], whose path `/docs/index` cannot name the
/// file of a static page.
async fn never_admitted() -> NeverAdmitted {
    let root = crate::tests::support::root::TempRoot::new("static_reports_never_admitted");
    let (routes, generator) = crate::generate_route_list_with_ssg(docs);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
    let generated = Generated::of(&generator.try_generate(&options(&root)).await);
    NeverAdmitted {
        generated,
        reports: reports.notes(),
    }
}

/// A cache miss of [`PAGE`], served by an app function that renders it
/// without a `Router`, so that its render provides no route parameters, from
/// a listing that declares the regeneration of [`Page`].
async fn regeneration_without_route_parameters() -> Served {
    let root = crate::tests::support::root::TempRoot::new("static_reports_unavailable");
    let page = Page::default();
    let routes = crate::generate_route_list(move || page.view());
    let runtime = routes[0].runtime.clone();
    let reports = crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &runtime);
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
            .leptos_routes(routes, || PAGE_TEXT),
    )
    .await;
    Served::after(&root, miss(&app).await, reports.notes())
}

/// The page [`PAGE`] of `try_generate`, which renders with the status `404`.
fn missing_page() -> impl IntoView {
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/live") ssr=SsrMode::Static(StaticRoute::new())
                view=|| {
                    expect_context::<ResponseOptions>().set_status(StatusCode::NOT_FOUND);
                    "missing"
                }/>
        </Routes></Router>
    }
}

/// The path of [`overlong_page`]: `/pages/` and 251 times `a`, whose page
/// file is named longer than the file systems of the specifications hold.
fn overlong_path() -> String {
    format!("/pages/{}", "a".repeat(251))
}

/// The error of a name longer than the file system holds.
fn name_too_long() -> io::Error {
    io::Error::from_raw_os_error(rustix::io::Errno::NAMETOOLONG.raw_os_error())
}

/// The line of a failed generation of [`overlong_path`] with `error`.
fn overlong_failed(error: &dyn std::fmt::Display) -> String {
    format!("static generation of {} failed: {error}", overlong_path())
}

/// What the view of [`overlong_page`] sets in its `ResponseOptions`.
#[derive(Clone, Copy, Debug)]
enum View {
    /// Nothing.
    WithoutAStatus,
    /// The status `404`.
    WithTheStatus404,
}

/// A route `/pages/:slug` whose prerendered value is 251 times `a`, whose
/// view sets what `sets` says and counts its renders in `renders`.
fn overlong_page(renders: Arc<AtomicUsize>, sets: View) -> impl IntoView {
    let slugs = StaticRoute::new().prerender_params(|| async {
        let mut params = StaticParamsMap::new();
        params.insert("slug", vec!["a".repeat(251)]);
        params
    });
    view! {
        <Router><Routes fallback=|| "missing">
            <LeptosRoute path=path!("/pages/:slug") ssr=SsrMode::Static(slugs)
                view=move || {
                    renders.fetch_add(1, Ordering::SeqCst);
                    if let View::WithTheStatus404 = sets {
                        expect_context::<ResponseOptions>().set_status(StatusCode::NOT_FOUND);
                    }
                    "page"
                }/>
        </Routes></Router>
    }
}

/// What the site of [`overlong_page`] holds before `try_generate`.
#[derive(Clone, Copy, Debug)]
enum Site {
    /// The site root, with the directory `pages`.
    ThePagesDirectory,
    /// The site root, empty.
    AnEmptyRoot,
    /// The site root, with a regular file at the name `pages`.
    ARegularFileAtThePagesDirectory,
    /// Nothing at the path of the site root.
    NoRoot,
}

/// What `try_generate` of [`overlong_page`] returned and left.
#[derive(Debug, PartialEq, Eq)]
struct Startup {
    /// What `try_generate` returned.
    generated: Generated,
    renders: usize,
    /// The lines of the static runtime of the route.
    reports: Vec<String>,
}

/// `try_generate` over [`overlong_page`] with `view` in `site`, under a
/// policy opened for the site root when `bounded` holds.
async fn overlong_path_at_startup(site: Site, bounded: bool, view: View) -> Startup {
    let temp = crate::tests::support::root::TempRoot::new("static_reports_overlong");
    let root = match site {
        Site::NoRoot => temp.join("site"),
        _ => temp.to_path_buf(),
    };
    match site {
        Site::ThePagesDirectory => fs::create_dir(root.join("pages")).unwrap(),
        Site::ARegularFileAtThePagesDirectory => fs::write(root.join("pages"), "file").unwrap(),
        Site::AnEmptyRoot | Site::NoRoot => {}
    }
    let renders = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let renders = renders.clone();
        move || overlong_page(renders.clone(), view)
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
    if bounded {
        let policy = StaticRoutePolicy::open(
            root.as_path(),
            StaticStorageLimits::new(),
            StaticWorkLimits::new(),
        )
        .await
        .expect("the policy opens");
        policy
            .configure_generator(&generator)
            .expect("the policy binds");
    }
    let generated = Generated::of(&generator.try_generate(&options(&root)).await);
    Startup {
        generated,
        renders: renders.load(Ordering::SeqCst),
        reports: reports.notes(),
    }
}

/// What `try_generate` of [`overlong_page`] gives when the probe of the
/// names of its page file finds a name longer than the file system holds.
fn refused_before_its_render() -> Startup {
    Startup {
        generated: Generated::Error {
            completed: 0,
            failures: vec![(
                overlong_path(),
                PolicyErrorValue::Io(IoValue::os(rustix::io::Errno::NAMETOOLONG)),
            )],
        },
        renders: 0,
        reports: vec![overlong_failed(&name_too_long())],
    }
}

/// What `try_generate` of [`overlong_page`] gives when the publication of
/// its one render fails with an `io::Error` of the OS of `errno` and
/// `message`.
fn failed_after_its_render(errno: rustix::io::Errno, message: &str) -> Startup {
    Startup {
        generated: Generated::Error {
            completed: 0,
            failures: vec![(overlong_path(), PolicyErrorValue::Io(IoValue::os(errno)))],
        },
        renders: 1,
        reports: vec![overlong_failed(&message)],
    }
}

/// What an earlier process left at the page of [`missing_page`].
#[derive(Clone, Copy, Debug)]
enum Left {
    Nothing,
    /// The page, which it published.
    ThePage,
    /// A regular file at the name of the directory of the page.
    ARegularFileAtTheDirectory,
}

/// `try_generate` over [`missing_page`], after an earlier process left
/// `left`. The look of the generation for the stored page meets `look`. The
/// lines of the static runtime afterwards.
async fn error_render_at_startup(left: Left, look: AtRead) -> Vec<String> {
    let root = crate::tests::support::root::TempRoot::new("static_reports_startup_error");
    match left {
        Left::Nothing => {}
        Left::ThePage => publish(&options(&root), None, PAGE, "stored".to_owned())
            .await
            .unwrap(),
        Left::ARegularFileAtTheDirectory => fs::write(root.join("pages"), "stored").unwrap(),
    }
    let file = root.join("pages/live.html");
    let _reads = AtRead::at_reads(&file, &[look]);
    let (routes, generator) = crate::generate_route_list_with_ssg(missing_page);
    let reports =
        crate::checkpoint::watch_of(crate::checkpoint::Observed::Reported, &routes[0].runtime);
    let generated = generator.try_generate(&options(&root)).await;
    assert!(generated.is_ok(), "an error render does not fail the path");
    reports.notes()
}

lets_expect! {
    expect(run(move || failed_generation(waiting, failure))) as a_failed_generation {
        let failure = Failure::WriteFails;

        when nobody_waits {
            let waiting = Waiting::Nobody;
            to is_reported_once_with_its_page { equal(vec![WRITE_REFUSED.to_owned()]) }
        }
        when one_caller_waits {
            let waiting = Waiting::Callers(1);
            to is_reported_once_with_its_page { equal(vec![WRITE_REFUSED.to_owned()]) }
        }
        when two_callers_wait {
            let waiting = Waiting::Callers(2);
            to is_reported_once_with_its_page { equal(vec![WRITE_REFUSED.to_owned()]) }
        }
        when its_blocking_task_panics {
            let failure = Failure::BlockingTaskPanics;
            let waiting = Waiting::Callers(1);
            to names_the_failed_step { equal(vec![PUBLICATION_PANICKED.to_owned()]) }
        }
    }

    expect(run(error_render_of_a_published_page)) as an_error_render_of_a_page_its_generation_published {
        to is_reported_once { equal(vec![KEPT_PUBLISHED.to_owned()]) }
    }

    expect(run(move || refused_misses(between))) as cache_misses_refused_for_the_render_limit {
        let between = Between::Nothing;
        to are_reported_once { equal(vec![RENDERS_EXHAUSTED.to_owned()]) }

        when the_capacity_returns_between_them {
            let between = Between::TheCapacityReturns;
            to are_reported_once_per_episode { equal(vec![RENDERS_EXHAUSTED.to_owned(); 2]) }
        }
    }

    expect(run(unreadable_stored_page)) as a_stored_page_that_cannot_be_read {
        to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
        to is_reported_with_its_page { have(reports) equal(vec![UNSERVED.to_owned()]) }
    }

    expect(run(never_admitted)) as a_path_that_is_never_admitted {
        to fails_as_an_invalid_path {
            have(generated) equal(Generated::failed(
                1,
                vec![("/docs/index".to_owned(), PolicyErrorValue::InvalidPath)],
            ))
        }
        to is_reported_with_its_path { have(reports) equal(vec![NEVER_ADMITTED.to_owned()]) }
    }

    expect(run(move || error_render_at_startup(left, look))) as an_error_render_of_a_path_of_try_generate {
        let look = AtRead::Nothing;

        when an_earlier_process_published_the_page {
            let left = Left::ThePage;
            to is_reported_once { equal(vec![KEPT_PUBLISHED.to_owned()]) }
            when the_look_for_it_fails {
                let look = AtRead::ItFails;
                to reports_the_look_instead { equal(vec![LOOK_FAILED.to_owned()]) }
            }
            when the_task_of_the_look_for_it_panics {
                let look = AtRead::ItsTaskPanics;
                to reports_the_look_instead { equal(vec![LOOK_INCOMPLETE.to_owned()]) }
            }
        }
        when the_page_is_not_published {
            let left = Left::Nothing;
            to reports_nothing { equal(Vec::<String>::new()) }
        }
        when a_regular_file_is_at_the_name_of_the_directory_of_the_page {
            let left = Left::ARegularFileAtTheDirectory;
            to reports_nothing { equal(Vec::<String>::new()) }
        }
    }

    expect(run(move || overlong_path_at_startup(site, bounded, view))) as a_path_of_try_generate_whose_page_file_is_named_longer_than_the_file_system_holds {
        let site = Site::ThePagesDirectory;
        let bounded = false;
        let view = View::WithoutAStatus;

        to is_listed_and_reported_without_a_render { equal(refused_before_its_render()) }
        when its_view_sets_the_status_404 {
            let view = View::WithTheStatus404;
            to is_listed_and_reported_without_a_render { equal(refused_before_its_render()) }
        }
        when a_policy_binds_the_generator {
            let bounded = true;
            to is_listed_and_reported_without_a_render { equal(refused_before_its_render()) }
        }
        when the_site_root_has_no_directory_of_the_page {
            let site = Site::AnEmptyRoot;
            to is_listed_and_reported_without_a_render { equal(refused_before_its_render()) }
        }
        when a_regular_file_is_at_the_name_of_the_directory_of_the_page {
            let site = Site::ARegularFileAtThePagesDirectory;
            to renders_the_page_and_lists_its_failed_publication { equal(failed_after_its_render(rustix::io::Errno::NOTDIR, "Not a directory (os error 20)")) }
        }
        when the_site_root_is_not_made_yet {
            let site = Site::NoRoot;
            to is_listed_and_reported_without_a_render { equal(refused_before_its_render()) }
        }
    }

    expect(run(regeneration_without_route_parameters)) as a_route_that_declares_regeneration {
        when its_parameters_are_unavailable {
            to serves_the_page { have(status) equal(StatusCode::OK), have(body.clone()) equal(Body::ThePage) }
            to reports_that_regeneration_is_inactive { have(reports) equal(vec![REGENERATION_UNAVAILABLE.to_owned()]) }
        }
    }

    expect(run(move || requested(stored, first, reopened))) as a_request_for_a_static_page {
        let stored = false;
        let first = AtRead::Nothing;
        let reopened = AtRead::Nothing;

        to serves_the_page_it_published { have(status) equal(StatusCode::OK), have(body.clone()) equal(Body::ThePage), have(file.clone()) equal(PageFile::TheBodyOfTheAnswer) }
        to reports_nothing { have(reports) equal(Vec::<String>::new()) }
        when the_published_file_is_removed_before_it_is_read {
            let reopened = AtRead::TheFileIsRemoved;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_missing_page_once { have(reports) equal(vec![UNSERVED_AFTER_PUBLICATION.to_owned()]) }
        }
        when the_read_of_the_published_page_fails {
            let reopened = AtRead::ItFails;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_read_once { have(reports) equal(vec![UNSERVED.to_owned()]) }
        }
        when the_task_of_the_read_of_the_published_page_panics {
            let reopened = AtRead::ItsTaskPanics;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_read_once { have(reports) equal(vec![UNSERVED_INCOMPLETE.to_owned()]) }
        }
        when the_published_page_no_longer_matches_its_metadata_when_it_is_read {
            let reopened = AtRead::TheFileIsOverwritten;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_read_once { have(reports) equal(vec![UNSERVED_INCONSISTENT.to_owned()]) }
        }
        when the_page_is_stored {
            let stored = true;
            to serves_the_stored_page { have(status) equal(StatusCode::OK), have(body.clone()) equal(Body::TheStoredPage) }
            to reports_nothing { have(reports) equal(Vec::<String>::new()) }
            when its_read_fails {
                let first = AtRead::ItFails;
                to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
                to reports_the_read_once { have(reports) equal(vec![UNSERVED.to_owned()]) }
            }
            when the_task_of_its_read_panics {
                let first = AtRead::ItsTaskPanics;
                to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
                to reports_the_read_once { have(reports) equal(vec![UNSERVED_INCOMPLETE.to_owned()]) }
            }
        }
    }

    expect(run(move || staging_name_taken(part))) as a_generation_whose_staging_name_another_entry_takes {
        when it_is_the_name_of_the_page {
            let part = scratch::Part::Html;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_entry { have(reports) equal(vec![PAGE_STAGING_NAME_TAKEN.to_owned()]) }
        }
        when it_is_the_name_of_the_metadata {
            let part = scratch::Part::Metadata;
            to fails { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            to reports_the_entry { have(reports) equal(vec![METADATA_STAGING_NAME_TAKEN.to_owned()]) }
        }
    }
}
