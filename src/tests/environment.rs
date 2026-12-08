//! The contexts of the adapter that application code sees, by the kind of
//! entry point that runs it and by the entry point.
//!
//! The probe [`seen`] looks for each context of [`Seen`], in that order. The
//! application of each row records what the probe finds in its
//! `additional_context` callback, in its `app_fn` (the view of a page), and
//! in the `prerender_params` of its static route.
//!
//! [`redirected`] observes which function the server redirect of a page is,
//! by the response to a page that renders a `<Redirect/>` of the router.

use crate::tests::support::{
    self,
    http::{Call, Snapshot, have_header, have_status},
    root::TempRoot,
};
use crate::{LeptosRoutes, NtexRouteListing};
use futures::{StreamExt, channel::mpsc};
use leptos::config::LeptosOptions;
use leptos::prelude::*;
use leptos_meta::ServerMetaContext;
use leptos_router::{
    Method, SsrMode,
    components::{Redirect, Route, Router, Routes, ServerRedirectFunction},
    location::RequestUrl,
    path,
    static_routes::{StaticParamsMap, StaticRoute},
};
use lets_expect::lets_expect;
use ntex::web::{App, test};
use server_fn::{ServerFnError, redirect::REDIRECT_HEADER};
use std::sync::{Arc, Mutex};

/// A context of the adapter that application code can see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// `RequestUrl`.
    Url,
    /// `ServerMetaContext`.
    Meta,
    /// `ResponseOptions`.
    Options,
    /// `Request`.
    Req,
    /// The server redirect of the router, `ServerRedirectFunction`.
    Redirect,
    /// The nonce that `use_nonce` reads.
    Nonce,
    /// The `Method` with its value.
    Method(Method),
    /// `IslandsRouterNavigation`.
    Islands,
    /// `PrefetchLazyFn`.
    Prefetch,
    /// The `ConnectionScope` of a server function.
    Connection,
}

/// The contexts of [`Seen`] that the current Owner gives, in that order.
fn seen() -> Vec<Seen> {
    let mut seen = Vec::new();
    if use_context::<RequestUrl>().is_some() {
        seen.push(Seen::Url);
    }
    if use_context::<ServerMetaContext>().is_some() {
        seen.push(Seen::Meta);
    }
    if use_context::<crate::ResponseOptions>().is_some() {
        seen.push(Seen::Options);
    }
    if use_context::<crate::Request>().is_some() {
        seen.push(Seen::Req);
    }
    if use_context::<ServerRedirectFunction>().is_some() {
        seen.push(Seen::Redirect);
    }
    if leptos::nonce::use_nonce().is_some() {
        seen.push(Seen::Nonce);
    }
    if let Some(method) = use_context::<Method>() {
        seen.push(Seen::Method(method));
    }
    if use_context::<leptos::hydration::IslandsRouterNavigation>().is_some() {
        seen.push(Seen::Islands);
    }
    if use_context::<leptos::PrefetchLazyFn>().is_some() {
        seen.push(Seen::Prefetch);
    }
    if use_context::<crate::server_fn::websocket::ConnectionScope>().is_some() {
        seen.push(Seen::Connection);
    }
    seen
}

/// Where application code ran the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Point {
    /// The `additional_context` callback.
    Callback,
    /// The `app_fn` of a page.
    View,
    /// The `prerender_params` of a static route.
    Params,
}

/// What the probe found at a point.
type Observation = (Point, Vec<Seen>);

/// What the probe found, at each point where application code ran it, in
/// the order of the runs.
#[derive(Clone, Debug, Default)]
struct Log(Arc<Mutex<Vec<Observation>>>);

impl Log {
    /// Records what the probe finds at `point`.
    fn record(&self, point: Point) {
        self.0.lock().unwrap().push((point, seen()));
    }

    /// Forgets what was recorded.
    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    /// What was recorded, with the outcome of the `regeneration` of the row.
    fn observations(&self, regeneration: Result<(), String>) -> Observations {
        Observations {
            seen: self.0.lock().unwrap().clone(),
            regeneration,
        }
    }
}

