//! The adapter on threads that `RequestRuntime` does not wrap.
//!
//! Inside an ntex System the adapter opens the request scope of a thread
//! itself, so the routes of each name of the classes `ApplicationRoute` and
//! `PlainRoute` of `support::surface` answer their requests in each form in
//! which this specification starts a System, and static generation publishes
//! its pages. Without a System and without a `RequestScope`, registering a
//! route of the class `ApplicationRoute` panics, a request that needs a
//! scope is answered `500`, and static generation publishes nothing; the
//! last two report the missing scope once. When the `RequestScope` open at
//! the registration of such a route on a thread without a System closes,
//! the route answers the requests of [`BEFORE_APPLICATION`] that
//! [`asks_of`] gives it as its handler decides, without that report, and
//! the request of [`WITH_APPLICATION`] with `500` and the report. The
//! request and the response of a server function created on the thread of
//! a System register in the scope that the adapter opens there.
//!
//! The report is made at most once per process, so each observation runs in
//! a fresh child process: the parent re-executes this binary with the role
//! [`process_role`] and the name of a case, the child runs the case and
//! prints what it observed, and the parent reads the child's stderr.

#![allow(
    clippy::disallowed_macros,
    reason = "an allow on a function does not reach the use of an attribute macro on it; the System::build and block_on of each expansion stay disallowed, and the function under the macro allows them with a reason"
)]

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::LeptosRoutes;
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_router::{
    Method, SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::{StaticParamsMap, StaticRoute},
};
use lets_expect::*;
use ntex::web::{self, App, HttpRequest, ServiceConfig, test};
use std::{collections::HashMap, path::Path};
use support::surface::{Runs, SURFACE};

/// The message of the panic of a registration without a System and without
/// a `RequestScope`.
const RECIPE: &str = "leptos_ntex: a route that runs the application was registered on a \
     thread without a running ntex System and without a `RequestScope`; register it inside \
     an ntex System, where the adapter opens the request scope itself, or open a \
     `RequestScope` on this thread before registering it and keep it open while the route \
     serves requests";

/// Opening words of the report about a missing request scope.
const MISSING_SCOPE: &str = "leptos_ntex cannot serve requests";

/// The names of the class `ApplicationRoute` of the surface that build no
/// route: an application handler calls them for a request.
const WITHOUT_REGISTRATION: &[&str] = &["handle_response_inner"];

#[component]
fn Page() -> impl IntoView {
    view! { <p>"page"</p> }
}

#[server(name = First, prefix = "/runtime_absent_first", endpoint = "first", server = adapter::NtexServerFnBackend)]
async fn first() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = Second, prefix = "/runtime_absent_second", endpoint = "second", server = adapter::NtexServerFnBackend)]
async fn second() -> Result<(), ServerFnError> {
    Ok(())
}

fn no_stream(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async { Box::pin(futures::stream::empty()) as PinnedStream<String> })
}

/// The page `path` in a route list built without the route walk.
fn listing(path: &str) -> Vec<adapter::NtexRouteListing> {
    vec![adapter::NtexRouteListing::new(
        path.to_owned(),
        SsrMode::Async,
        [Method::Get],
        vec![],
    )]
}

