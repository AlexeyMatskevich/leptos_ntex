//! Which starts of the adapter install its executor on `any_spawner`.
//!
//! The executor is installed at most once per process, so each start runs in
//! a fresh child process: the parent re-executes this binary with the role
//! [`process_role`] and the name of the start, and the child performs the
//! start, then installs an executor of its own, [`Probe`], then calls
//! `try_init_executor`, and prints the two outcomes.
//!
//! A start is a name of the class `Start` of `support::surface`, or a name of
//! its class `ApplicationRoute` with one request that runs the application
//! through it: a route of a page renders the page, a route of server
//! functions calls one, and `handle_response_inner` is called as a request
//! handler calls it, without a poll of its response. The start
//! `get_server_fn_service` looks up a path without a server function; the
//! lookup of a registered one is a start of its own.
//!
//! The names of the classes `PlainRoute` and `No` have starts too: the route
//! of `site_pkg_dir_service` serves a request for a file that is not there,
//! `RequestRuntime` runs a System that does nothing, and each function of
//! the class `No` is called once outside a request. The names of
//! [`NOTHING_TO_START`] have no start.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_router::{Method, RouteList, SsrMode};
use lets_expect::*;
use ntex::web::{App, DefaultError, test};
use support::surface::{Runs, SURFACE};

/// The child's outcomes when the start installed the executor of the
/// adapter: [`Probe`] is refused and `try_init_executor` succeeds.
const ADAPTER_EXECUTOR: &str = "(AlreadySet, Installed)";

/// The child's outcomes when the start left the executor to the first
/// installer: [`Probe`] is installed and `try_init_executor` is refused.
const FIRST_INSTALLER: &str = "(Installed, AlreadySet)";

/// The names of the class `No` of the surface that this specification does
/// not start: types, with their methods, and constants.
const NOTHING_TO_START: &[&str] = &[
    "DEFAULT_PAYLOAD_LIMIT",
    "DEFAULT_WS_CHANNEL_BUFFER",
    "LeptosServerFnConfig",
    "PanicResponse",
    "Request",
    "RequestAccessError",
    "RequestScope",
    "PinnedHtmlStream",
    "ResponseOptions",
    "ResponseParts",
    "NtexRouteListing",
    "NtexExecutor",
    "NtexRequest",
    "NtexServerFnBackend",
    "NtexServerResponse",
    "StaticGenerationError",
    "StaticGenerationReport",
    "StaticPolicyError",
    "StaticRoutePolicy",
    "StaticStorageError",
    "StaticStorageLimits",
    "StaticWorkLimits",
];

/// The outcome of an attempt to install an executor.
#[derive(Debug)]
enum Install {
    Installed,
    AlreadySet,
}

impl From<Result<(), any_spawner::ExecutorError>> for Install {
    fn from(result: Result<(), any_spawner::ExecutorError>) -> Self {
        match result {
            Ok(()) => Self::Installed,
            Err(any_spawner::ExecutorError::AlreadySet) => Self::AlreadySet,
        }
    }
}

/// An executor of this specification that runs nothing.
struct Probe;

impl any_spawner::CustomExecutor for Probe {
    fn spawn(&self, _: any_spawner::PinnedFuture<()>) {}
    fn spawn_local(&self, _: any_spawner::PinnedLocalFuture<()>) {}
    fn poll_local(&self) {}
}

#[component]
fn Page() -> impl IntoView {
    view! { <p>"page"</p> }
}

/// Runs `future` on a System whose runner opens a request scope.
fn on_ntex<F: std::future::Future + 'static>(future: F) -> F::Output {
    ntex::rt::System::build()
        .testing()
        .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(future)
}

fn static_generation() {
    let root = support::root::TempRoot::new("executor_clean_start");
    let options = LeptosOptions::builder()
        .output_name("executor_clean_start")
        .site_root(root.path().to_string_lossy().into_owned())
        .build();
    let generator = adapter::StaticRouteGenerator::new(&RouteList::default(), Page, || {});
    let _ = on_ntex(async move { generator.try_generate(&options).await });
}

#[server(name = Registered, prefix = "/executor_clean_start", endpoint = "registered", server = adapter::NtexServerFnBackend)]
async fn registered() -> Result<(), ServerFnError> {
    Ok(())
}

