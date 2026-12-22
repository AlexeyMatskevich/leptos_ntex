//! Which route answers a request to the path of a route that the adapter
//! mounts, by the method of the request and by the route that the
//! application registers beside it. The first table records the status and
//! the `Allow` field of each answer.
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
//! The listings of this table are for `GET`, for `POST` and for no method.
//!
//! The second table builds a resource with `entry::resource` for each value
//! of `Unlisted` and each set of routes, beside a route of the application
//! for `PUT` at its path registered after it. The table of
//! [`package_answers`] asks the package scope, beside the default service
//! and a route of the application at `/{tail}*` registered after it, for
//! paths that its prefix takes and for a path that only begins with the name
//! of its directory. The table of [`on_one_connection`] asks it over HTTP/1.1
//! for each value of `site_pkg_dir` of its area, with and without a default
//! service of the application, and reads the response that follows on the
//! same connection.
//!
//! The third table registers a route of ntex for `GET` in each form of
//! registration of ntex, asks it for `PUT`, and records the `Allow` field of
//! the answer.
//!
//! The fourth table mounts with `App::route`, beside the default service
//! that answers [`DEFAULT`], the route of each builder of [`builder_route`]
//! for each variant of `leptos_router::Method`. [`builder_names`] takes the
//! builders from the names of the class `ApplicationRoute` of the public
//! surface, less those of [`NOT_BUILDERS`].
//!
//! The fifth table registers the routes of `leptos_routes_service` and
//! `site_pkg_dir_service` in each place of [`Mount`], with a route of the
//! application for `GET` in the same place, beside each default service of
//! the application of [`ApplicationDefault`] (beside two of them for the
//! scope with a guard, as its level says), and asks each kind of path
//! with a method that its route takes and with one that it does not.
//!
//! The sixth table registers them in the scope `/app` for a listing with an
//! empty path, for `GET`, for `POST` and for `PUT` and `GET`, by each default
//! service of the scope and, under `file_and_error_handler`, with and without
//! a file of the site at `/app`, and asks `/app` with `GET`, `HEAD`, `POST`
//! and `PUT`. The stand marks each answer of the default service of the scope.
//!
//! The seventh table registers on a `ServiceConfig` listings for `POST` at
//! `/{id}/page` and for `GET` at `/app/page`, in this order, without a route
//! of the application at `/app/page` and with the route of the builder
//! `render_app_async` for `PATCH` there registered before and after them, by
//! each default service of the application of [`ApplicationDefault`], and
//! asks `/app/page` with `PUT` and `DELETE`.

use crate::entry::{Bound, Methods, Refusal, Reply, Unlisted};
use crate::tests::support::http::Taken;
use crate::tests::support::surface::{Runs, SURFACE};
use crate::tests::{Answered, FileLookup, support};
use crate::{LeptosRoutes, NtexRouteListing};
use leptos::config::LeptosOptions;
use leptos_router::{Method as Listed, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::http::{Method, StatusCode};
use ntex::web::{App, HttpResponse, test};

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
    /// A listing for no method of each mode of `SsrMode`.
    PageOfNoMethod,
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

/// What the answer to a request of each method shows of who answered, and
/// its body, in the order of [`METHODS`].
type Answers = Vec<(&'static str, Answered, Body)>;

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
        let static_page = || vec![SsrMode::Static(StaticRoute::new())];
        let (modes, methods) = match self {
            Self::PageOfGet => (pages(), vec![Listed::Get]),
            Self::PageOfPost => (pages(), vec![Listed::Post]),
            Self::StaticPageOfGet => (static_page(), vec![Listed::Get]),
            Self::StaticPageOfPost => (static_page(), vec![Listed::Post]),
            Self::PageOfNoMethod => ([pages(), static_page()].concat(), Vec::new()),
            Self::PackageFile => return Vec::new(),
        };
        modes
            .into_iter()
            .map(|mode| {
                NtexRouteListing::new("/page".to_owned(), mode, methods.clone(), Vec::new())
            })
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

/// The text of [`page`].
const PAGE_TEXT: &str = "Page Of The Application";

fn page() -> impl leptos::IntoView {
    PAGE_TEXT
}

/// The route of the application: `PUT`, answered with [`OWN`].
fn own_route() -> ntex::web::Route<()> {
    ntex::web::route()
        .method(Method::PUT)
        .to(|| async { HttpResponse::builder(StatusCode::from_u16(OWN).unwrap()).build() })
}

/// What the answer to a request of each method of [`METHODS`] to the path
/// of `class` shows of who answered, and its body, from an application that
/// registers `listing` on `registration`, or the package scope for `None`,
/// and its own route as `own` says.
async fn answers(
    class: Class,
    listing: Option<NtexRouteListing>,
    registration: Registration,
    own: Own,
) -> Answers {
    let (path, parameter, tail) = class.paths();
    let own = own.map(|(place, order)| {
        let pattern = match place {
            Place::TheSamePath => path,
            Place::AParameter => parameter,
            Place::ATail => tail,
        };
        (pattern, order)
    });
    // `LeptosRoutes` on an `App` takes no route registered before it, so
    // a route before the routes of the adapter goes through the
    // `ServiceConfig`.
    let mut app = match (listing, registration, own) {
        (Some(listing), Registration::App, own) if !matches!(own, Some((_, Order::Before))) => {
            App::new().leptos_routes(vec![listing], page)
        }
        (listing, _, own) => App::new().configure(move |cfg| {
            if let Some((pattern, Order::Before)) = own {
                cfg.route(pattern, own_route());
            }
            match listing {
                None => {
                    cfg.service(crate::site_pkg_dir_service(
                        &LeptosOptions::builder()
                            .output_name("method_ownership")
                            .site_root("/nonexistent-site-root-of-method-ownership")
                            .site_pkg_dir("pkg")
                            .build(),
                    ));
                }
                Some(listing) => {
                    cfg.leptos_routes(vec![listing], page);
                }
            }
        }),
    };
    if let Some((pattern, Order::After)) = own {
        app = app.route(pattern, own_route());
    }
    let app = test::init_service(app.default_service(ntex::web::to(|| async {
        HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
    })))
    .await;
    let mut answers = Vec::new();
    for method in METHODS {
        let request = test::TestRequest::with_uri(path)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let response = test::call_service(&app, request).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let body = Body::of(&test::read_body(response).await);
        answers.push((method, answered, body));
    }
    answers
}

/// [`answers`] for each listing of [`Class::listings`] on each registration of
/// [`Registration::BOTH`], each named by its mode and its registration; for
/// [`Class::PackageFile`], which no registration of listings mounts, the one
/// application under [`Registration::App`].
async fn on_both_registrations(class: Class, own: Own) -> Vec<(String, Answers)> {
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
fn each_equal<T: PartialEq + std::fmt::Debug>(
    expected: Vec<T>,
) -> impl Fn(&Vec<(String, Vec<T>)>) -> AssertionResult {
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

/// [`each_equal`] for [`Answers`].
fn each_answer(expected: Answers) -> impl Fn(&Vec<(String, Answers)>) -> AssertionResult {
    each_equal(expected)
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
fn answering(methods: Methods) -> Bound<(), ()> {
    crate::entry::plain_route(methods, |_, ()| async move {
        Reply::refused(Refusal::NotAcceptable, None)
    })
}

/// A route of `methods` that answers [`ANY_ROUTE`].
fn answering_any(methods: Methods) -> Bound<(), ()> {
    crate::entry::plain_route(methods, |_, ()| async move {
        Reply::refused(Refusal::NotFound, None)
    })
}

/// What the answer to a request of each method of [`METHODS`] to
/// `/resource` shows of who answered, and its body, from an application whose default
/// service answers [`DEFAULT`] and which registers the resource of `routes`
/// and `unlisted` at that path, and then its own route for `PUT` there.
async fn resource_answers(routes: Routes, unlisted: Unlisted) -> Answers {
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
            HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
        }))
        .service(crate::entry::resource(
            &crate::routes::NtexPattern::literal("/resource"),
            routes,
            unlisted,
        ))
        .route("/resource", own_route());
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for method in METHODS {
        let request = test::TestRequest::with_uri("/resource")
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let response = test::call_service(&app, request).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let body = Body::of(&test::read_body(response).await);
        answers.push((method, answered, body));
    }
    answers
}

/// That the answers of [`resource_answers`] or of [`package_answers`] equal
/// `expected`.
fn answer(expected: Answers) -> impl Fn(&Answers) -> AssertionResult {
    move |answers| {
        if *answers == expected {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "{answers:?}, expected {expected:?}"
            )]))
        }
    }
}

/// What answers the request of [`body_of_an_unlisted_method`].
#[derive(Clone, Copy, Debug)]
enum Refuser {
    /// The resource of [`Routes::GetAndHead`] and
    /// [`Unlisted::MethodNotAllowed`] at `/resource`.
    AResource,
    /// `site_pkg_dir_service` for the directory `pkg`, asked for
    /// `/pkg/app.js`, a path without a file.
    ThePackageScope,
    /// `site_pkg_dir_service` for the directory `pkg`, asked for `/pkg`, the
    /// path of the directory without a trailing `/`.
    TheDirectoryOfThePackageScope,
}

/// What the answer to a `POST` to the path of `refuser` shows of who
/// answered, whose
/// body is `chunks` chunks of 16 bytes and which has a `Connection` field
/// with the value `upgrade` when `upgrade` holds, from an application whose
/// payload limit of server functions is 64 bytes and which registers
/// `refuser`, and what the application took of that body by the time it
/// answered and while its answer was read. The test request builder of ntex sets the upgrade flag of the
/// head that `RequestHead::upgrade` reads for that field.
async fn body_of_an_unlisted_method(
    refuser: Refuser,
    chunks: usize,
    upgrade: bool,
) -> (Answered, Taken) {
    let app = App::new().with_config(
        ntex::web::WebAppConfig::new()
            .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(64)),
    );
    let (app, path) = match refuser {
        Refuser::AResource => (
            app.service(crate::entry::resource(
                &crate::routes::NtexPattern::literal("/resource"),
                vec![answering(Methods::GetAndHead)],
                Unlisted::MethodNotAllowed,
            )),
            "/resource",
        ),
        Refuser::ThePackageScope | Refuser::TheDirectoryOfThePackageScope => (
            app.service(crate::site_pkg_dir_service(
                &LeptosOptions::builder()
                    .output_name("method_ownership")
                    .site_root("/nonexistent-site-root-of-method-ownership")
                    .site_pkg_dir("pkg")
                    .build(),
            )),
            match refuser {
                Refuser::TheDirectoryOfThePackageScope => "/pkg",
                _ => "/pkg/app.js",
            },
        ),
    };
    let app = test::init_service(app).await;
    let mut request = test::TestRequest::with_uri(path).method(Method::POST);
    if upgrade {
        request = request.header(ntex::http::header::CONNECTION, "upgrade");
    }
    let request = request.to_request();
    assert_eq!(
        request.head().upgrade(),
        upgrade,
        "the request of body_of_an_unlisted_method has the upgrade flag exactly when `upgrade` holds"
    );
    let (answer, taken) = support::http::answered_to_a_body(&app, request, chunks).await;
    (Answered::of(&answer.head), taken)
}