/// What the probe found, in the order of the runs.
#[derive(Debug)]
struct Observations {
    seen: Vec<Observation>,
    /// The first step of the regeneration of the row that did not happen,
    /// as `Err` with its message; `Ok(())` for a row without one.
    regeneration: Result<(), String>,
}

impl Observations {
    /// What the probe found in run `n` at `point`, counted from `0`.
    fn at(&self, point: Point, n: usize) -> Option<Vec<Seen>> {
        self.seen
            .iter()
            .filter(|(at, _)| *at == point)
            .nth(n)
            .map(|(_, seen)| seen.clone())
    }

    /// What the probe found in run `n` of the callback.
    fn callback(&self, n: usize) -> Option<Vec<Seen>> {
        self.at(Point::Callback, n)
    }

    /// What the probe found in run `n` of the `app_fn` of a page.
    fn view(&self, n: usize) -> Option<Vec<Seen>> {
        self.at(Point::View, n)
    }

    /// [`Self::callback`], or the `Err` of the regeneration of the row.
    fn regenerated_callback(&self, n: usize) -> Result<Option<Vec<Seen>>, String> {
        self.regeneration.clone().map(|()| self.callback(n))
    }

    /// [`Self::view`], or the `Err` of the regeneration of the row.
    fn regenerated_view(&self, n: usize) -> Result<Option<Vec<Seen>>, String> {
        self.regeneration.clone().map(|()| self.view(n))
    }

    /// What the probe found in run `n` of `prerender_params`.
    fn params(&self, n: usize) -> Option<Vec<Seen>> {
        self.at(Point::Params, n)
    }
}

/// The server function of the rows of [`Entry::ServerFnAtRequestPath`] and
/// [`Entry::ServerFnAtRegisteredPath`].
#[server(name = EnvironmentProbe, prefix = "/environment", endpoint = "probe", server = crate::NtexServerFnBackend)]
async fn environment_probe() -> Result<(), ServerFnError> {
    Ok(())
}

/// A mode of a listing other than `SsrMode::Static`.
#[derive(Clone, Copy, Debug)]
enum Mode {
    OutOfOrder,
    PartiallyBlocked,
    InOrder,
    Async,
}

impl Mode {
    fn ssr_mode(self) -> SsrMode {
        match self {
            Mode::OutOfOrder => SsrMode::OutOfOrder,
            Mode::PartiallyBlocked => SsrMode::PartiallyBlocked,
            Mode::InOrder => SsrMode::InOrder,
            Mode::Async => SsrMode::Async,
        }
    }
}

/// A `render_app_*` builder that takes `additional_context`.
#[derive(Clone, Copy, Debug)]
enum Builder {
    /// `render_app_to_stream_with_context`.
    Stream,
    /// `render_app_to_stream_with_context_and_replace_blocks`, with
    /// `replace_blocks`.
    StreamReplacingBlocks,
    /// `render_app_to_stream_in_order_with_context`.
    InOrder,
    /// `render_app_async_with_context`.
    Async,
}

/// The entry point of a row.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// The route that `LeptosRoutes` registers for a listing of the mode at
    /// `/page` for the method.
    ListedRoute(Mode, Method),
    /// The route of the builder for `GET`, that the application registers
    /// with `App::route` at `/page`.
    BuilderRoute(Builder),
    /// `handle_response_inner` for a `GET` request to `/page`.
    HandleResponseInner,
    /// The shell of `file_and_error_handler_with_context` for a `GET`
    /// request to `/missing`.
    Shell,
    /// `try_generate` of the static route `/static/:id`, whose parameter
    /// `id` takes the value `a`, then one regeneration of the work that it
    /// started.
    StaticStartup,
    /// The route of the static listing `/static/:id` for the method, for a
    /// request with that method to `/static/a` without a stored page, then
    /// one regeneration of the work that it started.
    StaticMiss(Method),
    /// `file_and_error_handler_with_context` for a `GET` request to
    /// `/file.txt`, a file under its site root.
    FoundFile,
    /// The same request with `Accept-Encoding: identity;q=0,*;q=0`, which
    /// the file has no representation for.
    NotAcceptableFile,
    /// The walk of `generate_route_list_with_exclusions_and_ssg_and_context`.
    Walk,
    /// The route of `handle_server_fns_with_context` for the request of
    /// [`environment_probe`].
    ServerFnAtRequestPath,
    /// The route that `LeptosRoutes` registers at the path of
    /// [`environment_probe`], for its request.
    ServerFnAtRegisteredPath,
}

