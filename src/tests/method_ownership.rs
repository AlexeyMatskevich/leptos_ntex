//! Which route answers a request to the path of a route that the adapter
//! mounts, by the method of the request and by the route that the
//! application registers beside it.
//!
//! The application answers [`DEFAULT`] from its default service and, when it
//! registers a route of its own, [`OWN`] from that route, which takes `PUT`, a
//! method that no class lists. Each listing of [`Class::listings`] is
//! registered at `/page`, in an application of its own, by `LeptosRoutes` on
//! the `App` and on a `ServiceConfig`; `register_leptos_routes` calls the
//! second (`src/leptos_routes.rs`, its body
//! `cfg.leptos_routes(paths, app_fn)`). The listings are of each mode of `SsrMode` that [`mode_name`]
//! names. The route of a mode that the adapter does not render is specified
//! by `unsupported_mode_route` in `src/render.rs`. A static page answers its
//! listed methods with the `500` of an application without `LeptosOptions`,
//! which the rustdoc of `LeptosRoutes` describes, and the package scope
//! answers a path without a file with `404`: both are the answers of their
//! handlers. The routes of the path of a server function are specified in
//! `server_fn_http.rs`
//! (`a_handler_of_the_application_for_another_method_of_the_path_of_a_function`).
//! The listings of this table are for `GET` and for `POST`.
//!
//! The second table builds a resource with `entry::resource` for each value
//! of `Unlisted` and each set of routes, beside a route of the application
//! for `PUT` at its path registered after it.
//!
//! The third table registers a route of ntex for `GET` by each method of
//! ntex that registers a route and asks it for `PUT`.
//!
//! The fourth table mounts with `App::route`, beside the default service
//! that answers [`DEFAULT`], the route of each builder of [`builder_route`]
//! for each variant of `leptos_router::Method`. [`builder_names`] takes the
//! builders from the names of the class `ApplicationRoute` of the public
//! surface, less those of [`NOT_BUILDERS`].

use crate::entry::{Bound, Methods, Refusal, Reply, Unlisted};
use crate::tests::run_ntex;
use crate::tests::support::surface::{Runs, SURFACE};
use crate::{LeptosRoutes, NtexRouteListing};
use leptos::config::LeptosOptions;
use leptos_router::{Method as Listed, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::http::{Method, StatusCode};
use ntex::web::{App, DefaultError, HttpResponse, test};

/// The status of the default service of the application.
const DEFAULT: u16 = 418;
/// The status of the route that the application registers for `PUT`.
const OWN: u16 = 299;

/// The methods of the requests, in the order of the answers.
const METHODS: [&str; 8] = [
    "GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "PURGE",
];

/// A route that the adapter mounts.
#[derive(Clone, Copy, Debug)]
enum Class {
    /// A listing for `GET` of each mode of `SsrMode` that renders a page for
    /// each request.
    PageOfGet,
    /// A listing for `POST` of each mode of `SsrMode` that renders a page
    /// for each request.
    PageOfPost,
    /// A listing of `SsrMode::Static` for `GET`.
    StaticPageOfGet,
    /// A listing of `SsrMode::Static` for `POST`.
    StaticPageOfPost,
    /// `site_pkg_dir_service` for the directory `pkg`, asked for a path
    /// without a file.
    PackageFile,
}

/// The receiver of the registration of a listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Registration {
    App,
    ServiceConfig,
}

impl Registration {
    const BOTH: [Self; 2] = [Self::App, Self::ServiceConfig];
}

/// Where the route of the application lies against the path of the request.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// The path of the request.
    TheSamePath,
    /// The pattern that puts a parameter in place of the last segment.
    AParameter,
    /// The pattern that puts a tail match in place of the last segment.
    ATail,
}

/// Whether the application registers its route before or after the route
/// of the adapter.
#[derive(Clone, Copy, Debug)]
enum Order {
    Before,
    After,
}

/// The route that the application registers beside the route of the adapter.
type Own = Option<(Place, Order)>;