/// The request of a row: a GET of a path, or a POST that calls a server
/// function at it.
#[derive(Clone, Copy, Debug)]
enum Call {
    Get(&'static str),
    Post(&'static str),
}

impl Call {
    fn to_request(self) -> test::TestRequest {
        match self {
            Self::Get(uri) => test::TestRequest::get().uri(uri),
            Self::Post(uri) => test::TestRequest::post()
                .uri(uri)
                .header("content-type", "application/x-www-form-urlencoded"),
        }
    }
}

/// How the route of a name of the surface is mounted, and the request that
/// runs it.
struct Row {
    mount: fn(&mut ServiceConfig, &LeptosOptions),
    call: Call,
}

/// The row of `name`; `None` for a name that this specification does not
/// know. Each row answers its request with `200` when its route serves it.
fn row(name: &str) -> Option<Row> {
    Some(match name {
        "render_app_async" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_async",
                    adapter::render_app_async(Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_async"),
        },
        "render_app_async_with_context" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_async_with_context",
                    adapter::render_app_async_with_context(|| {}, Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_async_with_context"),
        },
        "render_app_to_stream" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_to_stream",
                    adapter::render_app_to_stream(Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_to_stream"),
        },
        "render_app_to_stream_in_order" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_to_stream_in_order",
                    adapter::render_app_to_stream_in_order(Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_to_stream_in_order"),
        },
        "render_app_to_stream_in_order_with_context" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_to_stream_in_order_with_context",
                    adapter::render_app_to_stream_in_order_with_context(|| {}, Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_to_stream_in_order_with_context"),
        },
        "render_app_to_stream_with_context" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_to_stream_with_context",
                    adapter::render_app_to_stream_with_context(|| {}, Page, Method::Get),
                );
            },
            call: Call::Get("/render_app_to_stream_with_context"),
        },
        "render_app_to_stream_with_context_and_replace_blocks" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/render_app_to_stream_with_context_and_replace_blocks",
                    adapter::render_app_to_stream_with_context_and_replace_blocks(
                        || {},
                        Page,
                        Method::Get,
                        true,
                    ),
                );
            },
            call: Call::Get("/render_app_to_stream_with_context_and_replace_blocks"),
        },
        "file_and_error_handler" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/first/{tail}*",
                    adapter::file_and_error_handler(|_: LeptosOptions| Page()),
                );
            },
            call: Call::Get("/first/file.txt"),
        },
        "file_and_error_handler_with_context" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/second/{tail}*",
                    adapter::file_and_error_handler_with_context(|| {}, |_: LeptosOptions| Page()),
                );
            },
            call: Call::Get("/second/file.txt"),
        },
        "handle_server_fns" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/runtime_absent_first/{tail}*",
                    adapter::handle_server_fns(),
                );
            },
            call: Call::Post(<First as server_fn::ServerFn>::PATH),
        },
        "handle_server_fns_with_context" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/runtime_absent_second/{tail}*",
                    adapter::handle_server_fns_with_context(|| {}),
                );
            },
            call: Call::Post(<Second as server_fn::ServerFn>::PATH),
        },
        "LeptosRoutes" => Row {
            mount: |cfg, _| {
                let _ = cfg.leptos_routes(listing("/leptos_routes"), Page);
            },
            call: Call::Get("/leptos_routes"),
        },
        "register_leptos_routes" => Row {
            mount: |cfg, _| {
                adapter::register_leptos_routes(cfg, listing("/register_leptos_routes"), Page);
            },
            call: Call::Get("/register_leptos_routes"),
        },
        "leptos_routes_service" => Row {
            mount: |cfg, _| {
                cfg.service(adapter::leptos_routes_service(
                    listing("/leptos_routes_service"),
                    Page,
                ));
            },
            call: Call::Get("/leptos_routes_service"),
        },
        "leptos_routes_service_with_context" => Row {
            mount: |cfg, _| {
                cfg.service(adapter::leptos_routes_service_with_context(
                    listing("/leptos_routes_service_with_context"),
                    || {},
                    Page,
                ));
            },
            call: Call::Get("/leptos_routes_service_with_context"),
        },
        "handle_response_inner" => Row {
            mount: |cfg, _| {
                cfg.route(
                    "/handle_response_inner",
                    web::get().to(|req: HttpRequest| {
                        adapter::handle_response_inner(
                            || {},
                            || "page",
                            req,
                            ntex::http::Payload::None,
                            no_stream,
                        )
                    }),
                );
            },
            call: Call::Get("/handle_response_inner"),
        },
        "site_pkg_dir_service" => Row {
            mount: |cfg, options| {
                cfg.service(adapter::site_pkg_dir_service(options));
            },
            call: Call::Get("/pkg/app.js"),
        },
        _ => return None,
    })
}

/// The names of the classes `ApplicationRoute` and `PlainRoute` of the
/// surface.
fn routes_of_the_surface() -> Vec<&'static str> {
    SURFACE
        .iter()
        .filter(|(_, runs)| matches!(runs, Runs::ApplicationRoute | Runs::PlainRoute))
        .map(|(name, _)| *name)
        .collect()
}

/// A site root with the files that the rows request.
fn site() -> (support::root::TempRoot, LeptosOptions) {
    let root = support::root::TempRoot::new("runtime_absent");
    for file in ["first/file.txt", "second/file.txt", "pkg/app.js"] {
        let path = root.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "file").unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("runtime_absent")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    (root, options)
}

/// Mounts the route of each name of `names` that has a row.
fn mount_rows(cfg: &mut ServiceConfig, options: &LeptosOptions, names: &[&str]) {
    for name in names {
        if let Some(row) = row(name) {
            (row.mount)(cfg, options);
        }
    }
}

/// Each name of `names` without a row, and each name whose two requests,
/// whose statuses `statuses` holds by name, were not both answered `200`.
fn unserved(names: &[&str], statuses: &HashMap<&str, Vec<u16>>) -> Vec<String> {
    names
        .iter()
        .filter_map(|name| match statuses.get(name) {
            None => Some(format!("{name}: no row in this spec")),
            Some(statuses) => (statuses != &[200, 200]).then(|| format!("{name}: {statuses:?}")),
        })
        .collect()
}

/// The form in which the application starts the System that serves the
/// routes.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// `System::new(.., DefaultRuntime).block_on`, whose future serves the
    /// routes with `test::init_service` on the thread of the System.
    BlockOnInitService,
    /// A function under `#[ntex::main]` without a runtime argument, as in
    /// the quick start of the README, that runs `web::server` with one
    /// worker.
    NtexMain,
    /// `System::new(.., DefaultRuntime).run`, which spawns `web::server`
    /// with one worker.
    RunServer,
    /// A test function under `#[ntex::test]` that serves the routes with
    /// `test::init_service`.
    NtexTest,
}

/// What a child observed of the routes of the surface on a System without
/// `RequestRuntime`.
#[derive(Debug, PartialEq)]
struct Served {
    /// [`unserved`] over the names of [`routes_of_the_surface`].
    unserved: String,
    /// The lines on the stderr of the child that report a missing scope.
    reports: usize,
}

fn served(form: Form) -> Served {
    let report = match form {
        Form::NtexTest => process::fresh("served_under_ntex_test", "NtexTest"),
        other => process::fresh("process_role", &format!("{other:?}")),
    };
    Served {
        reports: report.reports(),
        unserved: report.observation,
    }
}

/// Serves the rows of the surface with `test::init_service` and returns
/// [`unserved`] over them.
async fn unserved_in_process() -> Vec<String> {
    let names = routes_of_the_surface();
    let (_root, options) = site();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
            .configure({
                let names = names.clone();
                move |cfg| mount_rows(cfg, &options, &names)
            }),
    )
    .await;
    let mut statuses = HashMap::new();
    for name in &names {
        if let Some(row) = row(name) {
            let mut answered = Vec::new();
            for _ in 0..2 {
                let response = test::call_service(&app, row.call.to_request().to_request()).await;
                answered.push(response.status().as_u16());
                let _ = test::read_body(response).await;
            }
            statuses.insert(*name, answered);
        }
    }
    unserved(&names, &statuses)
}