/// The application of the static rows: the static route `/static/:id`.
fn static_app(log: Log, regenerations: Regenerations) -> impl IntoView {
    log.record(Point::View);
    let params = log.clone();
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/static/:id")
                    ssr=SsrMode::Static(
                        StaticRoute::new()
                            .prerender_params(move || {
                                params.record(Point::Params);
                                async {
                                    let mut map = StaticParamsMap::new();
                                    map.insert("id", vec!["a".to_owned()]);
                                    map
                                }
                            })
                            .regenerate(move |_| regenerations.subscribe()),
                    )
                    view=|| "static"
                />
            </Routes>
        </Router>
    }
}

/// The streams of the regenerations of the static route: each subscription
/// reports each poll of its stream on `polled`, and yields an item for each
/// trigger sent to it.
#[derive(Clone)]
struct Regenerations {
    polled: mpsc::UnboundedSender<()>,
    triggers: Arc<Mutex<Vec<mpsc::UnboundedSender<()>>>>,
}

impl Regenerations {
    fn subscribe(&self) -> impl futures::Stream<Item = ()> + Send + use<> {
        let (trigger, triggered) = mpsc::unbounded();
        self.triggers.lock().unwrap().push(trigger);
        futures::stream::unfold(
            (self.polled.clone(), triggered),
            |(polled, mut triggered)| async move {
                let _ = polled.unbounded_send(());
                triggered.next().await.map(|()| ((), (polled, triggered)))
            },
        )
    }

    fn trigger(&self) {
        for trigger in self.triggers.lock().unwrap().iter() {
            let _ = trigger.unbounded_send(());
        }
    }
}

/// Options with the site root `root`.
fn options(root: &TempRoot) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("environment")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build()
}

/// What the probe found for a request to `entry`, with the header
/// `Islands-Router` of the value `islands` when it is there.
fn observe(entry: Entry, islands: Option<&'static str>) -> Observations {
    support::runtime::run(move || observed(entry, islands))
}