/// What the answer to a request of each method of [`METHODS`] to `path`
/// shows of who answered, and its body, from an application whose default
/// service answers [`DEFAULT`] and which registers `site_pkg_dir_service`
/// for the directory `pkg`, whose site holds `pkg/app.js` with the text
/// [`PACKAGE_FILE`], and after it a route of every
/// method at `/{tail}*` that answers [`OWN`].
async fn package_answers(path: &'static str) -> Answers {
    let root = crate::tests::support::root::TempRoot::new("method_ownership_package");
    std::fs::create_dir(root.join("pkg")).unwrap();
    std::fs::write(root.join("pkg/app.js"), PACKAGE_FILE).unwrap();
    let app = test::init_service(
        App::new()
            .default_service(ntex::web::to(|| async {
                HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
            }))
            .service(crate::site_pkg_dir_service::<(), ()>(
                &LeptosOptions::builder()
                    .output_name("method_ownership")
                    .site_root(root.to_string_lossy().into_owned())
                    .site_pkg_dir("pkg")
                    .build(),
            ))
            .route(
                "/{tail}*",
                ntex::web::to(|| async {
                    HttpResponse::builder(StatusCode::from_u16(OWN).unwrap()).build()
                }),
            ),
    )
    .await;
    let mut answers = Vec::new();
    for method in METHODS {
        let request = test::TestRequest::with_uri(path)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let response = test::call_service(&app, request).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let body = Body::of(&test::read_body(response).await);
        answers.push((method, answered, body));
    }
    answers
}

/// The default service of the application of [`on_one_connection`].
#[derive(Clone, Copy, Debug)]
enum Fallback {
    /// None: the default service of ntex answers what reaches it.
    OfNtex,
    /// One that reads the body of the request to its end and answers
    /// [`DEFAULT`] with the body `default`.
    OfItsOwn,
}

/// A request of [`on_one_connection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    Get,
    Head,
    /// A `POST` whose body is [`POSTED`] bytes, with `content-length`.
    PostWithABody,
    /// A `POST` without a body and without `content-length`.
    PostWithoutABody,
}

/// The size of the body of [`Sent::PostWithABody`]: less than the payload
/// limit of server functions that the application of [`on_one_connection`]
/// keeps, [`crate::DEFAULT_PAYLOAD_LIMIT`].
const POSTED: usize = 1024 * 1024;

/// What a client reads on one HTTP/1.1 connection that carries a request
/// and after it `GET /next` with `connection: close`.
#[derive(Debug, PartialEq, Eq)]
struct OnTheConnection {
    sent: Sent,
    answered: Answered,
    /// The body of the answer; empty for an answer to `HEAD`.
    body: String,
    /// What the response that follows shows of who answered, and the bytes
    /// after its head; `None` when the connection carried no second
    /// response.
    next: Option<(Answered, String)>,
}

/// What a client reads by [`OnTheConnection`] on a connection of its own
/// for each request of `Sent` to `path`, in the order of `Sent`, from an
/// application that registers, in this order, `site_pkg_dir_service` for the
/// `site_pkg_dir` `site_pkg_dir`, a route at `/next` that answers `200` with
/// the body `next`, and the default service of `fallback`. The directory of
/// `site_pkg_dir` in the site holds `app.js`.
///
/// The area of the table: the spellings of `site_pkg_dir` that Leptos takes
/// for one directory, since `LeptosOptions::site_pkg_dir_route_base` of
/// leptos_config 0.8.10 adds a leading and a trailing `/` where the value
/// lacks them. So: `pkg`, `/pkg`, `pkg/` and `/pkg/`, the directory `pkg`
/// with no `/`, a leading one, a trailing one and both; `a/pkg`, a directory
/// of two segments; and the empty value, the site root.
async fn on_one_connection(
    site_pkg_dir: &'static str,
    fallback: Fallback,
    path: &'static str,
) -> Vec<OnTheConnection> {
    use crate::tests::support::{
        http::Call,
        wire::{self, Framing, MemoryPeer, Version},
    };
    let root = crate::tests::support::root::TempRoot::new("method_ownership_one_connection");
    let directory = root.join(site_pkg_dir.trim_matches('/'));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("app.js"), "console.log(1);").unwrap();
    let app = App::new()
        .service(crate::site_pkg_dir_service::<(), ()>(
            &LeptosOptions::builder()
                .output_name("method_ownership")
                .site_root(root.to_string_lossy().into_owned())
                .site_pkg_dir(site_pkg_dir)
                .build(),
        ))
        .route(
            "/next",
            ntex::web::get().to(async || HttpResponse::Ok().body("next")),
        );
    let app = match fallback {
        Fallback::OfNtex => app,
        Fallback::OfItsOwn => app.default_service(ntex::web::to(
            |mut body: ntex::web::types::Payload| async move {
                while let Some(Ok(_)) = ntex::util::stream_recv(&mut body).await {}
                HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).body("default")
            },
        )),
    };
    let sent = [
        Sent::Get,
        Sent::Head,
        Sent::PostWithABody,
        Sent::PostWithoutABody,
    ];
    let peers: [MemoryPeer; 4] = MemoryPeer::serve_each(app).await;
    let next = Call::get("/next")
        .header("host", "example.test")
        .header("connection", "close");
    let mut answers = Vec::new();
    for (sent, mut peer) in sent.into_iter().zip(peers) {
        let call = match sent {
            Sent::Get => Call::get(path),
            Sent::Head => Call::head(path),
            Sent::PostWithABody => Call::post(path).body([vec![b'a'; POSTED]]),
            Sent::PostWithoutABody => Call::post(path),
        }
        .header("host", "example.test");
        let mut bytes = wire::request(&call, Version::Http11, Framing::ContentLength);
        bytes.extend(wire::request(
            &next,
            Version::Http11,
            Framing::ContentLength,
        ));
        peer.send(&bytes);
        let response = peer.response(&call).await;
        let ended = peer.read_to_end().await;
        answers.push(OnTheConnection {
            sent,
            answered: Answered::of(&response.head),
            body: match response.body {
                wire::Body::Complete(body) => String::from_utf8_lossy(&body).into_owned(),
                wire::Body::Forbidden => String::new(),
            },
            next: ended.head.map(|head| {
                (
                    Answered::of(&head),
                    String::from_utf8_lossy(&ended.after_head).into_owned(),
                )
            }),
        });
    }
    drop(root);
    answers
}

/// The response to `GET /next` of [`on_one_connection`] from its route.
fn the_route() -> (Answered, &'static str) {
    (Answered::without_fields(200), "next")
}

/// The response to `GET /next` of [`on_one_connection`] from the package
/// scope of the empty `site_pkg_dir`, whose prefix `/` takes that path: the
/// directory holds no file `next`.
fn the_package_scope() -> (Answered, &'static str) {
    (Answered::refusal(404), "")
}

/// An answer of [`on_one_connection`] to `sent` that `next`, the response to
/// `GET /next`, follows.
fn served(sent: Sent, answered: Answered, body: &str, next: &(Answered, &str)) -> OnTheConnection {
    OnTheConnection {
        sent,
        answered,
        body: body.to_owned(),
        next: Some((next.0.clone(), next.1.to_owned())),
    }
}

/// The answers of [`on_one_connection`] of the package scope to a path
/// without a file: its `404` refusal to `GET` and `HEAD`, and its `405`
/// refusal that allows them otherwise, each followed by `next`.
fn refused_by_the_package_scope(next: (Answered, &str)) -> Vec<OnTheConnection> {
    vec![
        served(Sent::Get, Answered::refusal(404), "", &next),
        served(Sent::Head, Answered::refusal(404), "", &next),
        served(
            Sent::PostWithABody,
            Answered::refused_method("GET, HEAD"),
            "",
            &next,
        ),
        served(
            Sent::PostWithoutABody,
            Answered::refused_method("GET, HEAD"),
            "",
            &next,
        ),
    ]
}

/// The answers of [`on_one_connection`] of the package scope to the path of
/// `app.js`, each followed by `next`.
fn the_file_of_the_package_scope(next: (Answered, &str)) -> Vec<OnTheConnection> {
    vec![
        served(
            Sent::Get,
            Answered::without_fields(200),
            "console.log(1);",
            &next,
        ),
        served(Sent::Head, Answered::without_fields(200), "", &next),
        served(
            Sent::PostWithABody,
            Answered::refused_method("GET, HEAD"),
            "",
            &next,
        ),
        served(
            Sent::PostWithoutABody,
            Answered::refused_method("GET, HEAD"),
            "",
            &next,
        ),
    ]
}

/// The answers of [`on_one_connection`] of the default service of
/// [`Fallback::OfItsOwn`], each followed by the response of the route at
/// `/next`.
fn the_default_service_of_the_application() -> Vec<OnTheConnection> {
    let next = the_route();
    vec![
        served(
            Sent::Get,
            Answered::without_fields(DEFAULT),
            "default",
            &next,
        ),
        served(Sent::Head, Answered::without_fields(DEFAULT), "", &next),
        served(
            Sent::PostWithABody,
            Answered::without_fields(DEFAULT),
            "default",
            &next,
        ),
        served(
            Sent::PostWithoutABody,
            Answered::without_fields(DEFAULT),
            "default",
            &next,
        ),
    ]
}

/// The status of the default service that the application gives a scope or
/// a resource.
const INNER_DEFAULT: u16 = 298;

/// The default service that answers [`INNER_DEFAULT`].
fn inner_default() -> ntex::web::Route<()> {
    ntex::web::to(|| async {
        HttpResponse::builder(StatusCode::from_u16(INNER_DEFAULT).unwrap()).build()
    })
}

/// How the application registers the route of [`ntex_route_answers`].
#[derive(Clone, Copy, Debug)]
enum RegisteredBy {
    /// `App::route`.
    App,
    /// `ServiceConfig::route`, in `App::configure`.
    ServiceConfig,
    /// `Scope::route`, in the scope `/scope` registered with `App::service`.
    Scope,
    /// `Scope::route`, in the scope `/scope` whose default service answers
    /// [`INNER_DEFAULT`].
    ScopeWithADefaultService,
    /// `Resource::route`, in a resource registered with `App::service`.
    Resource,
    /// `Resource::route`, in a resource registered with `Scope::service` in
    /// the scope `/scope`.
    ResourceInAScope,
    /// `Resource::route`, in a resource whose default service answers
    /// [`INNER_DEFAULT`].
    ResourceWithADefaultService,
    /// `web::service` with the method `GET`, in place of a route.
    Service,
}

/// What a client receives for a `GET` and for a `PUT` to `/scope/guarded`.
#[derive(Debug, PartialEq)]
struct GetAndPut {
    /// The status of the answer to the `GET`.
    get_status: u16,
    /// The status of the answer to the `PUT`.
    put_status: u16,
    /// The `Allow` field of the answer to the `PUT`.
    put_allow: Option<String>,
}