/// Serves the rows of the surface with `web::server` and one worker, and
/// returns [`unserved`] over them, as a client over TCP sees the answers.
async fn unserved_by_a_server() -> Vec<String> {
    let names = routes_of_the_surface();
    let (root, options) = site();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = web::server({
        let names = names.clone();
        move |_: &()| {
            let options = options.clone();
            let names = names.clone();
            async move {
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                    .configure(move |cfg| mount_rows(cfg, &options, &names))
            }
        }
    })
    .workers(1)
    .disable_signals()
    .listen(listener, ntex::SharedCfg::default())
    .unwrap()
    .run();
    let mut statuses = HashMap::new();
    for name in &names {
        if let Some(row) = row(name) {
            let answered = ntex::rt::spawn_blocking(move || {
                (0..2)
                    .map(|_| status_over_tcp(address, row.call))
                    .collect::<Vec<_>>()
            })
            .await
            .expect("the client thread answers");
            statuses.insert(*name, answered);
        }
    }
    server.stop(true).await;
    drop(root);
    unserved(&names, &statuses)
}

/// The status of the response to `call`, sent to `address` over a new TCP
/// connection that the server closes after the response.
fn status_over_tcp(address: std::net::SocketAddr, call: Call) -> u16 {
    use std::io::{Read, Write};
    let call = match call {
        Call::Get(uri) => support::http::Call::get(uri),
        Call::Post(uri) => support::http::Call::post(uri)
            .header("content-type", "application/x-www-form-urlencoded"),
    }
    .header("host", "localhost")
    .header("connection", "close");
    let mut stream = std::net::TcpStream::connect(address).expect("connect to the server");
    stream
        .write_all(&support::wire::request(
            &call,
            support::wire::Version::Http11,
            support::wire::Framing::ContentLength,
        ))
        .expect("send the request");
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).expect("read the response");
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    response.parse(&bytes).expect("a response head");
    response.code.expect("a complete status line")
}

/// The child of the forms other than [`Form::NtexTest`].
#[allow(
    clippy::disallowed_methods,
    reason = "the leaf observes the form in which the application starts its System without RequestRuntime"
)]
fn serve_in(form: &str) -> Vec<String> {
    let system = || ntex::rt::System::new("plain", ntex::rt::DefaultRuntime);
    match form {
        "BlockOnInitService" => system().block_on(unserved_in_process()),
        "NtexMain" => served_under_ntex_main(),
        "RunServer" => {
            let (sent, received) = std::sync::mpsc::channel();
            system()
                .run(move || {
                    ntex::rt::spawn(async move {
                        let _ = sent.send(unserved_by_a_server().await);
                        ntex::rt::System::current().stop();
                    });
                    Ok(())
                })
                .expect("the System stops with code 0");
            received.recv().expect("the server future sent its outcome")
        }
        other => panic!("this spec has no form named {other}"),
    }
}

/// The child of [`Form::NtexMain`].
#[allow(
    clippy::disallowed_methods,
    reason = "the leaf observes the form Form::NtexMain, which is this macro"
)]
#[ntex::main]
async fn served_under_ntex_main() -> Vec<String> {
    unserved_by_a_server().await
}

/// The child of [`Form::NtexTest`]; a no-op in the parent.
#[allow(
    clippy::disallowed_methods,
    reason = "the leaf observes the form Form::NtexTest, which is this macro"
)]
#[ntex::test]
async fn served_under_ntex_test() {
    if process::case().is_some() {
        process::observed(unserved_in_process().await);
        process::exit();
    }
}

/// Registers the route of `name` on a thread without a System, through the
/// receiver that its row names, or through an ntex `App` for the trait
/// `LeptosRoutes`.
fn register(name: &str) -> Option<fn()> {
    Some(match name {
        "render_app_async" => || drop(adapter::render_app_async::<_, (), ()>(Page, Method::Get)),
        "render_app_async_with_context" => || {
            drop(adapter::render_app_async_with_context::<_, (), ()>(
                || {},
                Page,
                Method::Get,
            ))
        },
        "render_app_to_stream" => || {
            drop(adapter::render_app_to_stream::<_, (), ()>(
                Page,
                Method::Get,
            ))
        },
        "render_app_to_stream_in_order" => || {
            drop(adapter::render_app_to_stream_in_order::<_, (), ()>(
                Page,
                Method::Get,
            ))
        },
        "render_app_to_stream_in_order_with_context" => || {
            drop(adapter::render_app_to_stream_in_order_with_context::<
                _,
                (),
                (),
            >(|| {}, Page, Method::Get))
        },
        "render_app_to_stream_with_context" => || {
            drop(adapter::render_app_to_stream_with_context::<_, (), ()>(
                || {},
                Page,
                Method::Get,
            ))
        },
        "render_app_to_stream_with_context_and_replace_blocks" => || {
            drop(
                adapter::render_app_to_stream_with_context_and_replace_blocks::<_, (), ()>(
                    || {},
                    Page,
                    Method::Get,
                    true,
                ),
            )
        },
        "file_and_error_handler" => || {
            drop(adapter::file_and_error_handler::<_, (), ()>(
                |_: LeptosOptions| Page(),
            ))
        },
        "file_and_error_handler_with_context" => || {
            drop(adapter::file_and_error_handler_with_context::<_, (), ()>(
                || {},
                |_: LeptosOptions| Page(),
            ))
        },
        "handle_server_fns" => || drop(adapter::handle_server_fns::<(), ()>()),
        "handle_server_fns_with_context" => {
            || drop(adapter::handle_server_fns_with_context::<(), ()>(|| {}))
        }
        "LeptosRoutes" => || {
            drop(App::default().leptos_routes(listing("/leptos_routes"), Page));
        },
        "register_leptos_routes" => || {
            drop(App::default().configure(|cfg| {
                adapter::register_leptos_routes(cfg, listing("/register_leptos_routes"), Page)
            }));
        },
        "leptos_routes_service" => || {
            drop(adapter::leptos_routes_service::<_, (), ()>(
                listing("/leptos_routes_service"),
                Page,
            ));
        },
        "leptos_routes_service_with_context" => || {
            drop(adapter::leptos_routes_service_with_context::<_, (), ()>(
                listing("/leptos_routes_service_with_context"),
                || {},
                Page,
            ));
        },
        "site_pkg_dir_service" => || {
            let (_root, options) = site();
            drop(adapter::site_pkg_dir_service::<(), ()>(&options));
        },
        _ => return None,
    })
}