async fn observed(entry: Entry, islands: Option<&'static str>) -> Observations {
    let log = Log::default();
    let callback = {
        let log = log.clone();
        move || log.record(Point::Callback)
    };
    let page = {
        let log = log.clone();
        move || {
            log.record(Point::View);
            "page"
        }
    };
    let request = |method: ntex::http::Method, uri: &str| {
        let request = test::TestRequest::default().method(method).uri(uri);
        if let Some(value) = islands {
            request.header("Islands-Router", value)
        } else {
            request
        }
    };
    let regeneration = match entry {
        Entry::ListedRoute(mode, method) => {
            let listing =
                NtexRouteListing::new("/page".to_owned(), mode.ssr_mode(), [method], vec![]);
            let app = test::init_service(App::new().leptos_routes_with_context(
                vec![listing],
                callback,
                page,
            ))
            .await;
            let method = crate::render::ntex_method(method);
            let _ = test::read_body(
                test::call_service(&app, request(method, "/page").to_request()).await,
            )
            .await;
            Ok(())
        }
        Entry::BuilderRoute(builder) => {
            let route = match builder {
                Builder::Stream => crate::render_app_to_stream_with_context::<_, (), ()>(
                    callback,
                    page,
                    Method::Get,
                ),
                Builder::StreamReplacingBlocks => {
                    crate::render_app_to_stream_with_context_and_replace_blocks::<_, (), ()>(
                        callback,
                        page,
                        Method::Get,
                        true,
                    )
                }
                Builder::InOrder => crate::render_app_to_stream_in_order_with_context::<_, (), ()>(
                    callback,
                    page,
                    Method::Get,
                ),
                Builder::Async => {
                    crate::render_app_async_with_context::<_, (), ()>(callback, page, Method::Get)
                }
            };
            let app = test::init_service(App::new().route("/page", route)).await;
            let _ = test::read_body(
                test::call_service(&app, request(ntex::http::Method::GET, "/page").to_request())
                    .await,
            )
            .await;
            Ok(())
        }
        Entry::HandleResponseInner => {
            let response = crate::handle_response_inner(
                callback,
                page,
                request(ntex::http::Method::GET, "/page").to_http_request(),
                ntex::http::Payload::None,
                crate::render::async_stream_builder,
            )
            .await;
            drop(response);
            Ok(())
        }
        Entry::Shell | Entry::FoundFile | Entry::NotAcceptableFile => {
            let root = TempRoot::new("environment_files");
            std::fs::write(root.path().join("file.txt"), "file").unwrap();
            let app = test::init_service(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
                    .route(
                        "/{tail}*",
                        crate::file_and_error_handler_with_context::<_, (), ()>(
                            callback,
                            move |_| page(),
                        ),
                    ),
            )
            .await;
            let request = match entry {
                Entry::Shell => request(ntex::http::Method::GET, "/missing"),
                Entry::FoundFile => request(ntex::http::Method::GET, "/file.txt"),
                _ => request(ntex::http::Method::GET, "/file.txt")
                    .header("Accept-Encoding", "identity;q=0,*;q=0"),
            };
            let _ = test::read_body(test::call_service(&app, request.to_request()).await).await;
            Ok(())
        }
        Entry::StaticStartup | Entry::StaticMiss(_) => {
            let root = TempRoot::new("environment_static");
            let (polled, mut polls) = mpsc::unbounded();
            let regenerations = Regenerations {
                polled,
                triggers: Arc::default(),
            };
            let app_fn = {
                let log = log.clone();
                let regenerations = regenerations.clone();
                move || static_app(log.clone(), regenerations.clone())
            };
            let (routes, generator) =
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    app_fn.clone(),
                    None,
                    callback.clone(),
                );
            log.clear();
            // The application stays registered until the regeneration has
            // finished its pass.
            let _app = if let Entry::StaticMiss(method) = entry {
                drop(generator);
                let mut routes = routes;
                for route in &mut routes {
                    route.methods = vec![method];
                }
                let app = test::init_service(
                    App::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options(&root)))
                        .leptos_routes_with_context(routes, callback, app_fn),
                )
                .await;
                let method = crate::render::ntex_method(method);
                let _ = test::read_body(
                    test::call_service(&app, request(method, "/static/a").to_request()).await,
                )
                .await;
                Some(app)
            } else {
                generator
                    .try_generate(&options(&root))
                    .await
                    .expect("static generation");
                None
            };
            // The stream of the regeneration waits for its trigger, and is
            // polled again once the regeneration has finished its pass.
            async {
                support::runtime::happened("the regeneration polls its stream", polls.next())
                    .await?
                    .expect("the row holds a sender of the polls");
                regenerations.trigger();
                support::runtime::happened(
                    "the regeneration polls its stream again after its trigger",
                    polls.next(),
                )
                .await?
                .expect("the row holds a sender of the polls");
                Ok::<_, String>(())
            }
            .await
        }
        Entry::Walk => {
            let _ = crate::generate_route_list_with_exclusions_and_ssg_and_context(
                page, None, callback,
            );
            Ok(())
        }
        Entry::ServerFnAtRequestPath | Entry::ServerFnAtRegisteredPath => {
            let app = match entry {
                Entry::ServerFnAtRequestPath => {
                    test::init_service(
                        App::new().service(
                            ntex::web::resource("/environment/probe")
                                .route(crate::handle_server_fns_with_context(callback)),
                        ),
                    )
                    .await
                }
                _ => {
                    test::init_service(App::new().leptos_routes_with_context(
                        vec![],
                        callback,
                        page,
                    ))
                    .await
                }
            };
            let _ = test::read_body(
                test::call_service(
                    &app,
                    test::TestRequest::post()
                        .uri("/environment/probe")
                        .to_request(),
                )
                .await,
            )
            .await;
            Ok(())
        }
    };
    log.observations(regeneration)
}