/// Looks up the service of a path without a server function.
fn server_function_service() {
    let _ = adapter::get_server_fn_service(
        "/executor_clean_start/unregistered",
        &ntex::http::Method::POST,
    );
}

/// Looks up the service of [`Registered`].
fn registered_server_function_service() {
    let _ = adapter::get_server_fn_service(
        <Registered as server_fn::ServerFn>::PATH,
        &ntex::http::Method::POST,
    )
    .expect("the function is registered");
}

fn no_stream(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async { Box::pin(futures::stream::empty()) as PinnedStream<String> })
}

fn response_of_an_application_handler() {
    on_ntex(async {
        // The call is the start; the response is not polled.
        drop(adapter::handle_response_inner(
            || {},
            || "page",
            test::TestRequest::get().to_http_request(),
            no_stream,
        ));
    });
}

fn request_to_a_rendered_route() {
    on_ntex(async {
        let app = test::init_service(App::new().route(
            "/",
            adapter::render_app_async::<_, DefaultError>(Page, Method::Get),
        ))
        .await;
        let _ = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
    });
}

/// Serves `request` with an App over the options of a new site root that
/// `routes` gives its routes.
macro_rules! serve_one {
    ($routes:expr, $request:expr) => {{
        let root = support::root::TempRoot::new("executor_clean_start");
        let options = LeptosOptions::builder()
            .output_name("executor_clean_start")
            .site_root(root.path().to_string_lossy().into_owned())
            .build();
        on_ntex(async move {
            let app = test::init_service(($routes)(App::new().state(options))).await;
            let _ = test::read_body(test::call_service(&app, $request.to_request()).await).await;
        });
    }};
}

/// The page `/` of a route list built without the route walk, which would
/// install the executor itself.
fn page_listing() -> Vec<adapter::NtexRouteListing> {
    vec![adapter::NtexRouteListing::new(
        "/".to_owned(),
        SsrMode::Async,
        [Method::Get],
        vec![],
    )]
}

/// A GET of `/` to the route that `route` builds.
fn page_request(route: fn() -> ntex::web::Route<DefaultError>) {
    serve_one!(
        |app: App<_, _, DefaultError>| app.route("/", route()),
        test::TestRequest::get().uri("/")
    );
}

/// A GET of a path without a file to the route that `route` builds.
fn fallback_request(route: fn() -> ntex::web::Route<DefaultError>) {
    serve_one!(
        |app: App<_, _, DefaultError>| app.route("/{tail}*", route()),
        test::TestRequest::get().uri("/missing")
    );
}

/// A POST that calls [`Registered`] to the route that `route` builds.
fn function_request(route: fn() -> ntex::web::Route<DefaultError>) {
    serve_one!(
        |app: App<_, _, DefaultError>| app.route("/executor_clean_start/{tail}*", route()),
        test::TestRequest::post()
            .uri(<Registered as server_fn::ServerFn>::PATH)
            .header("content-type", "application/x-www-form-urlencoded")
    );
}

/// A GET of a file that is not there to the route of `site_pkg_dir_service`.
fn package_request() {
    let root = support::root::TempRoot::new("executor_clean_start");
    let options = LeptosOptions::builder()
        .output_name("executor_clean_start")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    on_ntex(async move {
        let app = test::init_service(
            App::new().service(adapter::site_pkg_dir_service::<DefaultError>(&options)),
        )
        .await;
        let _ = test::read_body(
            test::call_service(
                &app,
                test::TestRequest::get().uri("/pkg/missing.js").to_request(),
            )
            .await,
        )
        .await;
    });
}