/// Whether a `RequestScope` is open on the thread of a registration.
#[derive(Clone, Copy, Debug)]
enum ScopeByHand {
    Absent,
    Open,
}

/// How the registration of `name` ended: `None` when it returned, the
/// message of its panic otherwise.
fn registration_outcome(name: &str, scope: ScopeByHand) -> Result<Option<String>, String> {
    let register = register(name).ok_or_else(|| "no registration in this spec".to_owned())?;
    let _scope = match scope {
        ScopeByHand::Absent => None,
        ScopeByHand::Open => Some(adapter::RequestScope::new()),
    };
    Ok(std::panic::catch_unwind(register).err().map(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
            })
            .unwrap_or_default()
    }))
}

/// Each route of the surface whose registration on a thread without a
/// System ends otherwise than its class gives under `scope`, with how it
/// ended, and each name of [`WITHOUT_REGISTRATION`] that is not a name of
/// the class `ApplicationRoute`. Without a scope, a name of the class
/// `ApplicationRoute` panics with [`RECIPE`]; a name of the class
/// `PlainRoute`, and every name under an open scope, returns.
fn registrations_against_their_class(scope: ScopeByHand) -> Vec<String> {
    let misfiled = WITHOUT_REGISTRATION.iter().filter_map(|name| {
        match SURFACE.iter().find(|(row, _)| row == name) {
            Some((_, Runs::ApplicationRoute)) => None,
            row => Some(format!(
                "{name}: listed as building no route, but its row is {row:?}"
            )),
        }
    });
    let ended = SURFACE
        .iter()
        .filter(|(name, runs)| {
            matches!(runs, Runs::ApplicationRoute | Runs::PlainRoute)
                && !WITHOUT_REGISTRATION.contains(name)
        })
        .filter_map(|(name, runs)| {
            let expected = match (runs, scope) {
                (Runs::ApplicationRoute, ScopeByHand::Absent) => Some(RECIPE.to_owned()),
                _ => None,
            };
            match registration_outcome(name, scope) {
                Ok(ended) if ended == expected => None,
                ended => Some(format!("{name}: {ended:?}")),
            }
        });
    misfiled.chain(ended).collect()
}

/// What a child observed of requests answered without a System.
#[derive(Debug, PartialEq)]
struct Refused {
    /// The statuses of two requests that `handle_response_inner` answers.
    statuses: String,
    /// The lines on the stderr of the child that report a missing scope.
    reports: usize,
}

fn answered_without_a_system() -> Refused {
    let report = process::fresh("process_role", "WithoutASystem");
    Refused {
        statuses: report.observation.clone(),
        reports: report.reports(),
    }
}

/// The child of [`answered_without_a_system`]: two requests that
/// `handle_response_inner` answers, polled by an executor that is not ntex.
fn answer_without_a_system() -> Vec<u16> {
    (0..2)
        .map(|_| {
            futures::executor::block_on(adapter::handle_response_inner(
                || {},
                || "page",
                test::TestRequest::get().uri("/").to_http_request(),
                ntex::http::Payload::None,
                no_stream,
            ))
            .status()
            .as_u16()
        })
        .collect()
}

/// What a request to a route of the class `ApplicationRoute` asks of its
/// handler.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    /// The request of the row of the route, which its handler answers with
    /// application code.
    Application,
    /// A call of a server function whose declared body is longer than the
    /// payload limit of the application.
    OversizedBody,
    /// A call, with a body, of a path at which no server function is
    /// registered.
    UnknownServerFn,
    /// A call, with a body, of a registered server function with a method
    /// that it does not take.
    MethodNotAllowed,
    /// A request of a static page in another spelling than the one that the
    /// page is rendered for.
    OtherSpelling,
    /// A request of a static page that static generation published.
    StoredPage,
    /// A request of a file or a static page when the application registered
    /// no `LeptosOptions`.
    MissingOptions,
}