lets_expect! {
    expect(observe(entry, islands)) as the_contexts_that_application_code_sees {
        let islands = None;

        when the_entry_renders_a_page {
            when it_is_a_route_of_leptos_routes_for_get {
                let entry = Entry::ListedRoute(Mode::OutOfOrder, Method::Get);
                to give_the_callback_the_contexts_of_a_page_with_get {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
            }
            when it_is_a_route_of_leptos_routes_for_post {
                let entry = Entry::ListedRoute(Mode::OutOfOrder, Method::Post);
                to give_the_callback_the_contexts_of_a_page_with_post {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Post), Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_with_post {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Post), Seen::Prefetch]))
                }
            }
            when it_is_a_partially_blocked_route_of_leptos_routes_for_get {
                let entry = Entry::ListedRoute(Mode::PartiallyBlocked, Method::Get);
                to give_the_callback_the_contexts_of_a_page_with_get {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
            }
            when it_is_an_in_order_route_of_leptos_routes_for_get {
                let entry = Entry::ListedRoute(Mode::InOrder, Method::Get);
                to give_the_callback_the_contexts_of_a_page_with_get {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
            }
            when it_is_an_async_route_of_leptos_routes_for_get {
                let entry = Entry::ListedRoute(Mode::Async, Method::Get);
                to give_the_callback_the_contexts_of_a_page_with_get {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
                }
            }
            when it_is_a_route_of_a_builder_registered_with_app_route {
                let entry = Entry::BuilderRoute(Builder::Stream);
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_a_route_of_the_builder_that_replaces_blocks {
                let entry = Entry::BuilderRoute(Builder::StreamReplacingBlocks);
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_a_route_of_the_in_order_builder {
                let entry = Entry::BuilderRoute(Builder::InOrder);
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_a_route_of_the_async_builder {
                let entry = Entry::BuilderRoute(Builder::Async);
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_handle_response_inner {
                let entry = Entry::HandleResponseInner;
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_page_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_the_shell_of_the_file_fallback {
                let entry = Entry::Shell;
                to give_the_callback_the_contexts_of_a_page_without_a_method {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
                to give_the_shell_the_contexts_of_a_page_without_a_method {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
                }
            }
            when it_is_the_static_generation_at_startup {
                let entry = Entry::StaticStartup;
                to give_the_callback_of_the_render_the_contexts_of_a_static_page_with_get {
                    have(callback(1)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                }
                to give_the_page_the_contexts_of_a_static_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                }
                when it_regenerates_the_page_that_it_started {
                    to give_the_callback_of_the_regeneration_the_contexts_of_a_static_page_with_get {
                        have(regenerated_callback(2)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                    }
                    to give_the_regenerated_page_the_contexts_of_a_static_page_with_get {
                        have(regenerated_view(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                    }
                }
            }
            when it_is_a_static_route_without_a_stored_page {
                let entry = Entry::StaticMiss(Method::Get);
                to give_the_callback_the_contexts_of_a_static_page_with_get {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                }
                to give_the_page_the_contexts_of_a_static_page_with_get {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                }
                when it_regenerates_the_page_that_it_started {
                    to give_the_callback_of_the_regeneration_the_contexts_of_a_static_page_with_get {
                        have(regenerated_callback(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                    }
                    to give_the_regenerated_page_the_contexts_of_a_static_page_with_get {
                        have(regenerated_view(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                    }
                }
                when the_route_is_listed_for_post {
                    let entry = Entry::StaticMiss(Method::Post);
                    to give_the_callback_the_contexts_of_a_static_page_with_get {
                        have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                    }
                    to give_the_page_the_contexts_of_a_static_page_with_get {
                        have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                    }
                    when it_regenerates_the_page_that_it_started {
                        to give_the_callback_of_the_regeneration_the_contexts_of_a_static_page_with_get {
                            have(regenerated_callback(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                        }
                        to give_the_regenerated_page_the_contexts_of_a_static_page_with_get {
                            have(regenerated_view(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                        }
                    }
                }
            }
        }

        when the_entry_serves_a_file {
            when the_file_is_found {
                let entry = Entry::FoundFile;
                to give_the_callback_the_request_and_its_options {
                    have(callback(0)) equal(Some(vec![Seen::Options, Seen::Req]))
                }
            }
            when the_file_has_no_acceptable_representation {
                let entry = Entry::NotAcceptableFile;
                to give_the_callback_the_request_and_its_options {
                    have(callback(0)) equal(Some(vec![Seen::Options, Seen::Req]))
                }
            }
        }

        when the_entry_runs_application_code_without_a_request {
            when it_is_the_walk_of_the_routes {
                let entry = Entry::Walk;
                to give_the_callback_an_empty_url_options_and_a_meta_context {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options]))
                }
            }
            when it_is_the_resolution_of_the_static_paths_at_startup {
                let entry = Entry::StaticStartup;
                to give_the_callback_an_empty_url_options_and_a_meta_context {
                    have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options]))
                }
                to give_the_parameters_an_empty_url_options_and_a_meta_context {
                    have(params(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options]))
                }
            }
        }

        when the_entry_dispatches_a_server_function {
            when it_is_the_route_at_the_path_of_the_request {
                let entry = Entry::ServerFnAtRequestPath;
                to give_the_callback_the_request_its_options_and_its_connection {
                    have(callback(0)) equal(Some(vec![Seen::Options, Seen::Req, Seen::Connection]))
                }
            }
            when it_is_the_route_at_the_registered_path_of_the_function {
                let entry = Entry::ServerFnAtRegisteredPath;
                to give_the_callback_the_request_its_options_and_its_connection {
                    have(callback(0)) equal(Some(vec![Seen::Options, Seen::Req, Seen::Connection]))
                }
            }
        }
    }
}

/// The application of [`redirected`]: the route `/page`, whose view is a
/// `<Redirect/>` of the router to `/target`.
fn redirecting_app() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/page") view=|| view! { <Redirect path="/target"/> } />
            </Routes>
        </Router>
    }
}

/// The response to a `GET /page` of [`redirecting_app`] under
/// `leptos_routes`, with `Accept: text/html`.
fn redirected() -> Snapshot {
    support::runtime::run(|| async {
        let listing = NtexRouteListing::new(
            "/page".to_owned(),
            SsrMode::OutOfOrder,
            [Method::Get],
            vec![],
        );
        let app =
            test::init_service(App::new().leptos_routes(vec![listing], redirecting_app)).await;
        support::http::call(&app, Call::get("/page").header("accept", "text/html")).await
    })
}

// The server redirect of a page is `redirect`: the response to a request
// with `Accept: text/html` is the one that the rustdoc of `redirect` gives
// for such a request.
lets_expect! {
    expect(redirected()) as a_page_that_renders_a_redirect_of_the_router {
        to answers_found_with_the_location {
            have_status(302),
            have_header("location", Some("/target")),
            have_header(REDIRECT_HEADER, None)
        }
    }
}

#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(observe(entry, islands)) as the_contexts_of_a_navigation_of_the_islands_router {
        let islands = Some("1");

        when it_is_a_route_of_leptos_routes_for_get {
            let entry = Entry::ListedRoute(Mode::OutOfOrder, Method::Get);
            to give_the_callback_no_navigation_of_the_islands_router {
                have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Prefetch]))
            }
            to give_the_page_the_navigation_of_the_islands_router {
                have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get), Seen::Islands, Seen::Prefetch]))
            }
        }
        when it_is_the_shell_of_the_file_fallback {
            let entry = Entry::Shell;
            to give_the_callback_no_navigation_of_the_islands_router {
                have(callback(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Prefetch]))
            }
            to give_the_shell_the_navigation_of_the_islands_router {
                have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Islands, Seen::Prefetch]))
            }
        }
        when it_is_a_static_route_without_a_stored_page {
            let entry = Entry::StaticMiss(Method::Get);
            let islands = Some("true");
            to give_the_page_no_navigation_of_the_islands_router {
                have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
            }
            when it_regenerates_the_page_that_it_started {
                to give_the_regenerated_page_no_navigation_of_the_islands_router {
                    have(regenerated_view(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                }
            }
            when the_value_is_not_the_one_that_the_client_sends {
                let islands = Some("1");
                to give_the_page_no_navigation_of_the_islands_router {
                    have(view(0)) equal(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)]))
                }
                when it_regenerates_the_page_that_it_started {
                    to give_the_regenerated_page_no_navigation_of_the_islands_router {
                        have(regenerated_view(1)) equal(Ok(Some(vec![Seen::Url, Seen::Meta, Seen::Options, Seen::Req, Seen::Redirect, Seen::Nonce, Seen::Method(Method::Get)])))
                    }
                }
            }
        }
    }
}