/// What a client receives for a `GET` and for a `PUT` to `/scope/guarded`
/// from an application whose default service answers [`DEFAULT`] and which
/// registers there, as `registered_by` says, the route `ntex::web::get()`
/// that answers `200`.
async fn ntex_route_answers(registered_by: RegisteredBy) -> GetAndPut {
    let get = || ntex::web::get().to(|| async { HttpResponse::Ok().build() });
    let app = App::new();
    let app = match registered_by {
        RegisteredBy::App => app.route("/scope/guarded", get()),
        RegisteredBy::ServiceConfig => app.configure(move |cfg| {
            cfg.route("/scope/guarded", get());
        }),
        RegisteredBy::Scope => app.service(ntex::web::scope("/scope").route("/guarded", get())),
        RegisteredBy::ScopeWithADefaultService => app.service(
            ntex::web::scope("/scope")
                .route("/guarded", get())
                .default_service(inner_default()),
        ),
        RegisteredBy::Resource => app.service(ntex::web::resource("/scope/guarded").route(get())),
        RegisteredBy::ResourceInAScope => app.service(
            ntex::web::scope("/scope").service(ntex::web::resource("/guarded").route(get())),
        ),
        RegisteredBy::ResourceWithADefaultService => app.service(
            ntex::web::resource("/scope/guarded")
                .route(get())
                .default_service(inner_default()),
        ),
        RegisteredBy::Service => app.service(
            ntex::web::service("/scope/guarded")
                .method(Method::GET)
                .build(ntex::web::to(|| async { HttpResponse::Ok().build() })),
        ),
    };
    let app = test::init_service(app.default_service(ntex::web::to(|| async {
        HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
    })))
    .await;
    let mut answers = Vec::new();
    for method in [Method::GET, Method::PUT] {
        let request = test::TestRequest::with_uri("/scope/guarded")
            .method(method)
            .to_request();
        let response = test::call_service(&app, request).await;
        let allow = support::http::field(response.headers(), ntex::http::header::ALLOW);
        answers.push((response.status().as_u16(), allow));
        let _ = test::read_body(response).await;
    }
    GetAndPut {
        get_status: answers[0].0,
        put_status: answers[1].0,
        put_allow: answers[1].1.clone(),
    }
}

/// Where the application of [`mounted_answers`] registers the routes of the
/// adapter: those of `leptos_routes_service` and `site_pkg_dir_service`.
#[derive(Clone, Copy, Debug)]
enum Mount {
    /// `LeptosRoutes` and `App::service`.
    App,
    /// `LeptosRoutes` and `ServiceConfig::service`, in `App::configure`.
    ServiceConfig,
    /// `Scope::service`, in the scope `/app` without a default service.
    Scope,
    /// The scope `/app` whose default service is `file_and_error_handler`.
    ScopeWithTheFileFallback,
    /// The scope `/app` whose default service answers [`INNER_DEFAULT`].
    ScopeWithADefaultOfItsOwn,
    /// The scope of [`Mount::ScopeWithADefaultOfItsOwn`] with the guard
    /// `guard::Get()`, which rejects a request of another method.
    ScopeWithAGetGuardAndADefaultOfItsOwn,
    /// `register_leptos_routes` and `ServiceConfig::service`, in
    /// `Scope::configure` of the scope `/app` whose default service is
    /// `file_and_error_handler`.
    ScopeConfiguredWithTheFileFallback,
}

/// The default service of the application of [`mounted_answers`].
#[derive(Clone, Copy, Debug)]
enum ApplicationDefault {
    /// None: ntex answers what reaches it.
    OfNtex,
    /// `file_and_error_handler`.
    FileAndErrorHandler,
    /// One that answers [`DEFAULT`].
    OfItsOwn,
}

/// The path of the listing of [`mounted_answers`].
#[derive(Clone, Copy, Debug)]
enum ListingAt {
    /// `/page`.
    Page,
    /// The empty path, which in the scope `/app` is the path `/app`. The
    /// mounts [`Mount::App`] and [`Mount::ServiceConfig`] have no prefix, so
    /// there it is not the path of a request.
    TheScopeItself,
}

impl ListingAt {
    fn path(self) -> &'static str {
        match self {
            ListingAt::Page => "/page",
            ListingAt::TheScopeItself => "",
        }
    }

    fn requests(self) -> &'static [(&'static str, &'static str, &'static str, bool)] {
        match self {
            ListingAt::Page => &MOUNTED_REQUESTS,
            ListingAt::TheScopeItself => &SCOPE_ROOT_REQUESTS,
        }
    }
}

/// The requests of [`mounted_answers`] for [`ListingAt::Page`]: the name,
/// the method, the path, and whether the path is below the prefix of the
/// routes of the adapter.
const MOUNTED_REQUESTS: [(&str, &str, &str, bool); 11] = [
    ("GET the page", "GET", "/page", true),
    ("PUT the page", "PUT", "/page", true),
    ("POST the function", "POST", "/api/no_layers", true),
    ("PUT the function", "PUT", "/api/no_layers", true),
    ("GET the package file", "GET", "/pkg/app.js", true),
    ("PUT the package file", "PUT", "/pkg/app.js", true),
    ("GET a path without a route", "GET", "/missing", true),
    ("PUT a path without a route", "PUT", "/missing", true),
    ("GET the route of the application", "GET", "/own", true),
    ("PUT the route of the application", "PUT", "/own", true),
    ("GET a path outside the prefix", "GET", "/outside", false),
];

/// The requests of [`mounted_answers`] for [`ListingAt::TheScopeItself`],
/// as in [`MOUNTED_REQUESTS`].
const SCOPE_ROOT_REQUESTS: [(&str, &str, &str, bool); 13] = [
    ("GET the page", "GET", "", true),
    ("PUT the page", "PUT", "", true),
    ("GET the path of the scope with a slash", "GET", "/", true),
    ("GET a path of no listing", "GET", "/page", true),
    ("POST the function", "POST", "/api/no_layers", true),
    ("PUT the function", "PUT", "/api/no_layers", true),
    ("GET the package file", "GET", "/pkg/app.js", true),
    ("PUT the package file", "PUT", "/pkg/app.js", true),
    ("GET a path without a route", "GET", "/missing", true),
    ("PUT a path without a route", "PUT", "/missing", true),
    ("GET the route of the application", "GET", "/own", true),
    ("PUT the route of the application", "PUT", "/own", true),
    ("GET a path outside the prefix", "GET", "/outside", false),
];

/// What a client receives: the fields of an [`Answered`], and the body; the
/// service that answers; and whether the request reached the file lookup of
/// the file fallback.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    status: u16,
    allow: Option<&'static str>,
    cache_control: Option<&'static str>,
    body: Body,
    answered_by: By,
    lookup: FileLookup,
}

/// An answer of [`mounted_answers`]: the name of its request and what a
/// client receives.
#[derive(Debug, PartialEq)]
struct Mounted {
    request: &'static str,
    answered: Answered,
    body: Body,
    answered_by: By,
    lookup: FileLookup,
}

/// The empty `404` of ntex, or of a scope, where no service takes the
/// request.
const EMPTY_404: Seen = Seen {
    status: 404,
    allow: None,
    cache_control: None,
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};
/// The `404` refusal of the adapter.
const REFUSED_404: Seen = Seen {
    status: 404,
    allow: None,
    cache_control: Some("no-store"),
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::Reached,
};
/// The shell of `file_and_error_handler`.
const SHELL_404: Seen = Seen {
    status: 404,
    allow: None,
    cache_control: None,
    body: Body::TheShell,
    answered_by: By::AnotherService,
    lookup: FileLookup::Reached,
};
/// The `405` of `file_and_error_handler` for the page of `GET`.
const PAGE_405: Seen = Seen {
    status: 405,
    allow: Some("GET, HEAD"),
    cache_control: Some("no-store"),
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::Reached,
};
/// [`PAGE_405`] from `file_and_error_handler` as the default service of the
/// scope.
const PAGE_405_OF_THE_SCOPE: Seen = Seen {
    answered_by: By::TheDefaultServiceOfTheScope,
    ..PAGE_405
};
/// [`SHELL_404`] from `file_and_error_handler` as the default service of the
/// scope.
const SHELL_404_OF_THE_SCOPE: Seen = Seen {
    answered_by: By::TheDefaultServiceOfTheScope,
    ..SHELL_404
};
/// [`REFUSED_404`] from `file_and_error_handler` as the default service of
/// the scope.
const REFUSED_404_OF_THE_SCOPE: Seen = Seen {
    answered_by: By::TheDefaultServiceOfTheScope,
    ..REFUSED_404
};
/// The default service of the application that answers [`DEFAULT`].
const OF_THE_APPLICATION: Seen = Seen {
    status: 418,
    allow: None,
    cache_control: None,
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};
/// The default service of the scope that answers [`INNER_DEFAULT`].
const OF_THE_SCOPE: Seen = Seen {
    status: 298,
    allow: None,
    cache_control: None,
    body: Body::Empty,
    answered_by: By::TheDefaultServiceOfTheScope,
    lookup: FileLookup::NotReached,
};

/// The page to `GET`.
const THE_PAGE: Seen = Seen {
    status: 200,
    allow: None,
    cache_control: None,
    body: Body::ThePage,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};
/// The server function to `POST`.
const THE_FUNCTION: Seen = Seen {
    body: Body::TheFunction,
    ..THE_PAGE
};
/// The package file to `GET`.
const THE_PACKAGE_FILE: Seen = Seen {
    body: Body::ThePackageFile,
    ..THE_PAGE
};
/// The route of the application to `GET`.
const THE_OWN_ROUTE: Seen = Seen {
    body: Body::TheOwnRoute,
    ..THE_PAGE
};
/// The `405` of the package scope.
const PACKAGE_405: Seen = Seen {
    status: 405,
    allow: Some("GET, HEAD"),
    cache_control: Some("no-store"),
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};

/// The `405` of the route of server functions to a `PUT` of `no_layers`,
/// with its message.
fn function_405() -> Seen {
    Seen {
        status: 405,
        allow: Some("POST"),
        cache_control: Some("no-store"),
        body: Body::Other(
            "Server function at route /api/no_layers does not accept method PUT.".to_owned(),
        ),
        answered_by: By::AnotherService,
        lookup: FileLookup::NotReached,
    }
}

/// The answers of [`mounted_answers`] to the requests of
/// [`MOUNTED_REQUESTS`], in their order: the page to `GET`, the server
/// function to `POST` and its `405` with a message to `PUT`, the package
/// file to `GET` and its `405` to `PUT`, `page`, `missing_get` and
/// `missing_put`, the route of the application to `GET`, `missing_put` to a
/// `PUT` to that route, and `outside`.
fn mounted(page: Seen, missing_get: Seen, missing_put: Seen, outside: Seen) -> Vec<Mounted> {
    named(
        &MOUNTED_REQUESTS,
        [
            THE_PAGE,
            page,
            THE_FUNCTION,
            function_405(),
            THE_PACKAGE_FILE,
            PACKAGE_405,
            missing_get,
            missing_put.clone(),
            THE_OWN_ROUTE,
            missing_put,
            outside,
        ],
    )
}