/// The status of the answer to a request of each method, in the order of
/// [`METHODS`].
type Statuses = Vec<(&'static str, u16)>;

impl Class {
    /// The path of the request, and the patterns of [`Place::AParameter`] and
    /// [`Place::ATail`] for it.
    fn paths(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::PackageFile => ("/pkg/app.js", "/pkg/{name}", "/pkg/{tail}*"),
            _ => ("/page", "/{name}", "/{tail}*"),
        }
    }

    /// The listings of this class at `/page`, one for each of its modes,
    /// each mounted in its own application; none for [`Class::PackageFile`].
    fn listings(self) -> Vec<NtexRouteListing> {
        let pages = || {
            vec![
                SsrMode::OutOfOrder,
                SsrMode::PartiallyBlocked,
                SsrMode::InOrder,
                SsrMode::Async,
            ]
        };
        let (modes, method) = match self {
            Self::PageOfGet => (pages(), Listed::Get),
            Self::PageOfPost => (pages(), Listed::Post),
            Self::StaticPageOfGet => (vec![SsrMode::Static(StaticRoute::new())], Listed::Get),
            Self::StaticPageOfPost => (vec![SsrMode::Static(StaticRoute::new())], Listed::Post),
            Self::PackageFile => return Vec::new(),
        };
        modes
            .into_iter()
            .map(|mode| NtexRouteListing::new("/page".to_owned(), mode, [method], Vec::new()))
            .collect()
    }
}

/// The name of `mode`. The match has no catch-all arm: a mode that `SsrMode`
/// gains fails to compile here, and [`Class::listings`] is then to be
/// reviewed for it.
fn mode_name(mode: &SsrMode) -> &'static str {
    match mode {
        SsrMode::OutOfOrder => "OutOfOrder",
        SsrMode::PartiallyBlocked => "PartiallyBlocked",
        SsrMode::InOrder => "InOrder",
        SsrMode::Async => "Async",
        SsrMode::Static(_) => "Static",
    }
}

fn page() -> impl leptos::IntoView {
    "page"
}

/// The route of the application: `PUT`, answered with [`OWN`].
fn own_route() -> ntex::web::Route<DefaultError> {
    ntex::web::route()
        .method(Method::PUT)
        .to(|| async { HttpResponse::build(StatusCode::from_u16(OWN).unwrap()).finish() })
}

/// The status of the answer to a request of each method of [`METHODS`] to
/// the path of `class`, from an application that registers `listing` on
/// `registration`, or the package scope for `None`, and its own route as
/// `own` says.
async fn answers(
    class: Class,
    listing: Option<NtexRouteListing>,
    registration: Registration,
    own: Own,
) -> Statuses {
    let (path, parameter, tail) = class.paths();
    let own = own.map(|(place, order)| {
        let pattern = match place {
            Place::TheSamePath => path,
            Place::AParameter => parameter,
            Place::ATail => tail,
        };
        (pattern, order)
    });
    let mut app = App::new().default_service(ntex::web::to(|| async {
        HttpResponse::build(StatusCode::from_u16(DEFAULT).unwrap()).finish()
    }));
    if let Some((pattern, Order::Before)) = own {
        app = app.route(pattern, own_route());
    }
    app = match (listing, registration) {
        (None, _) => app.service(crate::site_pkg_dir_service(
            &LeptosOptions::builder()
                .output_name("method_ownership")
                .site_root("/nonexistent-site-root-of-method-ownership")
                .site_pkg_dir("pkg")
                .build(),
        )),
        (Some(listing), Registration::App) => app.leptos_routes(vec![listing], page),
        (Some(listing), Registration::ServiceConfig) => app.configure(move |cfg| {
            cfg.leptos_routes(vec![listing], page);
        }),
    };
    if let Some((pattern, Order::After)) = own {
        app = app.route(pattern, own_route());
    }
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for method in METHODS {
        let request = test::TestRequest::with_uri(path)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let response = test::call_service(&app, request).await;
        answers.push((method, response.status().as_u16()));
        let _ = test::read_body(response).await;
    }
    answers
}