/// The asks of [`Ask`] whose answer the handler of a route decides before it
/// needs application code, with that answer: its status, and the number of
/// lines that report a missing scope.
const BEFORE_APPLICATION: &[(Ask, (u16, usize))] = &[
    (Ask::OversizedBody, (413, 0)),
    (Ask::UnknownServerFn, (400, 0)),
    (Ask::MethodNotAllowed, (405, 0)),
    (Ask::OtherSpelling, (404, 0)),
    (Ask::StoredPage, (200, 0)),
    (Ask::MissingOptions, (500, 0)),
];

/// The ask of [`Ask`] that the handler of a route answers with application
/// code, with that answer.
const WITH_APPLICATION: &[(Ask, (u16, usize))] = &[(Ask::Application, (500, 1))];

/// The asks that the route of `name`, a name of the class
/// `ApplicationRoute`, answers; `None` for a name that this specification
/// does not know.
fn asks_of(name: &str) -> Option<&'static [Ask]> {
    Some(match name {
        "render_app_async"
        | "render_app_async_with_context"
        | "render_app_to_stream"
        | "render_app_to_stream_in_order"
        | "render_app_to_stream_in_order_with_context"
        | "render_app_to_stream_with_context"
        | "render_app_to_stream_with_context_and_replace_blocks" => &[Ask::Application],
        "file_and_error_handler" | "file_and_error_handler_with_context" => {
            &[Ask::Application, Ask::MissingOptions]
        }
        "handle_server_fns" | "handle_server_fns_with_context" => &[
            Ask::Application,
            Ask::OversizedBody,
            Ask::UnknownServerFn,
            Ask::MethodNotAllowed,
        ],
        "LeptosRoutes"
        | "register_leptos_routes"
        | "leptos_routes_service"
        | "leptos_routes_service_with_context" => &[
            Ask::Application,
            Ask::OversizedBody,
            Ask::MethodNotAllowed,
            Ask::OtherSpelling,
            Ask::StoredPage,
            Ask::MissingOptions,
        ],
        _ => return None,
    })
}

/// Each ask of `expected` that the route of a name of the class
/// `ApplicationRoute` answers, as [`asks_of`] gives them, whose answer after
/// the `RequestScope` open at the registration of the route on a thread
/// without a System closed differs from the answer that `expected` gives,
/// with that answer; and each name of that class, other than those of
/// [`WITHOUT_REGISTRATION`], without asks in this specification. Each answer
/// is observed in a fresh child process.
fn answers_after_the_scope_closed(expected: &[(Ask, (u16, usize))]) -> Vec<String> {
    SURFACE
        .iter()
        .filter(|(name, runs)| {
            matches!(runs, Runs::ApplicationRoute) && !WITHOUT_REGISTRATION.contains(name)
        })
        .flat_map(|(name, _)| match asks_of(name) {
            None => vec![format!("{name}: no asks in this spec")],
            Some(asks) => expected
                .iter()
                .filter(|(ask, _)| asks.contains(ask))
                .filter_map(|(ask, (status, reports))| {
                    let report = process::fresh("process_role", &format!("Closed {name} {ask:?}"));
                    let answered = (report.observation.clone(), report.reports());
                    (answered != (status.to_string(), *reports))
                        .then(|| format!("{name} {ask:?}: {answered:?}"))
                })
                .collect(),
        })
        .collect()
}

/// The listings of `generated` with the page `path`.
fn with_page(
    generated: &[adapter::NtexRouteListing],
    path: &str,
) -> Vec<adapter::NtexRouteListing> {
    let mut listings = generated.to_vec();
    listings.extend(listing(path));
    listings
}

/// The request of `ask` to the route of `name`.
fn asked(name: &str, ask: &str) -> test::TestRequest {
    let call = row(name).expect("a row for each name with asks").call;
    let server_fn = match call {
        Call::Post(path) => path,
        Call::Get(_) => <First as server_fn::ServerFn>::PATH,
    };
    let with_body = |request: test::TestRequest, body: &'static str| {
        request
            .header("content-type", "application/x-www-form-urlencoded")
            .header("content-length", body.len().to_string())
            .payload(body)
    };
    match ask {
        "Application" => call.to_request(),
        "OversizedBody" => with_body(test::TestRequest::post().uri(server_fn), "0123456789"),
        "UnknownServerFn" => with_body(
            test::TestRequest::post().uri(&format!("{server_fn}_unknown")),
            "a=1",
        ),
        "MethodNotAllowed" => with_body(
            test::TestRequest::with_uri(server_fn).method(ntex::http::Method::PUT),
            "a=1",
        ),
        "OtherSpelling" => test::TestRequest::get().uri("/%6Fne"),
        "StoredPage" => test::TestRequest::get().uri("/one"),
        "MissingOptions" => match call {
            Call::Get(uri) if uri.ends_with("file.txt") => test::TestRequest::get().uri(uri),
            _ => test::TestRequest::get().uri("/one"),
        },
        other => panic!("this spec has no ask named {other}"),
    }
}