/// The answers of [`mounted_answers`] to the requests of
/// [`SCOPE_ROOT_REQUESTS`], in their order: those of [`mounted`], with
/// `missing_get` to a `GET` to the path of the scope with a slash and to
/// `/page`.
fn mounted_at_the_root(
    page: Seen,
    missing_get: Seen,
    missing_put: Seen,
    outside: Seen,
) -> Vec<Mounted> {
    named(
        &SCOPE_ROOT_REQUESTS,
        [
            THE_PAGE,
            page,
            missing_get.clone(),
            missing_get.clone(),
            THE_FUNCTION,
            function_405(),
            THE_PACKAGE_FILE,
            PACKAGE_405,
            missing_get,
            missing_put.clone(),
            THE_OWN_ROUTE,
            missing_put,
            outside,
        ],
    )
}

/// The answers of [`mounted_answers`] for
/// [`Mount::ScopeWithAGetGuardAndADefaultOfItsOwn`] to the requests of
/// [`MOUNTED_REQUESTS`], in their order: those of [`mounted`] to each `GET`
/// below the prefix, with [`OF_THE_SCOPE`] to the path without a route, and
/// `of_the_application` to each other request.
fn mounted_behind_a_get_guard(of_the_application: Seen) -> Vec<Mounted> {
    let a = || of_the_application.clone();
    named(
        &MOUNTED_REQUESTS,
        [
            THE_PAGE,
            a(),
            a(),
            a(),
            THE_PACKAGE_FILE,
            a(),
            OF_THE_SCOPE,
            a(),
            THE_OWN_ROUTE,
            a(),
            a(),
        ],
    )
}

/// Each request of `requests` by its name, with what a client receives in
/// the place of `seen`.
fn named<const N: usize>(
    requests: &[(&'static str, &str, &str, bool); N],
    seen: [Seen; N],
) -> Vec<Mounted> {
    requests
        .iter()
        .zip(seen)
        .map(|((name, ..), seen)| Mounted {
            request: name,
            answered: Answered {
                status: seen.status,
                allow: seen.allow.map(str::to_owned),
                cache_control: seen.cache_control.map(str::to_owned),
            },
            body: seen.body,
            answered_by: seen.answered_by,
            lookup: seen.lookup,
        })
        .collect()
}

/// The shell of `file_and_error_handler` in [`mounted_answers`].
fn shell(_: LeptosOptions) -> impl leptos::IntoView {
    SHELL_TEXT
}

/// What a client receives for each request of `listing`, with the prefix
/// `/app` before a path below the prefix of a scope, from an application
/// whose configuration holds `LeptosOptions`, whose default service is that
/// of `default`, and which registers, as `mount` says, the routes of
/// `leptos_routes_service` for a listing of `GET` at the path of `listing`,
/// which include the route of the server function at `/api/no_layers` for
/// `POST`, `site_pkg_dir_service` for the directory `pkg`, whose site holds
/// `pkg/app.js`, and a route of its own for `GET` at `/own`.
async fn mounted_answers(
    mount: Mount,
    default: ApplicationDefault,
    listing: ListingAt,
) -> Vec<Mounted> {
    stand_answers(
        mount,
        default,
        (listing.path(), &[Listed::Get]),
        SiteFile::Absent,
        listing.requests(),
    )
    .await
    .into_iter()
    .map(|(request, answered, body, answered_by, lookup)| Mounted {
        request,
        answered,
        body: Body::of(&body),
        answered_by,
        lookup,
    })
    .collect()
}

/// The methods of the listing of [`scope_path_answers`]. Each method of
/// [`SCOPE_PATH_REQUESTS`] is listed in one of them and not in another.
#[derive(Clone, Copy, Debug)]
enum ListingOf {
    Get,
    Post,
    PutAndGet,
}

impl ListingOf {
    /// In the order of the listing, which is the order of the `Allow` field
    /// of the fallback for a path without a file.
    fn methods(self) -> &'static [Listed] {
        match self {
            Self::Get => &[Listed::Get],
            Self::Post => &[Listed::Post],
            Self::PutAndGet => &[Listed::Put, Listed::Get],
        }
    }
}

/// Whether the site of [`stand_answers`] holds the file `app`, whose text is
/// [`SITE_FILE`], at the path of the scope `/app`.
#[derive(Clone, Copy, Debug)]
enum SiteFile {
    Absent,
    AtThePathOfTheScope,
}

/// The text of the file of [`SiteFile::AtThePathOfTheScope`].
const SITE_FILE: &str = "a file of the site";

/// The requests of [`scope_path_answers`], as in [`MOUNTED_REQUESTS`].
const SCOPE_PATH_REQUESTS: [(&str, &str, &str, bool); 4] = [
    ("GET", "GET", "", true),
    ("HEAD", "HEAD", "", true),
    ("POST", "POST", "", true),
    ("PUT", "PUT", "", true),
];

/// The text of `pkg/app.js` of the sites of [`stand_answers`] and of
/// [`package_answers`].
const PACKAGE_FILE: &str = "console.log(1);";

/// The text of [`shell`].
const SHELL_TEXT: &str = "shell";

/// The body of the route of the application at `/own` of [`stand_answers`].
const OWN_TEXT: &str = "own";

/// The body of the answer of the server function `no_layers`: its output,
/// the string `ran`, in JSON.
const FUNCTION_OUTPUT: &str = "\"ran\"";

/// The body of an answer.
#[derive(Clone, Debug, PartialEq)]
enum Body {
    Empty,
    /// A body that holds [`PAGE_TEXT`].
    ThePage,
    /// [`SITE_FILE`].
    TheFile,
    /// [`PACKAGE_FILE`].
    ThePackageFile,
    /// A body that holds [`SHELL_TEXT`] and not [`PAGE_TEXT`].
    TheShell,
    /// [`OWN_TEXT`].
    TheOwnRoute,
    /// [`FUNCTION_OUTPUT`].
    TheFunction,
    Other(String),
}

impl Body {
    /// The body whose bytes are `body`.
    fn of(body: &[u8]) -> Self {
        match String::from_utf8_lossy(body).into_owned() {
            text if text.is_empty() => Self::Empty,
            text if text == SITE_FILE => Self::TheFile,
            text if text == PACKAGE_FILE => Self::ThePackageFile,
            text if text == OWN_TEXT => Self::TheOwnRoute,
            text if text == FUNCTION_OUTPUT => Self::TheFunction,
            text if text.contains(PAGE_TEXT) => Self::ThePage,
            text if text.contains(SHELL_TEXT) => Self::TheShell,
            text => Self::Other(text),
        }
    }
}

/// The service of [`stand_answers`] that gave an answer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    /// The default service of the scope, whose answer bears [`MARK`].
    TheDefaultServiceOfTheScope,
    AnotherService,
}

impl By {
    /// The service that answered a response with the fields `headers`.
    fn of(headers: &ntex::http::HeaderMap) -> Self {
        match headers.get(MARK.0) {
            Some(value) if value == MARK.1 => Self::TheDefaultServiceOfTheScope,
            _ => Self::AnotherService,
        }
    }
}

/// The header that [`marked`] puts on each answer of the default service of
/// the scope.
const MARK: (&str, &str) = ("x-answered-by", "the default service of the scope");

/// The service of [`marked`].
type Marked = ntex::service::dev::ServiceChainFactory<
    ntex::service::dev::MapFactory<
        fn(ntex::web::WebResponse) -> ntex::web::WebResponse,
        ntex::web::Route<()>,
        ntex::web::WebResponse,
    >,
    (),
    ntex::web::WebRequest<()>,
>;

/// `service`, whose answers bear [`MARK`].
fn marked(service: ntex::web::Route<()>) -> Marked {
    fn mark(mut response: ntex::web::WebResponse) -> ntex::web::WebResponse {
        response.headers_mut().insert(
            ntex::http::header::HeaderName::from_static(MARK.0),
            ntex::http::header::HeaderValue::from_static(MARK.1),
        );
        response
    }
    ntex::service::factory(service).map(mark as fn(_) -> _)
}

/// What a client receives: the fields of an [`Answered`], the body and the
/// service that answers.
#[derive(Debug, PartialEq)]
struct Heard {
    status: u16,
    allow: Option<&'static str>,
    cache_control: Option<&'static str>,
    body: Body,
    /// The service that answers.
    answered_by: By,
    lookup: FileLookup,
}

/// An answer of [`scope_path_answers`]: the name of its request and what a
/// client receives.
#[derive(Debug, PartialEq)]
struct AtTheScope {
    request: &'static str,
    answered: Answered,
    body: Body,
    /// The service that answers.
    answered_by: By,
    /// Whether the request reached the file lookup of the file fallback.
    lookup: FileLookup,
}

/// The page.
const PAGE: Heard = Heard {
    status: 200,
    allow: None,
    cache_control: None,
    body: Body::ThePage,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};
/// The file of [`SiteFile::AtThePathOfTheScope`] from `file_and_error_handler`.
const THE_FILE: Heard = Heard {
    status: 200,
    allow: None,
    cache_control: None,
    body: Body::TheFile,
    answered_by: By::TheDefaultServiceOfTheScope,
    lookup: FileLookup::Reached,
};
/// The empty `404` of the scope where no service of the scope takes the
/// request.
const SCOPE_404: Heard = Heard {
    status: 404,
    allow: None,
    cache_control: None,
    body: Body::Empty,
    answered_by: By::AnotherService,
    lookup: FileLookup::NotReached,
};
/// The default service of the scope that answers [`INNER_DEFAULT`].
const SCOPE_DEFAULT: Heard = Heard {
    status: 298,
    allow: None,
    cache_control: None,
    body: Body::Empty,
    answered_by: By::TheDefaultServiceOfTheScope,
    lookup: FileLookup::NotReached,
};

/// The `405` of `file_and_error_handler` whose `Allow` field is `allow`.
fn the_405_of_the_fallback(allow: &'static str) -> Heard {
    Heard {
        status: 405,
        allow: Some(allow),
        cache_control: Some("no-store"),
        body: Body::Empty,
        answered_by: By::TheDefaultServiceOfTheScope,
        lookup: FileLookup::Reached,
    }
}

/// The answers of [`scope_path_answers`] to `GET`, `HEAD`, `POST` and `PUT`.
fn at_the_scope(get: Heard, head: Heard, post: Heard, put: Heard) -> Vec<AtTheScope> {
    SCOPE_PATH_REQUESTS
        .iter()
        .zip([get, head, post, put])
        .map(|((name, ..), heard)| AtTheScope {
            request: name,
            answered: Answered {
                status: heard.status,
                allow: heard.allow.map(str::to_owned),
                cache_control: heard.cache_control.map(str::to_owned),
            },
            body: heard.body,
            answered_by: heard.answered_by,
            lookup: heard.lookup,
        })
        .collect()
}