/// [`answers`] for each listing of [`Class::listings`] on each registration of
/// [`Registration::BOTH`], each named by its mode and its registration; for
/// [`Class::PackageFile`], which no registration of listings mounts, the one
/// application under [`Registration::App`].
async fn on_both_registrations(class: Class, own: Own) -> Vec<(String, Statuses)> {
    let mut all = Vec::new();
    if let Class::PackageFile = class {
        all.push((
            "the package scope".to_owned(),
            answers(class, None, Registration::App, own).await,
        ));
    }
    for listing in class.listings() {
        for registration in Registration::BOTH {
            let name = format!("{} on {registration:?}", mode_name(&listing.mode()));
            let statuses = answers(class, Some(listing.clone()), registration, own).await;
            all.push((name, statuses));
        }
    }
    all
}

/// That the answers of each application equal `expected`, naming the
/// applications whose answers differ.
fn each_equal(expected: Statuses) -> impl Fn(&Vec<(String, Statuses)>) -> AssertionResult {
    move |all| {
        let failures = all
            .iter()
            .filter(|(_, answers)| *answers != expected)
            .map(|(name, answers)| format!("{name}: {answers:?}, expected {expected:?}"))
            .collect::<Vec<_>>();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(failures))
        }
    }
}

/// The status of the answer of each route of the resources of
/// [`resource_answers`]: the `406` of [`Refusal::NotAcceptable`].
const ROUTE: u16 = 406;

/// The status of the answer of the route of [`Methods::Any`] of
/// [`Routes::GetAndHeadThenAny`] and of [`Routes::AnyThenGetAndHead`]: the
/// `404` of [`Refusal::NotFound`].
const ANY_ROUTE: u16 = 404;

/// The routes of a resource of [`resource_answers`], each answering
/// [`ROUTE`] but where a variant says otherwise.
#[derive(Clone, Copy, Debug)]
enum Routes {
    /// A route of [`Methods::GetAndHead`].
    GetAndHead,
    /// A route of [`Methods::Only`] `POST`.
    Post,
    /// A route of [`Methods::GetAndHead`], then a route of [`Methods::Only`]
    /// `POST`.
    GetAndHeadThenPost,
    /// A route of [`Methods::Any`].
    AnyMethod,
    /// A route of [`Methods::GetAndHead`], then a route of [`Methods::Any`]
    /// that answers [`ANY_ROUTE`].
    GetAndHeadThenAny,
    /// A route of [`Methods::Any`] that answers [`ANY_ROUTE`], then a route
    /// of [`Methods::GetAndHead`].
    AnyThenGetAndHead,
}

/// A route of `methods` that answers [`ROUTE`].
fn answering(methods: Methods) -> Bound<DefaultError> {
    crate::entry::plain_route(methods, |_, payload| async move {
        drop(payload);
        Reply::refused(Refusal::NotAcceptable, None)
    })
}

/// A route of `methods` that answers [`ANY_ROUTE`].
fn answering_any(methods: Methods) -> Bound<DefaultError> {
    crate::entry::plain_route(methods, |_, payload| async move {
        drop(payload);
        Reply::refused(Refusal::NotFound, None)
    })
}