/// The child of [`answers_after_the_scope_closed`]: on this thread, which
/// has no System, registers the route of `name` inside a `RequestScope`,
/// closes the scope, and returns the status of the answer to the request of
/// `ask`, with a payload limit of 4 bytes for server functions. For
/// [`Ask::StoredPage`], the pages of [`two_pages`] are published first, on a
/// System that returns before the registration.
fn answer_after_the_scope_closed(name: &str, ask: &str) -> u16 {
    let (_root, options) = site();
    let (generated, generator) = adapter::generate_route_list_with_ssg(two_pages);
    if ask == "StoredPage" {
        let options = options.clone();
        support::runtime::run_with(ntex::rt::DefaultRuntime, move || async move {
            generator
                .try_generate(&options)
                .await
                .expect("the pages are published");
        });
    } else {
        drop(generator);
    }
    let scope = adapter::RequestScope::new();
    let config = ntex::web::WebAppConfig::new()
        .set_value(adapter::LeptosServerFnConfig::new().with_payload_limit(4));
    let config = if ask == "MissingOptions" {
        config
    } else {
        config.set_value(options.clone())
    };
    let app = App::new().with_config(config);
    let name_of_route = name.to_owned();
    let mount_options = options.clone();
    let app = app.configure(move |cfg| match name_of_route.as_str() {
        "LeptosRoutes" => {
            let _ = cfg.leptos_routes(with_page(&generated, "/leptos_routes"), two_pages);
        }
        "register_leptos_routes" => adapter::register_leptos_routes(
            cfg,
            with_page(&generated, "/register_leptos_routes"),
            two_pages,
        ),
        "leptos_routes_service" => {
            cfg.service(adapter::leptos_routes_service(
                with_page(&generated, "/leptos_routes_service"),
                two_pages,
            ));
        }
        "leptos_routes_service_with_context" => {
            cfg.service(adapter::leptos_routes_service_with_context(
                with_page(&generated, "/leptos_routes_service_with_context"),
                || {},
                two_pages,
            ));
        }
        other => (row(other).expect("a row for each name with asks").mount)(cfg, &mount_options),
    });
    let app = futures::executor::block_on(test::init_service(app));
    drop(scope);
    futures::executor::block_on(async {
        let response = test::call_service(&app, asked(name, ask).to_request()).await;
        let status = response.status().as_u16();
        let _ = test::read_body(response).await;
        status
    })
}

/// Where static generation runs.
#[derive(Clone, Copy, Debug)]
enum Generation {
    /// On the thread of a System whose Runner is `DefaultRuntime`.
    OnASystem,
    /// On the thread of that System, inside a `RequestScope` opened by hand.
    OnASystemInAScopeOpenedByHand,
    /// On an executor that is not ntex, without a System.
    WithoutASystem,
}

/// The static routes of the application being generated.
#[derive(Clone, Copy, Debug)]
enum StaticRoutes {
    /// `/one` and `/two`.
    TwoPages,
    /// The root page alone.
    RootPage,
    /// `/item/:id`, prerendered for the ids `a`, `b` and `c`.
    ParameterizedPage,
}

#[derive(Debug, PartialEq)]
struct Prebuild {
    /// What the child printed: the sorted paths listed by the error of
    /// `try_generate`, or `None` when it returned `Ok`, then the pages under
    /// the site root after generation; see [`pages`].
    outcome: String,
    /// The lines on the stderr of the child that report a missing scope.
    reports: usize,
}

fn prebuild(generation: Generation, routes: StaticRoutes) -> Prebuild {
    let report = process::fresh("process_role", &format!("{generation:?} {routes:?}"));
    Prebuild {
        outcome: report.observation.clone(),
        reports: report.reports(),
    }
}

fn two_pages() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/one") ssr=SsrMode::Static(StaticRoute::new()) view=|| "one"/>
                <Route path=path!("/two") ssr=SsrMode::Static(StaticRoute::new()) view=|| "two"/>
            </Routes>
        </Router>
    }
}

fn root_page() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/") ssr=SsrMode::Static(StaticRoute::new()) view=|| "root"/>
            </Routes>
        </Router>
    }
}