/// What a client receives for each request of [`SCOPE_PATH_REQUESTS`] to
/// `/app` from the application of [`stand_answers`] without a default
/// service, which registers in the scope of `mount` a listing with an empty
/// path for the methods of `listed`, beside the site of `file`.
async fn scope_path_answers(mount: Mount, listed: ListingOf, file: SiteFile) -> Vec<AtTheScope> {
    stand_answers(
        mount,
        ApplicationDefault::OfNtex,
        ("", listed.methods()),
        file,
        &SCOPE_PATH_REQUESTS,
    )
    .await
    .into_iter()
    .map(|(name, answered, body, by, lookup)| AtTheScope {
        request: name,
        answered,
        body: Body::of(&body),
        answered_by: by,
        lookup,
    })
    .collect()
}

/// What the answer to each of `requests` shows of who answered, its body,
/// its service and whether its request reached the file lookup of the file
/// fallback, with the prefix `/app` before a path below the prefix
/// of a scope, from an application whose configuration holds
/// `LeptosOptions`, whose default service is that of `default`, and which
/// registers, as `mount` says, the routes of `leptos_routes_service` for a
/// listing at the path and for the methods of `listing`, which include the
/// route of the server function at `/api/no_layers` for `POST`,
/// `site_pkg_dir_service` for the directory `pkg`, whose site holds
/// `pkg/app.js` and the file of `file`, and a route of its own for `GET` at
/// `/own`.
async fn stand_answers(
    mount: Mount,
    default: ApplicationDefault,
    listing: (&'static str, &'static [Listed]),
    file: SiteFile,
    requests: &[(&'static str, &'static str, &'static str, bool)],
) -> Vec<(&'static str, Answered, ntex::util::Bytes, By, FileLookup)> {
    let root = crate::tests::support::root::TempRoot::new("method_ownership_mounted");
    std::fs::create_dir(root.join("pkg")).unwrap();
    std::fs::write(root.join("pkg/app.js"), PACKAGE_FILE).unwrap();
    match file {
        SiteFile::Absent => {}
        SiteFile::AtThePathOfTheScope => std::fs::write(root.join("app"), SITE_FILE).unwrap(),
    }
    let options = LeptosOptions::builder()
        .output_name("method_ownership")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let (path, methods) = listing;
    let listings = || {
        vec![NtexRouteListing::new(
            path.to_owned(),
            SsrMode::Async,
            methods.iter().copied(),
            Vec::new(),
        )]
    };
    let package = || crate::site_pkg_dir_service::<(), ()>(&options);
    let own = || ntex::web::get().to(|| async { HttpResponse::Ok().body(OWN_TEXT) });
    let scope = || {
        ntex::web::scope("/app")
            .service(crate::leptos_routes_service(listings(), page))
            .service(package())
            .route("/own", own())
    };
    let app = App::new().with_config(ntex::web::WebAppConfig::new().set_value(options.clone()));
    let app = match mount {
        Mount::App => app
            .leptos_routes(listings(), page)
            .service(package())
            .route("/own", own()),
        Mount::ServiceConfig => app.configure(|cfg| {
            cfg.leptos_routes(listings(), page);
            cfg.service(package());
            cfg.route("/own", own());
        }),
        Mount::Scope => app.service(scope()),
        Mount::ScopeWithTheFileFallback => {
            app.service(scope().default_service(marked(crate::file_and_error_handler(shell))))
        }
        Mount::ScopeWithADefaultOfItsOwn => {
            app.service(scope().default_service(marked(inner_default())))
        }
        // `Scope::guard` precedes the first service of the scope.
        Mount::ScopeWithAGetGuardAndADefaultOfItsOwn => app.service(
            ntex::web::scope("/app")
                .guard(ntex::web::guard::Get())
                .service(crate::leptos_routes_service(listings(), page))
                .service(package())
                .route("/own", own())
                .default_service(marked(inner_default())),
        ),
        Mount::ScopeConfiguredWithTheFileFallback => app.service(
            ntex::web::scope("/app")
                .configure(|cfg| {
                    crate::register_leptos_routes(cfg, listings(), page);
                    cfg.service(package());
                    cfg.route("/own", own());
                })
                .default_service(marked(crate::file_and_error_handler(shell))),
        ),
    };
    let app = match default {
        ApplicationDefault::OfNtex => app,
        ApplicationDefault::FileAndErrorHandler => {
            app.default_service(crate::file_and_error_handler(shell))
        }
        ApplicationDefault::OfItsOwn => app.default_service(ntex::web::to(|| async {
            HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
        })),
    };
    let app = test::init_service(app).await;
    let prefix = match mount {
        Mount::App | Mount::ServiceConfig => "",
        Mount::Scope
        | Mount::ScopeWithTheFileFallback
        | Mount::ScopeWithADefaultOfItsOwn
        | Mount::ScopeWithAGetGuardAndADefaultOfItsOwn
        | Mount::ScopeConfiguredWithTheFileFallback => "/app",
    };
    let mut answers = Vec::new();
    for &(name, method, path, below) in requests {
        let uri = if below {
            format!("{prefix}{path}")
        } else {
            path.to_owned()
        };
        let request = test::TestRequest::with_uri(&uri)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .header(ntex::http::header::ACCEPT, "application/json")
            .to_request();
        let lookup = FileLookup::watch(&root);
        let response = test::call_service(&app, request).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let by = By::of(response.headers());
        let body = test::read_body(response).await;
        answers.push((name, answered, body, by, lookup.seen()));
    }
    drop(root);
    answers
}

/// The path, the method, the status and the length of the body of the answer
/// to a `PUT` and to a `CONNECT` of a page of `GET` that an application
/// registers at `/page` and in the scope `/app`, neither with a default
/// service.
async fn untaken_without_a_default_service() -> Vec<(&'static str, &'static str, u16, usize)> {
    let listings = || {
        vec![NtexRouteListing::new(
            "/page".to_owned(),
            SsrMode::Async,
            [Listed::Get],
            Vec::new(),
        )]
    };
    let app = App::new()
        .service(ntex::web::scope("/app").service(crate::leptos_routes_service(listings(), page)))
        .service(crate::leptos_routes_service(listings(), page));
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for path in ["/page", "/app/page"] {
        for method in ["PUT", "CONNECT"] {
            let request = test::TestRequest::with_uri(path)
                .method(Method::from_bytes(method.as_bytes()).unwrap())
                .to_request();
            let response = test::call_service(&app, request).await;
            let status = response.status().as_u16();
            answers.push((path, method, status, test::read_body(response).await.len()));
        }
    }
    answers
}

/// The requests of [`beside_a_route_of_the_application`], as in
/// [`MOUNTED_REQUESTS`]: methods that no route of the path takes.
const UNTAKEN_REQUESTS: [(&str, &str, &str, bool); 2] = [
    ("PUT the page", "PUT", "/app/page", true),
    ("DELETE the page", "DELETE", "/app/page", true),
];

/// What a client receives for each request of [`UNTAKEN_REQUESTS`] from an
/// application whose configuration holds `LeptosOptions` of a site without a
/// file at `/app/page`, whose default service is that of `default`, and
/// which registers on a `ServiceConfig` the routes of `LeptosRoutes` for a
/// listing of `POST` at `/{id}/page` and one of `GET` at `/app/page`, in this
/// order, and, as `own` says, the route of `render_app_async` for `PATCH` at
/// `/app/page`.
async fn beside_a_route_of_the_application(
    default: ApplicationDefault,
    own: Option<Order>,
) -> Vec<Mounted> {
    let root = crate::tests::support::root::TempRoot::new("method_ownership_beside");
    let options = LeptosOptions::builder()
        .output_name("method_ownership")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let listings = vec![
        NtexRouteListing::new(
            "/{id}/page".to_owned(),
            SsrMode::Async,
            [Listed::Post],
            Vec::new(),
        ),
        NtexRouteListing::new(
            "/app/page".to_owned(),
            SsrMode::Async,
            [Listed::Get],
            Vec::new(),
        ),
    ];
    let own_route = || crate::render_app_async(page, Listed::Patch);
    // `LeptosRoutes` on an `App` takes no route registered before it, so
    // each order goes through the `ServiceConfig`.
    let app = App::new()
        .with_config(ntex::web::WebAppConfig::new().set_value(options))
        .configure(move |cfg| {
            if let Some(Order::Before) = own {
                cfg.route("/app/page", own_route());
            }
            cfg.leptos_routes(listings, page);
            if let Some(Order::After) = own {
                cfg.route("/app/page", own_route());
            }
        });
    let app = match default {
        ApplicationDefault::OfNtex => app,
        ApplicationDefault::FileAndErrorHandler => {
            app.default_service(crate::file_and_error_handler(shell))
        }
        ApplicationDefault::OfItsOwn => app.default_service(ntex::web::to(|| async {
            HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
        })),
    };
    let app = test::init_service(app).await;
    let mut answers = Vec::new();
    for &(name, method, path, _) in &UNTAKEN_REQUESTS {
        let request = test::TestRequest::with_uri(path)
            .method(Method::from_bytes(method.as_bytes()).unwrap())
            .to_request();
        let lookup = FileLookup::watch(&root);
        let response = test::call_service(&app, request).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let answered_by = By::of(response.headers());
        let body = test::read_body(response).await;
        answers.push(Mounted {
            request: name,
            answered,
            body: Body::of(&body),
            answered_by,
            lookup: lookup.seen(),
        });
    }
    drop(root);
    answers
}

/// The answer `seen` to each request of [`UNTAKEN_REQUESTS`].
fn untaken(seen: Seen) -> Vec<Mounted> {
    named(&UNTAKEN_REQUESTS, [seen.clone(), seen])
}

/// The names of the class `ApplicationRoute` of the public surface that the
/// fourth table leaves out.
const NOT_BUILDERS: [&str; 9] = [
    // Their routes are for the methods of listings.
    "LeptosRoutes",
    "register_leptos_routes",
    "leptos_routes_service",
    "leptos_routes_service_with_context",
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
fn builder_route(name: &str, listed: Listed) -> Option<ntex::web::Route<()>> {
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
        HttpResponse::builder(StatusCode::from_u16(DEFAULT).unwrap()).build()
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
    expect(support::runtime::run(move || on_both_registrations(class, own))) as the_route_that_answers_each_method {
        let own: Own = None;

        when the_path_is_a_page_of_get {
            let class = Class::PageOfGet;
            to is_the_page_for_get_and_head_and_the_default_service_otherwise {
                each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(418), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(200), Body::ThePage), ("HEAD", Answered::without_fields(200), Body::ThePage), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
        }

        when the_path_is_a_page_of_post {
            let class = Class::PageOfPost;
            to is_the_page_for_post_and_the_default_service_otherwise {
                each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(418), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(200), Body::ThePage), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
        }

        when the_path_is_a_static_page_of_get {
            let class = Class::StaticPageOfGet;
            to is_the_static_page_for_get_and_head_and_the_default_service_otherwise {
                each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(418), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(500), Body::Empty), ("HEAD", Answered::refusal(500), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
        }

        when the_path_is_a_static_page_of_post {
            let class = Class::StaticPageOfPost;
            to is_the_static_page_for_post_and_the_default_service_otherwise {
                each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(418), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(500), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
        }

        when the_path_is_a_page_of_no_method {
            let class = Class::PageOfNoMethod;
            to is_the_default_service_for_each_method {
                each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(418), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_page {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_page {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_page {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_page {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_page {
                let own: Own = Some((Place::ATail, Order::After));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_page {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
        }

        // The scope of `site_pkg_dir_service` answers a request to
        // `/pkg/app.js` of each method of `METHODS`, so the route of the
        // application for `PUT` registered after the scope, at each place of
        // `Place`, receives none.
        when the_path_is_a_file_of_the_package_directory {
            let class = Class::PackageFile;
            to is_the_package_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
            }
            when the_application_routes_put_at_the_same_path_after_the_scope {
                let own: Own = Some((Place::TheSamePath, Order::After));
                to is_still_the_405_of_the_package_scope_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when the_application_routes_put_at_the_same_path_before_the_scope {
                let own: Own = Some((Place::TheSamePath, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_after_the_scope {
                let own: Own = Some((Place::AParameter, Order::After));
                to is_still_the_405_of_the_package_scope_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_parameter_before_the_scope {
                let own: Own = Some((Place::AParameter, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_after_the_scope {
                let own: Own = Some((Place::ATail, Order::After));
                to is_still_the_405_of_the_package_scope_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when the_application_routes_put_at_a_tail_before_the_scope {
                let own: Own = Some((Place::ATail, Order::Before));
                to is_the_route_of_the_application_for_put {
                    each_answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
        }
    }

    expect(support::runtime::run(move || resource_answers(routes, unlisted))) as the_answer_of_a_resource_to_each_method {
        when a_method_that_no_route_takes_passes_the_resource_by_on_its_way_to_the_fallback {
            let unlisted = Unlisted::ToFallback;

            when its_route_is_of_get {
                let routes = Routes::GetAndHead;
                to is_its_route_for_get_and_head_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::without_fields(418), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when its_route_is_of_post {
                let routes = Routes::Post;
                to is_its_route_for_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", Answered::without_fields(418), Body::Empty), ("HEAD", Answered::without_fields(418), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when its_routes_are_of_get_and_of_post {
                let routes = Routes::GetAndHeadThenPost;
                to is_its_routes_for_get_head_and_post_and_the_route_or_default_service_after_it_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(418), Body::Empty), ("PATCH", Answered::without_fields(418), Body::Empty), ("OPTIONS", Answered::without_fields(418), Body::Empty), ("PURGE", Answered::without_fields(418), Body::Empty)])
                }
            }
            when its_route_takes_any_method {
                let routes = Routes::AnyMethod;
                to is_its_route_for_every_method {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::refusal(ROUTE), Body::Empty), ("DELETE", Answered::refusal(ROUTE), Body::Empty), ("PATCH", Answered::refusal(ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ROUTE), Body::Empty), ("PURGE", Answered::refusal(ROUTE), Body::Empty)])
                }
            }
            when its_routes_are_of_get_and_of_any_method {
                let routes = Routes::GetAndHeadThenAny;
                to is_its_first_route_for_get_and_head_and_its_route_of_any_method_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ANY_ROUTE), Body::Empty), ("PUT", Answered::refusal(ANY_ROUTE), Body::Empty), ("DELETE", Answered::refusal(ANY_ROUTE), Body::Empty), ("PATCH", Answered::refusal(ANY_ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ANY_ROUTE), Body::Empty), ("PURGE", Answered::refusal(ANY_ROUTE), Body::Empty)])
                }
            }
            when its_routes_are_of_any_method_and_of_get {
                let routes = Routes::AnyThenGetAndHead;
                to is_its_route_of_any_method_for_every_method {
                    answer(vec![("GET", Answered::refusal(ANY_ROUTE), Body::Empty), ("HEAD", Answered::refusal(ANY_ROUTE), Body::Empty), ("POST", Answered::refusal(ANY_ROUTE), Body::Empty), ("PUT", Answered::refusal(ANY_ROUTE), Body::Empty), ("DELETE", Answered::refusal(ANY_ROUTE), Body::Empty), ("PATCH", Answered::refusal(ANY_ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ANY_ROUTE), Body::Empty), ("PURGE", Answered::refusal(ANY_ROUTE), Body::Empty)])
                }
            }
        }

        when a_method_that_no_route_takes_is_not_allowed {
            let unlisted = Unlisted::MethodNotAllowed;

            when its_route_is_of_get {
                let routes = Routes::GetAndHead;
                to is_its_route_for_get_and_head_and_a_405_that_allows_them_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
            when its_route_is_of_post {
                let routes = Routes::Post;
                to is_its_route_for_post_and_a_405_that_allows_it_otherwise {
                    answer(vec![("GET", Answered::refused_method("POST"), Body::Empty), ("HEAD", Answered::refused_method("POST"), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::refused_method("POST"), Body::Empty), ("DELETE", Answered::refused_method("POST"), Body::Empty), ("PATCH", Answered::refused_method("POST"), Body::Empty), ("OPTIONS", Answered::refused_method("POST"), Body::Empty), ("PURGE", Answered::refused_method("POST"), Body::Empty)])
                }
            }
            when its_routes_are_of_get_and_of_post {
                let routes = Routes::GetAndHeadThenPost;
                to is_its_routes_for_get_head_and_post_and_a_405_that_allows_them_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD, POST"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD, POST"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD, POST"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD, POST"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD, POST"), Body::Empty)])
                }
            }
            when its_route_takes_any_method {
                let routes = Routes::AnyMethod;
                to is_its_route_for_every_method {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ROUTE), Body::Empty), ("PUT", Answered::refusal(ROUTE), Body::Empty), ("DELETE", Answered::refusal(ROUTE), Body::Empty), ("PATCH", Answered::refusal(ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ROUTE), Body::Empty), ("PURGE", Answered::refusal(ROUTE), Body::Empty)])
                }
            }
            when its_routes_are_of_get_and_of_any_method {
                let routes = Routes::GetAndHeadThenAny;
                to is_its_first_route_for_get_and_head_and_its_route_of_any_method_otherwise {
                    answer(vec![("GET", Answered::refusal(ROUTE), Body::Empty), ("HEAD", Answered::refusal(ROUTE), Body::Empty), ("POST", Answered::refusal(ANY_ROUTE), Body::Empty), ("PUT", Answered::refusal(ANY_ROUTE), Body::Empty), ("DELETE", Answered::refusal(ANY_ROUTE), Body::Empty), ("PATCH", Answered::refusal(ANY_ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ANY_ROUTE), Body::Empty), ("PURGE", Answered::refusal(ANY_ROUTE), Body::Empty)])
                }
            }
            when its_routes_are_of_any_method_and_of_get {
                let routes = Routes::AnyThenGetAndHead;
                to is_its_route_of_any_method_for_every_method {
                    answer(vec![("GET", Answered::refusal(ANY_ROUTE), Body::Empty), ("HEAD", Answered::refusal(ANY_ROUTE), Body::Empty), ("POST", Answered::refusal(ANY_ROUTE), Body::Empty), ("PUT", Answered::refusal(ANY_ROUTE), Body::Empty), ("DELETE", Answered::refusal(ANY_ROUTE), Body::Empty), ("PATCH", Answered::refusal(ANY_ROUTE), Body::Empty), ("OPTIONS", Answered::refusal(ANY_ROUTE), Body::Empty), ("PURGE", Answered::refusal(ANY_ROUTE), Body::Empty)])
                }
            }
        }
    }

    expect(support::runtime::run(move || body_of_an_unlisted_method(refuser, chunks, upgrade))) as the_body_of_a_request_that_a_resource_does_not_allow {
        let refuser = Refuser::AResource;
        let chunks = 2;
        let upgrade = false;
        to is_read_to_its_end_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::whole(2))) }
        when it_exceeds_the_payload_limit_of_server_functions {
            let chunks = 8;
            to is_left_at_the_limit_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::left_after(5))) }
        }
        when the_request_carries_the_connection {
            let upgrade = true;
            to is_not_read_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::NOTHING)) }
        }
        when the_package_scope_does_not_allow_it {
            let refuser = Refuser::ThePackageScope;
            to is_read_to_its_end_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::whole(2))) }
            when it_exceeds_the_payload_limit_of_server_functions {
                let chunks = 8;
                to is_left_at_the_limit_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::left_after(5))) }
            }
            when the_request_carries_the_connection {
                let upgrade = true;
                to is_not_read_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::NOTHING)) }
            }
            when the_path_is_the_directory_without_a_trailing_slash {
                let refuser = Refuser::TheDirectoryOfThePackageScope;
                to is_read_to_its_end_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::whole(2))) }
                when it_exceeds_the_payload_limit_of_server_functions {
                    let chunks = 8;
                    to is_left_at_the_limit_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::left_after(5))) }
                }
                when the_request_carries_the_connection {
                    let upgrade = true;
                    to is_not_read_before_the_405 { equal((Answered::refused_method("GET, HEAD"), Taken::NOTHING)) }
                }
            }
        }
    }

    expect(support::runtime::run(move || package_answers(path))) as the_answer_to_each_method_by_the_path_under_the_package_scope {
        let path = "/pkg/app.js";
        to is_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise {
            answer(vec![("GET", Answered::without_fields(200), Body::ThePackageFile), ("HEAD", Answered::without_fields(200), Body::ThePackageFile), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
        }
        when the_path_is_nested_in_a_directory {
            let path = "/pkg/a/b.js";
            to is_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
            }
        }
        when the_path_has_an_empty_segment {
            let path = "/pkg//a.js";
            to is_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
            }
        }
        when the_path_is_the_directory_with_a_trailing_slash {
            let path = "/pkg/";
            to is_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
            }
        }
        when the_path_is_the_directory_without_a_trailing_slash {
            let path = "/pkg";
            to is_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
            }
            when it_has_a_query {
                let path = "/pkg?x=1";
                to is_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise {
                    answer(vec![("GET", Answered::refusal(404), Body::Empty), ("HEAD", Answered::refusal(404), Body::Empty), ("POST", Answered::refused_method("GET, HEAD"), Body::Empty), ("PUT", Answered::refused_method("GET, HEAD"), Body::Empty), ("DELETE", Answered::refused_method("GET, HEAD"), Body::Empty), ("PATCH", Answered::refused_method("GET, HEAD"), Body::Empty), ("OPTIONS", Answered::refused_method("GET, HEAD"), Body::Empty), ("PURGE", Answered::refused_method("GET, HEAD"), Body::Empty)])
                }
            }
        }
        when the_path_only_begins_with_the_name_of_the_directory {
            let path = "/pkgx";
            to is_the_route_of_the_application_after_the_scope_for_each_method {
                answer(vec![("GET", Answered::without_fields(299), Body::Empty), ("HEAD", Answered::without_fields(299), Body::Empty), ("POST", Answered::without_fields(299), Body::Empty), ("PUT", Answered::without_fields(299), Body::Empty), ("DELETE", Answered::without_fields(299), Body::Empty), ("PATCH", Answered::without_fields(299), Body::Empty), ("OPTIONS", Answered::without_fields(299), Body::Empty), ("PURGE", Answered::without_fields(299), Body::Empty)])
            }
        }
    }

    expect(support::runtime::run(move || on_one_connection(site_pkg_dir, fallback, path))) as the_answers_on_one_connection_by_the_path_of_the_package_directory {
        let site_pkg_dir = "pkg";
        let fallback = Fallback::OfItsOwn;
        let path = "/pkg";
        to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
        when the_path_has_a_query {
            let path = "/pkg?x=1";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
        }
        when the_path_ends_with_a_slash {
            let path = "/pkg/";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
        }
        when the_path_names_a_file {
            let path = "/pkg/app.js";
            to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
        }
        when the_path_names_no_file {
            let path = "/pkg/missing.js";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
        }
        when the_application_has_no_default_service {
            let fallback = Fallback::OfNtex;
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            when the_path_has_a_query {
                let path = "/pkg?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_ends_with_a_slash {
                let path = "/pkg/";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_names_a_file {
                let path = "/pkg/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
            }
            when the_path_names_no_file {
                let path = "/pkg/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
        }
        when the_site_pkg_dir_begins_with_a_slash {
            let site_pkg_dir = "/pkg";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            when the_path_has_a_query {
                let path = "/pkg?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_ends_with_a_slash {
                let path = "/pkg/";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_names_a_file {
                let path = "/pkg/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
            }
            when the_path_names_no_file {
                let path = "/pkg/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_application_has_no_default_service {
                let fallback = Fallback::OfNtex;
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                when the_path_has_a_query {
                    let path = "/pkg?x=1";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_ends_with_a_slash {
                    let path = "/pkg/";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_names_a_file {
                    let path = "/pkg/app.js";
                    to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
                }
                when the_path_names_no_file {
                    let path = "/pkg/missing.js";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
            }
        }
        when the_site_pkg_dir_has_two_segments {
            let site_pkg_dir = "a/pkg";
            let path = "/a/pkg";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            when the_path_has_a_query {
                let path = "/a/pkg?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_ends_with_a_slash {
                let path = "/a/pkg/";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_names_a_file {
                let path = "/a/pkg/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
            }
            when the_path_names_no_file {
                let path = "/a/pkg/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_application_has_no_default_service {
                let fallback = Fallback::OfNtex;
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                when the_path_has_a_query {
                    let path = "/a/pkg?x=1";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_ends_with_a_slash {
                    let path = "/a/pkg/";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_names_a_file {
                    let path = "/a/pkg/app.js";
                    to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
                }
                when the_path_names_no_file {
                    let path = "/a/pkg/missing.js";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
            }
        }
        when the_site_pkg_dir_ends_with_a_slash {
            let site_pkg_dir = "pkg/";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            when the_path_has_a_query {
                let path = "/pkg?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_ends_with_a_slash {
                let path = "/pkg/";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_names_a_file {
                let path = "/pkg/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
            }
            when the_path_names_no_file {
                let path = "/pkg/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_only_begins_with_the_name_of_the_directory {
                let path = "/pkgx";
                to are_the_default_service_of_the_application { equal(the_default_service_of_the_application()) }
            }
            when the_application_has_no_default_service {
                let fallback = Fallback::OfNtex;
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                when the_path_has_a_query {
                    let path = "/pkg?x=1";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_ends_with_a_slash {
                    let path = "/pkg/";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_names_a_file {
                    let path = "/pkg/app.js";
                    to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
                }
                when the_path_names_no_file {
                    let path = "/pkg/missing.js";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
            }
        }
        when the_site_pkg_dir_begins_and_ends_with_a_slash {
            let site_pkg_dir = "/pkg/";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            when the_path_has_a_query {
                let path = "/pkg?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_ends_with_a_slash {
                let path = "/pkg/";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_path_names_a_file {
                let path = "/pkg/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
            }
            when the_path_names_no_file {
                let path = "/pkg/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
            }
            when the_application_has_no_default_service {
                let fallback = Fallback::OfNtex;
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                when the_path_has_a_query {
                    let path = "/pkg?x=1";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_ends_with_a_slash {
                    let path = "/pkg/";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
                when the_path_names_a_file {
                    let path = "/pkg/app.js";
                    to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_route())) }
                }
                when the_path_names_no_file {
                    let path = "/pkg/missing.js";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_route())) }
                }
            }
        }
        // The prefix of the scope is `/`: the directory is the site root,
        // and its path ends with a slash.
        when the_site_pkg_dir_is_empty {
            let site_pkg_dir = "";
            let path = "/";
            to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
            when the_path_has_a_query {
                let path = "/?x=1";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
            }
            when the_path_names_a_file {
                let path = "/app.js";
                to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_package_scope())) }
            }
            when the_path_names_no_file {
                let path = "/missing.js";
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
            }
            when the_application_has_no_default_service {
                let fallback = Fallback::OfNtex;
                to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
                when the_path_has_a_query {
                    let path = "/?x=1";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
                }
                when the_path_names_a_file {
                    let path = "/app.js";
                    to are_the_file_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(the_file_of_the_package_scope(the_package_scope())) }
                }
                when the_path_names_no_file {
                    let path = "/missing.js";
                    to are_the_404_of_the_scope_for_get_and_head_and_a_405_that_allows_them_otherwise { equal(refused_by_the_package_scope(the_package_scope())) }
                }
            }
        }
    }

    // `entry::resource` relies on the guards of a route deciding whether
    // `Resource::route` takes a request inside the resource, and the routes
    // that an application registers with `App::route` rely on them deciding
    // whether the resource takes it. The table also records which answer of
    // ntex to a method that no route takes carries an `Allow` field.
    expect(support::runtime::run(move || ntex_route_answers(registered_by))) as a_put_to_a_route_of_ntex_for_get {
        when the_route_is_registered_by_app_route {
            let registered_by = RegisteredBy::App;
            to passes_its_resource_by { equal(GetAndPut { get_status: 200, put_status: 418, put_allow: None }) }
        }
        when the_route_is_registered_by_service_config_route {
            let registered_by = RegisteredBy::ServiceConfig;
            to passes_its_resource_by { equal(GetAndPut { get_status: 200, put_status: 418, put_allow: None }) }
        }
        // The scope answers with its own `404`, and not with the default
        // service of the application.
        when the_route_is_registered_by_scope_route {
            let registered_by = RegisteredBy::Scope;
            to passes_its_resource_by { equal(GetAndPut { get_status: 200, put_status: 404, put_allow: None }) }
        }
        when the_route_is_registered_by_scope_route_in_a_scope_with_a_default_service {
            let registered_by = RegisteredBy::ScopeWithADefaultService;
            to passes_its_resource_by { equal(GetAndPut { get_status: 200, put_status: 298, put_allow: None }) }
        }
        when the_route_is_registered_by_resource_route {
            let registered_by = RegisteredBy::Resource;
            to is_answered_405_by_its_resource { equal(GetAndPut { get_status: 200, put_status: 405, put_allow: None }) }
        }
        when the_route_is_registered_by_resource_route_in_a_scope {
            let registered_by = RegisteredBy::ResourceInAScope;
            to is_answered_405_by_its_resource { equal(GetAndPut { get_status: 200, put_status: 405, put_allow: None }) }
        }
        when the_route_is_registered_by_resource_route_in_a_resource_with_a_default_service {
            let registered_by = RegisteredBy::ResourceWithADefaultService;
            to is_answered_by_the_default_service_of_its_resource { equal(GetAndPut { get_status: 200, put_status: 298, put_allow: None }) }
        }
        when the_route_is_registered_by_web_service_with_its_method {
            let registered_by = RegisteredBy::Service;
            to is_answered_405_that_allows_it_by_the_service { equal(GetAndPut { get_status: 200, put_status: 405, put_allow: Some("GET".to_owned()) }) }
        }
    }

    expect(support::runtime::run(move || builder_answers(listed))) as the_route_of_each_builder_registered_with_app_route {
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

    // The default service of the application answers in each scope without
    // a guard only the request to a path outside the prefix of the scope.
    expect(support::runtime::run(move || mounted_answers(mount, default, listing))) as the_answer_to_each_request_by_where_the_routes_of_the_adapter_are_registered {
        let mount = Mount::App;
        let default = ApplicationDefault::OfNtex;
        let listing = ListingAt::Page;
        to is_the_404_of_ntex_where_no_route_takes_the_request { equal(mounted(EMPTY_404, EMPTY_404, EMPTY_404, EMPTY_404)) }
        when the_application_has_the_file_fallback_as_its_default_service {
            let default = ApplicationDefault::FileAndErrorHandler;
            to is_the_file_fallback_where_no_route_takes_the_request { equal(mounted(PAGE_405, SHELL_404, REFUSED_404, SHELL_404)) }
        }
        when the_application_has_a_default_service_of_its_own {
            let default = ApplicationDefault::OfItsOwn;
            to is_that_default_service_where_no_route_takes_the_request { equal(mounted(OF_THE_APPLICATION, OF_THE_APPLICATION, OF_THE_APPLICATION, OF_THE_APPLICATION)) }
        }

        when the_routes_are_registered_on_a_service_config {
            let mount = Mount::ServiceConfig;
            to is_the_404_of_ntex_where_no_route_takes_the_request { equal(mounted(EMPTY_404, EMPTY_404, EMPTY_404, EMPTY_404)) }
            when the_application_has_the_file_fallback_as_its_default_service {
                let default = ApplicationDefault::FileAndErrorHandler;
                to is_the_file_fallback_where_no_route_takes_the_request { equal(mounted(PAGE_405, SHELL_404, REFUSED_404, SHELL_404)) }
            }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_that_default_service_where_no_route_takes_the_request { equal(mounted(OF_THE_APPLICATION, OF_THE_APPLICATION, OF_THE_APPLICATION, OF_THE_APPLICATION)) }
            }
        }

        when the_routes_are_registered_in_a_scope_without_a_default_service {
            let mount = Mount::Scope;
            to is_the_404_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(EMPTY_404, EMPTY_404, EMPTY_404, EMPTY_404)) }
            // Only in a scope: `ListingAt::TheScopeItself` says why.
            when the_listing_has_an_empty_path {
                let listing = ListingAt::TheScopeItself;
                to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(EMPTY_404, EMPTY_404, EMPTY_404, EMPTY_404)) }
            }
            when the_application_has_the_file_fallback_as_its_default_service {
                let default = ApplicationDefault::FileAndErrorHandler;
                to is_the_404_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(EMPTY_404, EMPTY_404, EMPTY_404, SHELL_404)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(EMPTY_404, EMPTY_404, EMPTY_404, SHELL_404)) }
                }
            }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_the_404_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(EMPTY_404, EMPTY_404, EMPTY_404, OF_THE_APPLICATION)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(EMPTY_404, EMPTY_404, EMPTY_404, OF_THE_APPLICATION)) }
                }
            }
        }

        when the_routes_are_registered_in_a_scope_whose_default_service_is_the_file_fallback {
            let mount = Mount::ScopeWithTheFileFallback;
            to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, EMPTY_404)) }
            when the_listing_has_an_empty_path {
                let listing = ListingAt::TheScopeItself;
                to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, EMPTY_404)) }
            }
            when the_application_has_the_file_fallback_as_its_default_service {
                let default = ApplicationDefault::FileAndErrorHandler;
                to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, SHELL_404)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, SHELL_404)) }
                }
            }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, OF_THE_APPLICATION)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, OF_THE_APPLICATION)) }
                }
            }
        }

        when the_routes_are_registered_by_register_leptos_routes_in_a_scope_whose_default_service_is_the_file_fallback {
            let mount = Mount::ScopeConfiguredWithTheFileFallback;
            to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, EMPTY_404)) }
            when the_listing_has_an_empty_path {
                let listing = ListingAt::TheScopeItself;
                to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, EMPTY_404)) }
            }
            when the_application_has_the_file_fallback_as_its_default_service {
                let default = ApplicationDefault::FileAndErrorHandler;
                to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, SHELL_404)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, SHELL_404)) }
                }
            }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_the_file_fallback_where_no_route_of_the_scope_takes_the_request { equal(mounted(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, OF_THE_APPLICATION)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(PAGE_405_OF_THE_SCOPE, SHELL_404_OF_THE_SCOPE, REFUSED_404_OF_THE_SCOPE, OF_THE_APPLICATION)) }
                }
            }
        }

        when the_routes_are_registered_in_a_scope_with_a_default_service_of_its_own {
            let mount = Mount::ScopeWithADefaultOfItsOwn;
            to is_the_default_service_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, EMPTY_404)) }
            when the_listing_has_an_empty_path {
                let listing = ListingAt::TheScopeItself;
                to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, EMPTY_404)) }
            }
            when the_application_has_the_file_fallback_as_its_default_service {
                let default = ApplicationDefault::FileAndErrorHandler;
                to is_the_default_service_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, SHELL_404)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, SHELL_404)) }
                }
            }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_the_default_service_of_the_scope_where_no_route_of_the_scope_takes_the_request { equal(mounted(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_APPLICATION)) }
                when the_listing_has_an_empty_path {
                    let listing = ListingAt::TheScopeItself;
                    to is_the_page_at_the_path_of_the_scope_alone { equal(mounted_at_the_root(OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_SCOPE, OF_THE_APPLICATION)) }
                }
            }
        }

        when the_routes_are_registered_in_a_scope_with_a_get_guard_and_a_default_service_of_its_own {
            let mount = Mount::ScopeWithAGetGuardAndADefaultOfItsOwn;
            // The level asks which router keeps a request that the guard
            // rejects. The empty answer of ntex and the default service of
            // its own tell the routers apart; `file_and_error_handler` as the
            // default service of the application and the path of the listing
            // do not bear on that.
            to is_the_default_service_of_the_scope_for_a_get_and_the_404_of_ntex_for_a_request_that_the_guard_rejects { equal(mounted_behind_a_get_guard(EMPTY_404)) }
            when the_application_has_a_default_service_of_its_own {
                let default = ApplicationDefault::OfItsOwn;
                to is_the_default_service_of_the_scope_for_a_get_and_that_of_the_application_for_a_request_that_the_guard_rejects { equal(mounted_behind_a_get_guard(OF_THE_APPLICATION)) }
            }
        }
    }

    // Only in a scope: `ListingAt::TheScopeItself` says why. The methods of
    // the listing cross each default service of the scope, since the
    // resource records them for `file_and_error_handler`, which names them
    // in its `405`. The default service of the application and
    // `register_leptos_routes` are levels of the fifth table, which finds
    // neither answering `/app`. Only `file_and_error_handler` reads the site
    // at the path of the request, so the file is a level under it alone.
    expect(support::runtime::run(move || scope_path_answers(mount, listed, file))) as the_answer_to_each_method_at_the_path_of_a_scope_whose_listing_has_an_empty_path {
        let mount = Mount::Scope;
        let listed = ListingOf::Get;
        let file = SiteFile::Absent;
        to is_the_page_for_get_and_the_404_of_the_scope_otherwise { equal(at_the_scope(PAGE, PAGE, SCOPE_404, SCOPE_404)) }
        when the_listing_is_for_post {
            let listed = ListingOf::Post;
            to is_the_page_for_post_and_the_404_of_the_scope_otherwise { equal(at_the_scope(SCOPE_404, SCOPE_404, PAGE, SCOPE_404)) }
        }
        when the_listing_is_for_put_and_get {
            let listed = ListingOf::PutAndGet;
            to is_the_page_for_put_and_get_and_the_404_of_the_scope_otherwise { equal(at_the_scope(PAGE, PAGE, SCOPE_404, PAGE)) }
        }

        when the_scope_has_a_default_service_of_its_own {
            let mount = Mount::ScopeWithADefaultOfItsOwn;
            to is_the_page_for_get_and_the_default_service_of_the_scope_otherwise { equal(at_the_scope(PAGE, PAGE, SCOPE_DEFAULT, SCOPE_DEFAULT)) }
            when the_listing_is_for_post {
                let listed = ListingOf::Post;
                to is_the_page_for_post_and_the_default_service_of_the_scope_otherwise { equal(at_the_scope(SCOPE_DEFAULT, SCOPE_DEFAULT, PAGE, SCOPE_DEFAULT)) }
            }
            when the_listing_is_for_put_and_get {
                let listed = ListingOf::PutAndGet;
                to is_the_page_for_put_and_get_and_the_default_service_of_the_scope_otherwise { equal(at_the_scope(PAGE, PAGE, SCOPE_DEFAULT, PAGE)) }
            }
        }

        when the_default_service_of_the_scope_is_the_file_fallback {
            let mount = Mount::ScopeWithTheFileFallback;
            to is_the_page_for_get_and_a_405_that_allows_get_and_head_otherwise { equal(at_the_scope(PAGE, PAGE, the_405_of_the_fallback("GET, HEAD"), the_405_of_the_fallback("GET, HEAD"))) }
            when the_listing_is_for_post {
                let listed = ListingOf::Post;
                to is_the_page_for_post_and_a_405_that_allows_post_otherwise { equal(at_the_scope(the_405_of_the_fallback("POST"), the_405_of_the_fallback("POST"), PAGE, the_405_of_the_fallback("POST"))) }
            }
            when the_listing_is_for_put_and_get {
                let listed = ListingOf::PutAndGet;
                to is_the_page_for_put_and_get_and_a_405_that_allows_put_get_and_head_otherwise { equal(at_the_scope(PAGE, PAGE, the_405_of_the_fallback("PUT, GET, HEAD"), PAGE)) }
            }
            when the_site_has_a_file_at_the_path_of_the_scope {
                let file = SiteFile::AtThePathOfTheScope;
                to is_the_page_for_get_and_a_405_that_allows_get_and_head_otherwise { equal(at_the_scope(PAGE, PAGE, the_405_of_the_fallback("GET, HEAD"), the_405_of_the_fallback("GET, HEAD"))) }
                when the_listing_is_for_post {
                    let listed = ListingOf::Post;
                    to is_the_file_for_get_and_head_the_page_for_post_and_a_405_that_allows_get_head_and_post_otherwise { equal(at_the_scope(THE_FILE, THE_FILE, PAGE, the_405_of_the_fallback("GET, HEAD, POST"))) }
                }
                when the_listing_is_for_put_and_get {
                    let listed = ListingOf::PutAndGet;
                    to is_the_page_for_put_and_get_and_a_405_that_allows_get_head_and_put_otherwise { equal(at_the_scope(PAGE, PAGE, the_405_of_the_fallback("GET, HEAD, PUT"), PAGE)) }
                }
            }
        }
    }

    // A route of the application at the path takes no request of these
    // methods, so each default service answers them. The `Allow` field of
    // `file_and_error_handler` names the pages in the order in which the
    // router of the `App` asks them, which the route of the application
    // registered before the pages changes, and never names `PATCH`, the
    // method of that route. The table of `answers` registers the route of
    // the application beside one page and a default service of its own; the
    // file of the site only puts `GET, HEAD` first, which the sixth table
    // holds.
    expect(support::runtime::run(untaken_without_a_default_service)) as a_request_that_no_service_of_an_application_or_a_scope_without_a_default_service_takes {
        to is_an_empty_404_and_501_for_connect {
            equal(vec![("/page", "PUT", 404, 0), ("/page", "CONNECT", 501, 0), ("/app/page", "PUT", 404, 0), ("/app/page", "CONNECT", 501, 0)])
        }
    }
    expect(support::runtime::run(move || beside_a_route_of_the_application(default, own))) as the_answer_to_a_method_that_no_route_of_a_path_of_two_pages_takes {
        let default = ApplicationDefault::FileAndErrorHandler;
        let own = Option::<Order>::None;
        to is_a_405_that_names_the_page_of_post_first { equal(untaken(Seen { status: 405, allow: Some("POST, GET, HEAD"), cache_control: Some("no-store"), body: Body::Empty, answered_by: By::AnotherService, lookup: FileLookup::Reached })) }
        when the_application_routes_patch_at_the_path_before_the_pages {
            let own = Some(Order::Before);
            to is_a_405_that_names_the_page_of_get_first { equal(untaken(Seen { status: 405, allow: Some("GET, HEAD, POST"), cache_control: Some("no-store"), body: Body::Empty, answered_by: By::AnotherService, lookup: FileLookup::Reached })) }
        }
        when the_application_routes_patch_at_the_path_after_the_pages {
            let own = Some(Order::After);
            to is_a_405_that_names_the_page_of_post_first { equal(untaken(Seen { status: 405, allow: Some("POST, GET, HEAD"), cache_control: Some("no-store"), body: Body::Empty, answered_by: By::AnotherService, lookup: FileLookup::Reached })) }
        }

        when the_application_has_no_default_service {
            let default = ApplicationDefault::OfNtex;
            to is_the_404_of_ntex { equal(untaken(EMPTY_404)) }
            when the_application_routes_patch_at_the_path_before_the_pages {
                let own = Some(Order::Before);
                to is_the_404_of_ntex { equal(untaken(EMPTY_404)) }
            }
            when the_application_routes_patch_at_the_path_after_the_pages {
                let own = Some(Order::After);
                to is_the_404_of_ntex { equal(untaken(EMPTY_404)) }
            }
        }

        when the_application_has_a_default_service_of_its_own {
            let default = ApplicationDefault::OfItsOwn;
            to is_that_default_service { equal(untaken(OF_THE_APPLICATION)) }
            when the_application_routes_patch_at_the_path_before_the_pages {
                let own = Some(Order::Before);
                to is_that_default_service { equal(untaken(OF_THE_APPLICATION)) }
            }
            when the_application_routes_patch_at_the_path_after_the_pages {
                let own = Some(Order::After);
                to is_that_default_service { equal(untaken(OF_THE_APPLICATION)) }
            }
        }
    }
}