/// The status and the `Allow` field of the answer to a request of each
/// method of [`METHODS`] to `/resource`, from an application whose default
/// service answers [`DEFAULT`] and which registers the resource of `routes`
/// and `unlisted` at that path, and then its own route for `PUT` there.
async fn resource_answers(
    routes: Routes,
    unlisted: Unlisted,
) -> Vec<(&'static str, u16, Option<String>)> {
    let routes = match routes {
        Routes::GetAndHead => vec![answering(Methods::GetAndHead)],
        Routes::Post => vec![answering(Methods::Only(Method::POST))],
        Routes::GetAndHeadThenPost => vec![
            answering(Methods::GetAndHead),
            answering(Methods::Only(Method::POST)),
        ],
        Routes::AnyMethod => vec![answering(Methods::Any)],
        Routes::GetAndHeadThenAny => {
            vec![answering(Methods::GetAndHead), answering_any(Methods::Any)]
        }
        Routes::AnyThenGetAndHead => {
            vec![answering_any(Methods::Any), answering(Methods::GetAndHead)]
        }
    };
    let app = App::new()
        .default_service(ntex::web::to(|| async {
            HttpResponse::build(StatusCode::from_u16(DEFAULT).unwrap()).finish()
        }))
        .service(crate::entry::resource("/resource", routes, unlisted))
        .route("/resource", own_route());
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for method in METHODS {
        let request = test::TestRequest::with_uri("/resource")
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let response = test::call_service(&app, request).await;
        let allow = response
            .headers()
            .get(ntex::http::header::ALLOW)
            .map(|value| value.to_str().unwrap().to_owned());
        answers.push((method, response.status().as_u16(), allow));
        let _ = test::read_body(response).await;
    }
    answers
}

/// That the answers of [`resource_answers`] equal `expected`, whose `Allow`
/// fields are written as `&'static str`.
fn answer(
    expected: Vec<(&'static str, u16, Option<&'static str>)>,
) -> impl Fn(&Vec<(&'static str, u16, Option<String>)>) -> AssertionResult {
    move |answers| {
        let expected = expected
            .iter()
            .map(|(method, status, allow)| (*method, *status, allow.map(str::to_owned)))
            .collect::<Vec<_>>();
        if *answers == expected {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "{answers:?}, expected {expected:?}"
            )]))
        }
    }
}

/// The status of the answer to a `POST` to `/resource`, whose body is
/// `chunks` chunks of 16 bytes, from an application whose payload limit of
/// server functions is 64 bytes and which registers there the resource of
/// [`Routes::GetAndHead`] and [`Unlisted::MethodNotAllowed`], and whether the
/// body was read to its end before the answer.
async fn body_of_an_unlisted_method(chunks: usize) -> (u16, bool) {
    use futures::StreamExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    let app = test::init_service(
        App::new()
            .state(crate::LeptosServerFnConfig::new().with_payload_limit(64))
            .service(crate::entry::resource(
                "/resource",
                vec![answering(Methods::GetAndHead)],
                Unlisted::MethodNotAllowed,
            )),
    )
    .await;
    let read = std::sync::Arc::new(AtomicBool::new(false));
    let observed = read.clone();
    let body = futures::stream::iter((0..chunks).map(|_| {
        Ok::<_, ntex::http::error::PayloadError>(ntex::util::Bytes::from(vec![b'a'; 16]))
    }))
    .chain(futures::stream::poll_fn(move |_| {
        observed.store(true, Ordering::SeqCst);
        std::task::Poll::Ready(None)
    }));
    let mut request = test::TestRequest::with_uri("/resource")
        .method(Method::POST)
        .to_request();
    request.replace_payload(ntex::http::Payload::Stream(Box::pin(body)));
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let _ = test::read_body(response).await;
    (status, read.load(Ordering::SeqCst))
}

/// The type whose method `route` registers the route of
/// [`ntex_route_answers`].
#[derive(Clone, Copy, Debug)]
enum RegisteredBy {
    /// `App::route`.
    App,
    /// `ServiceConfig::route`, in `App::configure`.
    ServiceConfig,
    /// `Scope::route`, in the scope `/scope` registered with `App::service`.
    Scope,
    /// `Resource::route`, in a resource registered with `App::service`.
    Resource,
}