fn parameterized_page() -> impl IntoView {
    let ids = StaticRoute::new().prerender_params(|| async {
        let mut params = StaticParamsMap::new();
        params.insert("id", vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
        params
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/item/:id") ssr=SsrMode::Static(ids) view=|| "item"/>
            </Routes>
        </Router>
    }
}

/// Paths of the pages under `dir`, relative to it with `/` between segments,
/// sorted.
///
/// Written for a site root that holds `.html` pages, directories of them, and
/// entries whose name starts with a dot. Those entries are skipped: the adapter
/// keeps response metadata, named after its page, in such a directory, and no
/// route of this spec has a segment that starts with a dot. Any other entry
/// fails the spec, so that this rule is revisited.
fn pages(dir: &Path) -> Vec<String> {
    fn collect(dir: &Path, prefix: &str, pages: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("the site root exists") {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().expect("UTF-8 entry names");
            if name.starts_with('.') {
                continue;
            }
            let path = format!("{prefix}{name}");
            if entry.file_type().unwrap().is_dir() {
                collect(&entry.path(), &format!("{path}/"), pages);
            } else {
                assert!(
                    name.ends_with(".html"),
                    "pages() is written for `.html` pages and dot-prefixed entries; \
                     revisit it for {path}"
                );
                pages.push(path);
            }
        }
    }
    let mut found = Vec::new();
    collect(dir, "", &mut found);
    found.sort();
    found
}

/// The child of [`prebuild`].
fn generate(generation: &str, routes: &str) -> (Option<Vec<String>>, Vec<String>) {
    let root = support::root::TempRoot::new("runtime_absent_prebuild");
    let options = LeptosOptions::builder()
        .output_name("prebuild")
        .site_root(root.path().to_string_lossy().into_owned())
        .build();
    let generator = match routes {
        "TwoPages" => adapter::generate_route_list_with_ssg(two_pages).1,
        "RootPage" => adapter::generate_route_list_with_ssg(root_page).1,
        "ParameterizedPage" => adapter::generate_route_list_with_ssg(parameterized_page).1,
        other => panic!("this spec has no static routes named {other}"),
    };
    let refused =
        |outcome: Result<adapter::StaticGenerationReport, adapter::StaticGenerationError>| {
            outcome.err().map(|error| {
                let mut paths: Vec<String> = error
                    .failures()
                    .iter()
                    .map(|(path, _)| path.clone())
                    .collect();
                paths.sort();
                paths
            })
        };
    let refused = match generation {
        "OnASystem" => support::runtime::run_with(ntex::rt::DefaultRuntime, move || async move {
            refused(generator.try_generate(&options).await)
        }),
        "OnASystemInAScopeOpenedByHand" => {
            support::runtime::run_with(ntex::rt::DefaultRuntime, move || async move {
                let _scope = adapter::RequestScope::new();
                refused(generator.try_generate(&options).await)
            })
        }
        "WithoutASystem" => {
            futures::executor::block_on(
                async move { refused(generator.try_generate(&options).await) },
            )
        }
        other => panic!("this spec has no generation named {other}"),
    };
    (refused, pages(root.path()))
}

fn scenario(case: &str) {
    if let Some((name, ask)) = case
        .strip_prefix("Closed ")
        .and_then(|asked| asked.split_once(' '))
    {
        return process::observed(answer_after_the_scope_closed(name, ask));
    }
    match case.split_once(' ') {
        Some((generation, routes)) => process::observed(generate(generation, routes)),
        None if case == "WithoutASystem" => process::observed(answer_without_a_system()),
        None => process::observed(serve_in(case)),
    }
}

/// What `attempt` gives, as text: `panicked`, or its result.
fn caught<T: std::fmt::Debug>(attempt: impl FnOnce() -> T) -> String {
    support::panics::quiet(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(attempt)))
        .map(|result| format!("{result:?}"))
        .unwrap_or_else(|_| "panicked".to_owned())
}

/// What the constructors of the request and the response of a server
/// function give, each then taken, on the thread of an ntex System without
/// `RequestRuntime` and without a route of the adapter.
fn server_fn_values_on_a_system() -> Vec<String> {
    support::runtime::run_with(ntex::rt::DefaultRuntime, || async {
        let parts = || {
            let (req, payload, ()) = test::TestRequest::with_uri("/plain").to_http_parts();
            (req, payload)
        };
        vec![
            format!(
                "NtexRequest::from {}",
                caught(|| adapter::NtexRequest::from(parts())
                    .try_take()
                    .map(|(req, _)| req.path().to_owned()))
            ),
            format!(
                "NtexServerResponse::from {}",
                caught(
                    || adapter::NtexServerResponse::from(web::HttpResponse::Ok().build())
                        .try_take()
                        .map(|response| response.status().as_u16())
                )
            ),
            format!(
                "generate_request_and_parts {}",
                caught(|| {
                    let (req, payload) = parts();
                    adapter::generate_request_and_parts(req, payload)
                        .and_then(|(request, _)| request.try_take())
                        .map(|(req, _)| req.path().to_owned())
                })
            ),
        ]
    })
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(served(form)) as the_routes_of_the_surface_on_a_system_without_request_runtime {
        let form = Form::BlockOnInitService;

        to answer_each_request { have(unserved) equal("[]".to_owned()) }
        to report_no_missing_scope { have(reports) equal(0) }

        when a_worker_of_web_server_serves_them_under_ntex_main {
            let form = Form::NtexMain;
            to answer_each_request { have(unserved) equal("[]".to_owned()) }
            to report_no_missing_scope { have(reports) equal(0) }
        }

        when a_worker_of_web_server_serves_them_under_run {
            let form = Form::RunServer;
            to answer_each_request { have(unserved) equal("[]".to_owned()) }
            to report_no_missing_scope { have(reports) equal(0) }
        }

        when a_test_under_ntex_test_serves_them {
            let form = Form::NtexTest;
            to answer_each_request { have(unserved) equal("[]".to_owned()) }
            to report_no_missing_scope { have(reports) equal(0) }
        }
    }

    expect(registrations_against_their_class(scope)) as each_route_of_the_surface_registered_without_a_system {
        let scope = ScopeByHand::Absent;
        to panics_with_the_recipe_when_it_runs_the_application { equal(Vec::<String>::new()) }

        when a_request_scope_is_open_on_its_thread {
            let scope = ScopeByHand::Open;
            to returns { equal(Vec::<String>::new()) }
        }
    }

    expect(answered_without_a_system()) as a_request_answered_without_a_system_and_without_a_scope {
        to is_answered_with_500 { have(statuses) equal("[500, 500]".to_owned()) }
        to reports_the_missing_scope_once { have(reports) equal(1) }
    }

    expect(answers_after_the_scope_closed(expected)) as a_route_that_runs_the_application_after_its_request_scope_closed_without_a_system {
        when its_handler_decides_the_answer_before_it_needs_application_code {
            let expected = BEFORE_APPLICATION;
            to answers_as_its_handler_decides_and_reports_no_missing_scope { equal(Vec::<String>::new()) }
        }

        when its_handler_needs_application_code {
            let expected = WITH_APPLICATION;
            to answers_500_and_reports_the_missing_scope_once { equal(Vec::<String>::new()) }
        }
    }

    expect(server_fn_values_on_a_system()) as the_values_of_a_server_function_created_on_a_system_without_request_runtime {
        to are_registered_in_the_scope_that_the_adapter_opens {
            equal(vec![
                r#"NtexRequest::from Ok("/plain")"#.to_owned(),
                "NtexServerResponse::from Ok(200)".to_owned(),
                r#"generate_request_and_parts Ok("/plain")"#.to_owned(),
            ])
        }
    }

    expect(prebuild(generation, routes)) as static_generation_without_request_runtime {
        let routes = StaticRoutes::TwoPages;

        when it_runs_on_a_system {
            let generation = Generation::OnASystem;

            to publishes_every_page {
                have(outcome) equal(r#"(None, ["one.html", "two.html"])"#.to_owned())
            }
            to reports_no_missing_scope { have(reports) equal(0) }

            when the_application_has_only_a_root_page {
                let routes = StaticRoutes::RootPage;
                to publishes_every_page { have(outcome) equal(r#"(None, ["index.html"])"#.to_owned()) }
            }

            when a_page_is_prerendered_for_several_parameters {
                let routes = StaticRoutes::ParameterizedPage;
                to publishes_every_page {
                    have(outcome) equal(r#"(None, ["item/a.html", "item/b.html", "item/c.html"])"#.to_owned())
                }
            }
        }

        when it_runs_on_a_system_inside_a_request_scope_opened_by_hand {
            let generation = Generation::OnASystemInAScopeOpenedByHand;
            to publishes_every_page {
                have(outcome) equal(r#"(None, ["one.html", "two.html"])"#.to_owned())
            }
            to reports_no_missing_scope { have(reports) equal(0) }
        }

        when it_runs_without_a_system_and_without_a_request_scope {
            let generation = Generation::WithoutASystem;

            to refuses_every_path_and_publishes_nothing {
                have(outcome) equal(r#"(Some(["/one", "/two"]), [])"#.to_owned())
            }
            to reports_the_missing_scope_once { have(reports) equal(1) }

            when the_application_has_only_a_root_page {
                let routes = StaticRoutes::RootPage;
                to refuses_every_path_and_publishes_nothing {
                    have(outcome) equal(r#"(Some([""]), [])"#.to_owned())
                }
            }

            when a_page_is_prerendered_for_several_parameters {
                let routes = StaticRoutes::ParameterizedPage;
                to refuses_every_path_and_publishes_nothing {
                    have(outcome) equal(r#"(Some(["/item/a", "/item/b", "/item/c"]), [])"#.to_owned())
                }
            }
        }
    }
}

/// Child processes of this binary, one fresh process for each case.
mod process {
    use super::support::runtime::{DEADLINE_VARIABLE, limits_from};
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };

    /// The environment variable that carries the case to the child.
    const CASE: &str = "LEPTOS_NTEX_PROCESS_CASE";
    /// The prefix of the line that carries the observation of the child.
    const OBSERVED: &str = "OBSERVED ";

    /// What a child process reported.
    #[derive(Debug)]
    pub struct Report {
        /// The value of the `OBSERVED` line that the child printed; empty when
        /// it printed none.
        pub observation: String,
        /// The lines that the child wrote to stderr.
        pub stderr_lines: Vec<String>,
    }

    impl Report {
        /// The lines of [`Report::stderr_lines`] that report a missing scope.
        pub fn reports(&self) -> usize {
            self.stderr_lines
                .iter()
                .filter(|line| line.contains(super::MISSING_SCOPE))
                .count()
        }
    }

    /// Re-executes this test binary as a child that plays `case` in the test
    /// `role_test_path`, and kills it when its output is not closed within
    /// the limit of a run of `support::runtime`.
    pub fn fresh(role_test_path: &str, case: &str) -> Report {
        let mut child = Command::new(std::env::current_exe().expect("the path of this binary"))
            .args(["--exact", role_test_path, "--nocapture", "--test-threads=1"])
            .env(CASE, case)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn a child process");
        let (closed, closed_rx) = mpsc::channel();
        let read = |mut pipe: Box<dyn Read + Send>| {
            let closed = closed.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                let _ = closed.send(());
                text
            })
        };
        let stdout = read(Box::new(child.stdout.take().unwrap()));
        let stderr = read(Box::new(child.stderr.take().unwrap()));
        let limit = limits_from(std::env::var_os(DEADLINE_VARIABLE).as_deref()).run_ms;
        let deadline = Instant::now() + Duration::from_millis(limit);
        for _pipe in 0..2 {
            let left = deadline.saturating_duration_since(Instant::now());
            if closed_rx.recv_timeout(left).is_err() {
                let _ = child.kill();
                break;
            }
        }
        let _ = child.wait().expect("wait for the child process");
        let stdout = stdout.join().expect("read the stdout of the child");
        let stderr = stderr.join().expect("read the stderr of the child");
        Report {
            observation: stdout
                .lines()
                .find_map(|line| line.strip_prefix(OBSERVED))
                .unwrap_or_default()
                .to_owned(),
            stderr_lines: stderr.lines().map(str::to_owned).collect(),
        }
    }

    /// The case of this process when it is a child.
    pub fn case() -> Option<String> {
        std::env::var(CASE).ok()
    }

    /// In the child: runs `scenario` for the requested case and exits. A
    /// no-op in the parent.
    pub fn play(scenario: impl FnOnce(&str)) {
        if let Some(case) = case() {
            scenario(&case);
            exit();
        }
    }

    /// Ends the child.
    pub fn exit() -> ! {
        let _ = std::io::stdout().flush();
        std::process::exit(0)
    }

    /// Prints the `OBSERVED` line of the child.
    pub fn observed(value: impl std::fmt::Debug) {
        // libtest has already written the name of the role without a line
        // break.
        println!("\n{OBSERVED}{value:?}");
    }
}