/// What the child performs for the start `name`; `None` for a name that this
/// specification does not know.
fn start(name: &str) -> Option<fn()> {
    Some(match name {
        "nothing" => || {},
        "generate_route_list" => || drop(adapter::generate_route_list(Page)),
        "generate_route_list_with_exclusions" => {
            || drop(adapter::generate_route_list_with_exclusions(Page, None))
        }
        "generate_route_list_with_ssg" => || drop(adapter::generate_route_list_with_ssg(Page)),
        "generate_route_list_with_exclusions_and_ssg" => || {
            drop(adapter::generate_route_list_with_exclusions_and_ssg(
                Page, None,
            ))
        },
        "generate_route_list_with_exclusions_and_ssg_and_context" => || {
            drop(
                adapter::generate_route_list_with_exclusions_and_ssg_and_context(Page, None, || {}),
            )
        },
        "try_init_executor" => {
            || adapter::try_init_executor().expect("the first explicit installation succeeds")
        }
        "StaticRouteGenerator" => static_generation,
        "get_server_fn_service" => server_function_service,
        "get_server_fn_service of a registered function" => registered_server_function_service,
        "handle_response_inner" => response_of_an_application_handler,
        "render_app_async" => request_to_a_rendered_route,
        "render_app_async_with_context" => {
            || page_request(|| adapter::render_app_async_with_context(|| {}, Page, Method::Get))
        }
        "render_app_to_stream" => {
            || page_request(|| adapter::render_app_to_stream(Page, Method::Get))
        }
        "render_app_to_stream_in_order" => {
            || page_request(|| adapter::render_app_to_stream_in_order(Page, Method::Get))
        }
        "render_app_to_stream_in_order_with_context" => || {
            page_request(|| {
                adapter::render_app_to_stream_in_order_with_context(|| {}, Page, Method::Get)
            })
        },
        "render_app_to_stream_with_context" => {
            || page_request(|| adapter::render_app_to_stream_with_context(|| {}, Page, Method::Get))
        }
        "render_app_to_stream_with_context_and_replace_blocks" => || {
            page_request(|| {
                adapter::render_app_to_stream_with_context_and_replace_blocks(
                    || {},
                    Page,
                    Method::Get,
                    true,
                )
            })
        },
        "file_and_error_handler" => {
            || fallback_request(|| adapter::file_and_error_handler(|_: LeptosOptions| Page()))
        }
        "file_and_error_handler_with_context" => || {
            fallback_request(|| {
                adapter::file_and_error_handler_with_context(|| {}, |_: LeptosOptions| Page())
            })
        },
        "handle_server_fns" => || function_request(adapter::handle_server_fns),
        "handle_server_fns_with_context" => {
            || function_request(|| adapter::handle_server_fns_with_context(|| {}))
        }
        "LeptosRoutes" => || {
            use adapter::LeptosRoutes;
            serve_one!(
                |app: App<_, _, DefaultError>| app.leptos_routes(page_listing(), Page),
                test::TestRequest::get().uri("/")
            );
        },
        "site_pkg_dir_service" => package_request,
        "RequestRuntime" => || on_ntex(async {}),
        "extract" => || {
            drop(futures::executor::block_on(adapter::extract::<
                ntex::web::HttpRequest,
            >()))
        },
        "extract_with_err" => || {
            drop(futures::executor::block_on(adapter::extract_with_err::<
                ntex::web::HttpRequest,
                DefaultError,
            >()))
        },
        "redirect" => || adapter::redirect("/"),
        "generate_request_and_parts" => || {
            let (req, payload) = test::TestRequest::get().to_http_parts();
            drop(adapter::generate_request_and_parts(req, payload));
        },
        "register_explicit" => adapter::register_explicit::<Registered>,
        "server_fn_paths" => || {
            let _ = adapter::server_fn_paths().count();
        },
        "register_leptos_routes" => || {
            serve_one!(
                |app: App<_, _, DefaultError>| app
                    .configure(|cfg| adapter::register_leptos_routes(cfg, page_listing(), Page)),
                test::TestRequest::get().uri("/")
            );
        },
        _ => return None,
    })
}