/// The statuses of the answers to a `GET` and to a `PUT` to
/// `/scope/guarded` from an application whose default service answers
/// [`DEFAULT`] and which registers there, by `registered_by`, the route
/// `ntex::web::get()` that answers `200`.
async fn ntex_route_answers(registered_by: RegisteredBy) -> (u16, u16) {
    let get = || ntex::web::get().to(|| async { HttpResponse::Ok().finish() });
    let app = App::new().default_service(ntex::web::to(|| async {
        HttpResponse::build(StatusCode::from_u16(DEFAULT).unwrap()).finish()
    }));
    let app = match registered_by {
        RegisteredBy::App => app.route("/scope/guarded", get()),
        RegisteredBy::ServiceConfig => app.configure(move |cfg| {
            cfg.route("/scope/guarded", get());
        }),
        RegisteredBy::Scope => app.service(ntex::web::scope("/scope").route("/guarded", get())),
        RegisteredBy::Resource => app.service(ntex::web::resource("/scope/guarded").route(get())),
    };
    let app = test::init_service(app).await;
    let mut statuses = Vec::new();
    for method in [Method::GET, Method::PUT] {
        let request = test::TestRequest::with_uri("/scope/guarded")
            .method(method)
            .to_request();
        let response = test::call_service(&app, request).await;
        statuses.push(response.status().as_u16());
        let _ = test::read_body(response).await;
    }
    (statuses[0], statuses[1])
}

/// The names of the class `ApplicationRoute` of the public surface that the
/// fourth table leaves out.
const NOT_BUILDERS: [&str; 7] = [
    // Their routes are for the methods of listings.
    "LeptosRoutes",
    "register_leptos_routes",
    // They take no `leptos_router::Method`.
    "file_and_error_handler",
    "file_and_error_handler_with_context",
    "handle_server_fns",
    "handle_server_fns_with_context",
    // It builds no route.
    "handle_response_inner",
];

/// The route of the builder `name` of the public surface for `listed`, which
/// renders [`page`]; `None` for another name.
/// `render_app_to_stream_with_context_and_replace_blocks` is called with
/// `replace_blocks` set.
fn builder_route(name: &str, listed: Listed) -> Option<ntex::web::Route<DefaultError>> {
    Some(match name {
        "render_app_to_stream" => crate::render_app_to_stream(page, listed),
        "render_app_to_stream_in_order" => crate::render_app_to_stream_in_order(page, listed),
        "render_app_async" => crate::render_app_async(page, listed),
        "render_app_to_stream_with_context" => {
            crate::render_app_to_stream_with_context(|| {}, page, listed)
        }
        "render_app_to_stream_with_context_and_replace_blocks" => {
            crate::render_app_to_stream_with_context_and_replace_blocks(|| {}, page, listed, true)
        }
        "render_app_to_stream_in_order_with_context" => {
            crate::render_app_to_stream_in_order_with_context(|| {}, page, listed)
        }
        "render_app_async_with_context" => {
            crate::render_app_async_with_context(|| {}, page, listed)
        }
        _ => return None,
    })
}

/// The names of the class `ApplicationRoute` of the public surface less
/// those of [`NOT_BUILDERS`].
fn builder_names() -> Vec<&'static str> {
    SURFACE
        .iter()
        .filter(|(name, runs)| *runs == Runs::ApplicationRoute && !NOT_BUILDERS.contains(name))
        .map(|(name, _)| *name)
        .collect()
}

/// The status of the answer to a request of each method of [`METHODS`] to
/// `/<name>`, for each name of [`builder_names`], from an application whose
/// default service answers [`DEFAULT`] and which registers there with
/// `App::route` the route of [`builder_route`] for `name` and `listed`.
///
/// The table is written for the builders that take a `leptos_router::Method`:
/// a name of [`builder_names`] without a route of [`builder_route`], a name
/// of [`NOT_BUILDERS`] that is not of the class `ApplicationRoute` of the
/// public surface, and an empty [`builder_names`] are each an answer without
/// statuses, which says so.
async fn builder_answers(listed: Listed) -> Vec<(String, Statuses)> {
    // No catch-all arm: a variant that `leptos_router::Method` gains fails to
    // compile here, and the leaves of the fourth table, one for each
    // variant, are then to be reviewed for it.
    match listed {
        Listed::Get | Listed::Post | Listed::Put | Listed::Delete | Listed::Patch => {}
    }
    let review = |problem: String| {
        (
            format!(
                "{problem}; the table is written for the builders that take a `leptos_router::Method`"
            ),
            Vec::new(),
        )
    };
    let mut all = NOT_BUILDERS
        .iter()
        .filter(|name| {
            !SURFACE
                .iter()
                .any(|(row, runs)| row == *name && *runs == Runs::ApplicationRoute)
        })
        .map(|name| {
            review(format!(
                "{name}: left out, but not of the class `ApplicationRoute`"
            ))
        })
        .collect::<Vec<_>>();
    let names = builder_names();
    if names.is_empty() {
        all.push(review("no builder of the public surface".to_owned()));
    }
    let mut app = App::new().default_service(ntex::web::to(|| async {
        HttpResponse::build(StatusCode::from_u16(DEFAULT).unwrap()).finish()
    }));
    let mut built = Vec::new();
    for name in names {
        match builder_route(name, listed) {
            Some(route) => {
                app = app.route(&format!("/{name}"), route);
                built.push(name);
            }
            None => all.push(review(format!("{name}: no route of `builder_route`"))),
        }
    }
    let app = test::init_service(app).await;
    for name in built {
        let mut statuses = Vec::new();
        for method in METHODS {
            let request = test::TestRequest::with_uri(&format!("/{name}"))
                .method(Method::from_bytes(method.as_bytes()).unwrap())
                .to_request();
            let response = test::call_service(&app, request).await;
            statuses.push((method, response.status().as_u16()));
            let _ = test::read_body(response).await;
        }
        all.push((name.to_owned(), statuses));
    }
    all
}