fn scenario(case: &str) {
    let start = start(case).unwrap_or_else(|| panic!("this spec has no start named {case}"));
    start();
    let probe = Install::from(any_spawner::Executor::init_custom_executor(Probe));
    let adapter = Install::from(adapter::try_init_executor());
    process::observed((probe, adapter));
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

/// The outcomes that the child printed after the start `name`, or how the
/// child failed.
fn after(name: &str) -> Result<String, String> {
    let report = process::fresh("process_role", name);
    if report.success {
        Ok(report.observation)
    } else {
        Err(format!(
            "the child failed; its stderr: {:?}",
            report.stderr_lines
        ))
    }
}

/// Each name of the classes `Start` and `ApplicationRoute` of the surface
/// whose start does not install the executor of the adapter, with what it
/// did.
fn starts_without_the_adapter_executor() -> Vec<String> {
    SURFACE
        .iter()
        .filter(|(_, runs)| matches!(runs, Runs::Start | Runs::ApplicationRoute))
        .map(|(name, _)| *name)
        .filter_map(|name| match start(name) {
            None => Some(format!("{name}: no start in this spec")),
            Some(_) => match after(name) {
                Ok(observed) if observed == ADAPTER_EXECUTOR => None,
                observed => Some(format!("{name}: {observed:?}")),
            },
        })
        .collect()
}

/// Each name of the classes `PlainRoute` and `No` of the surface whose start
/// installs the executor of the adapter, with what it did, and each name of
/// [`NOTHING_TO_START`] that is not a name of the class `No`.
fn starts_that_install_the_adapter_executor_against_their_class() -> Vec<String> {
    let misfiled = NOTHING_TO_START.iter().filter_map(|name| {
        match SURFACE.iter().find(|(row, _)| row == name) {
            Some((_, Runs::No)) => None,
            row => Some(format!(
                "{name}: listed as having nothing to start, but its row is {row:?}"
            )),
        }
    });
    let started = SURFACE
        .iter()
        .filter(|(name, runs)| {
            matches!(runs, Runs::PlainRoute | Runs::No) && !NOTHING_TO_START.contains(name)
        })
        .map(|(name, _)| *name)
        .filter_map(|name| match start(name) {
            None => Some(format!("{name}: no start in this spec")),
            Some(_) => match after(name) {
                Ok(observed) if observed == FIRST_INSTALLER => None,
                observed => Some(format!("{name}: {observed:?}")),
            },
        });
    misfiled.chain(started).collect()
}

lets_expect! {
    expect(after(name)) as a_fresh_process {
        when nothing_of_the_adapter_runs {
            let name = "nothing";
            to leaves_the_executor_to_the_first_installer { equal(Ok(FIRST_INSTALLER.to_owned())) }
        }

        when the_route_list_is_generated {
            let name = "generate_route_list";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_route_list_is_generated_with_exclusions {
            let name = "generate_route_list_with_exclusions";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_route_list_is_generated_with_a_static_generator {
            let name = "generate_route_list_with_ssg";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_route_list_is_generated_with_exclusions_and_a_static_generator {
            let name = "generate_route_list_with_exclusions_and_ssg";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_route_list_is_generated_with_exclusions_a_static_generator_and_context {
            let name = "generate_route_list_with_exclusions_and_ssg_and_context";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_executor_is_installed_explicitly {
            let name = "try_init_executor";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when a_generator_built_from_a_route_list_generates_static_pages {
            let name = "StaticRouteGenerator";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when the_service_of_a_server_function_is_looked_up {
            let name = "get_server_fn_service";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }

            when a_function_is_registered_at_the_path {
                let name = "get_server_fn_service of a registered function";
                to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
            }
        }

        when an_application_handler_renders_a_response {
            let name = "handle_response_inner";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }

        when a_rendered_route_serves_a_request {
            let name = "render_app_async";
            to installs_the_executor_of_the_adapter { equal(Ok(ADAPTER_EXECUTOR.to_owned())) }
        }
    }

    expect(starts_without_the_adapter_executor()) as each_start_of_the_surface {
        to installs_the_executor_of_the_adapter { equal(Vec::<String>::new()) }
    }

    expect(starts_that_install_the_adapter_executor_against_their_class()) as each_name_of_the_surface_that_neither_installs_nor_serves {
        to leaves_the_executor_to_the_first_installer { equal(Vec::<String>::new()) }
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
        /// Whether the child exited with status 0.
        pub success: bool,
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
        let status = child.wait().expect("wait for the child process");
        let stdout = stdout.join().expect("read the stdout of the child");
        let stderr = stderr.join().expect("read the stderr of the child");
        Report {
            observation: stdout
                .lines()
                .find_map(|line| line.strip_prefix(OBSERVED))
                .unwrap_or_default()
                .to_owned(),
            stderr_lines: stderr.lines().map(str::to_owned).collect(),
            success: status.success(),
        }
    }

    /// In the child: runs `scenario` for the requested case and exits. A
    /// no-op in the parent.
    pub fn play(scenario: impl FnOnce(&str)) {
        if let Ok(case) = std::env::var(CASE) {
            scenario(&case);
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    }

    /// Prints the `OBSERVED` line of the child.
    pub fn observed(value: impl std::fmt::Debug) {
        // libtest has already written the name of the role without a line
        // break.
        println!("\n{OBSERVED}{value:?}");
    }
}