lets_expect! {
    expect(run_ntex(on_both_registrations(class, own))) as the_route_that_answers_each_method {
        let own: Own = None;

        when the_path_is_a_page_of_get {
            let class = Class::PageOfGet;
            to is_the_page_for_get_and_head_and_the_default_service_otherwise {
                each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
        }

        when the_path_is_a_page_of_post {
            let class = Class::PageOfPost;
            to is_the_page_for_post_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
        }

        when the_path_is_a_static_page_of_get {
            let class = Class::StaticPageOfGet;
            to is_the_static_page_for_get_and_head_and_the_default_service_otherwise {
                each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 500), ("HEAD", 500), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
        }

        when the_path_is_a_static_page_of_post {
            let class = Class::StaticPageOfPost;
            to is_the_static_page_for_post_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 500), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
        }

        // A request to `/pkg/app.js` that no route of the scope of
        // `site_pkg_dir_service` takes goes to the default service of the
        // application, not to a route of the application registered after
        // the scope.
        when the_path_is_a_file_of_the_package_directory {
            let class = Class::PackageFile;
            to is_the_package_scope_for_get_and_head_and_the_default_service_otherwise {
                each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
            when the_application_routes_put_at_the_same_path_after_the_scope {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_still_the_default_service_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_scope {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_scope {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_still_the_default_service_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_scope {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_scope {
                let own: Own = Some((Place::ATail, Order::After));
                to is_still_the_default_service_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_scope {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_equal(vec![("GET", 404), ("HEAD", 404), ("POST", 418), ("PUT", 299), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
                }
            }
        }
    }

    expect(run_ntex(resource_answers(routes, unlisted))) as the_answer_of_a_resource_to_each_method {
        let unlisted = Unlisted::NextResource;

        when a_method_that_no_route_takes_passes_the_resource_by {
            when its_route_is_of_get {
                let routes = Routes::GetAndHead;
                to is_its_route_for_get_and_head_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", 418, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_route_is_of_post {
                let routes = Routes::Post;
                to is_its_route_for_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", 418, None), ("HEAD", 418, None), ("POST", ROUTE, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_routes_are_of_get_and_of_post {
                let routes = Routes::GetAndHeadThenPost;
                to is_its_routes_for_get_head_and_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_route_takes_any_method {
                let routes = Routes::AnyMethod;
                to is_its_route_for_every_method {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", ROUTE, None), ("DELETE", ROUTE, None), ("PATCH", ROUTE, None), ("OPTIONS", ROUTE, None), ("PURGE", ROUTE, None)])
                }
            }
            when its_routes_are_of_get_and_of_any_method {
                let routes = Routes::GetAndHeadThenAny;
                to is_its_first_route_for_get_and_head_and_its_route_of_any_method_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
            when its_routes_are_of_any_method_and_of_get {
                let routes = Routes::AnyThenGetAndHead;
                to is_its_route_of_any_method_for_every_method {
                    answer(vec![("GET", ANY_ROUTE, None), ("HEAD", ANY_ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
        }

        when a_method_that_no_route_takes_passes_the_resource_by_on_its_way_to_the_fallback {
            let unlisted = Unlisted::ToFallback;

            when its_route_is_of_get {
                let routes = Routes::GetAndHead;
                to is_its_route_for_get_and_head_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", 418, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_route_is_of_post {
                let routes = Routes::Post;
                to is_its_route_for_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", 418, None), ("HEAD", 418, None), ("POST", ROUTE, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_routes_are_of_get_and_of_post {
                let routes = Routes::GetAndHeadThenPost;
                to is_its_routes_for_get_head_and_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", 299, None), ("DELETE", 418, None), ("PATCH", 418, None), ("OPTIONS", 418, None), ("PURGE", 418, None)])
                }
            }
            when its_route_takes_any_method {
                let routes = Routes::AnyMethod;
                to is_its_route_for_every_method {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", ROUTE, None), ("DELETE", ROUTE, None), ("PATCH", ROUTE, None), ("OPTIONS", ROUTE, None), ("PURGE", ROUTE, None)])
                }
            }
            when its_routes_are_of_get_and_of_any_method {
                let routes = Routes::GetAndHeadThenAny;
                to is_its_first_route_for_get_and_head_and_its_route_of_any_method_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
            when its_routes_are_of_any_method_and_of_get {
                let routes = Routes::AnyThenGetAndHead;
                to is_its_route_of_any_method_for_every_method {
                    answer(vec![("GET", ANY_ROUTE, None), ("HEAD", ANY_ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
        }

        when a_method_that_no_route_takes_is_not_allowed {
            let unlisted = Unlisted::MethodNotAllowed;

            when its_route_is_of_get {
                let routes = Routes::GetAndHead;
                to is_its_route_for_get_and_head_and_a_405_that_allows_them_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", 405, Some("GET, HEAD")), ("PUT", 405, Some("GET, HEAD")), ("DELETE", 405, Some("GET, HEAD")), ("PATCH", 405, Some("GET, HEAD")), ("OPTIONS", 405, Some("GET, HEAD")), ("PURGE", 405, Some("GET, HEAD"))])
                }
            }
            when its_route_is_of_post {
                let routes = Routes::Post;
                to is_its_route_for_post_and_a_405_that_allows_it_otherwise {
                    answer(vec![("GET", 405, Some("POST")), ("HEAD", 405, Some("POST")), ("POST", ROUTE, None), ("PUT", 405, Some("POST")), ("DELETE", 405, Some("POST")), ("PATCH", 405, Some("POST")), ("OPTIONS", 405, Some("POST")), ("PURGE", 405, Some("POST"))])
                }
            }
            when its_routes_are_of_get_and_of_post {
                let routes = Routes::GetAndHeadThenPost;
                to is_its_routes_for_get_head_and_post_and_a_405_that_allows_them_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", 405, Some("GET, HEAD, POST")), ("DELETE", 405, Some("GET, HEAD, POST")), ("PATCH", 405, Some("GET, HEAD, POST")), ("OPTIONS", 405, Some("GET, HEAD, POST")), ("PURGE", 405, Some("GET, HEAD, POST"))])
                }
            }
            when its_route_takes_any_method {
                let routes = Routes::AnyMethod;
                to is_its_route_for_every_method {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ROUTE, None), ("PUT", ROUTE, None), ("DELETE", ROUTE, None), ("PATCH", ROUTE, None), ("OPTIONS", ROUTE, None), ("PURGE", ROUTE, None)])
                }
            }
            when its_routes_are_of_get_and_of_any_method {
                let routes = Routes::GetAndHeadThenAny;
                to is_its_first_route_for_get_and_head_and_its_route_of_any_method_otherwise {
                    answer(vec![("GET", ROUTE, None), ("HEAD", ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
            when its_routes_are_of_any_method_and_of_get {
                let routes = Routes::AnyThenGetAndHead;
                to is_its_route_of_any_method_for_every_method {
                    answer(vec![("GET", ANY_ROUTE, None), ("HEAD", ANY_ROUTE, None), ("POST", ANY_ROUTE, None), ("PUT", ANY_ROUTE, None), ("DELETE", ANY_ROUTE, None), ("PATCH", ANY_ROUTE, None), ("OPTIONS", ANY_ROUTE, None), ("PURGE", ANY_ROUTE, None)])
                }
            }
        }
    }

    expect(run_ntex(body_of_an_unlisted_method(chunks))) as the_body_of_a_request_that_a_resource_does_not_allow {
        let chunks = 2;
        to is_read_to_its_end_before_the_405 { equal((405, true)) }
        when it_exceeds_the_payload_limit_of_server_functions {
            let chunks = 8;
            to is_left_at_the_limit_before_the_405 { equal((405, false)) }
        }
    }

    // `entry::resource` relies on the guards of a route deciding whether
    // `Resource::route` takes a request inside the resource, and the routes
    // that an application registers with `App::route` rely on them deciding
    // whether the resource takes it.
    expect(run_ntex(ntex_route_answers(registered_by))) as a_put_to_a_route_of_ntex_for_get {
        when the_route_is_registered_by_app_route {
            let registered_by = RegisteredBy::App;
            to passes_its_resource_by { equal((200, 418)) }
        }
        when the_route_is_registered_by_service_config_route {
            let registered_by = RegisteredBy::ServiceConfig;
            to passes_its_resource_by { equal((200, 418)) }
        }
        when the_route_is_registered_by_scope_route {
            let registered_by = RegisteredBy::Scope;
            to passes_its_resource_by { equal((200, 418)) }
        }
        when the_route_is_registered_by_resource_route {
            let registered_by = RegisteredBy::Resource;
            to is_answered_405_by_its_resource { equal((200, 405)) }
        }
    }

    expect(run_ntex(builder_answers(listed))) as the_route_of_each_builder_registered_with_app_route {
        let listed = Listed::Get;
        to is_the_route_for_get_and_head_and_the_default_service_otherwise {
            each_equal(vec![("GET", 200), ("HEAD", 200), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
        }
        when it_is_built_for_post {
            let listed = Listed::Post;
            to is_the_route_for_post_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 200), ("PUT", 418), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
        }
        when it_is_built_for_put {
            let listed = Listed::Put;
            to is_the_route_for_put_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 418), ("PUT", 200), ("DELETE", 418), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
        }
        when it_is_built_for_delete {
            let listed = Listed::Delete;
            to is_the_route_for_delete_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 418), ("PUT", 418), ("DELETE", 200), ("PATCH", 418), ("OPTIONS", 418), ("PURGE", 418)])
            }
        }
        when it_is_built_for_patch {
            let listed = Listed::Patch;
            to is_the_route_for_patch_and_the_default_service_otherwise {
                each_equal(vec![("GET", 418), ("HEAD", 418), ("POST", 418), ("PUT", 418), ("DELETE", 418), ("PATCH", 200), ("OPTIONS", 418), ("PURGE", 418)])
            }
        }
    }
}
