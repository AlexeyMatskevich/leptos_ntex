//! Which starts of the adapter install its executor on `any_spawner`.
//!
//! The executor is installed at most once per process, so each start runs in
//! a fresh child process: the parent re-executes this binary with the role
//! [`process_role`] and the name of the start, and the child performs the
//! start, then installs an executor of its own, [`Probe`], then calls
//! `try_init_executor`, and prints the two outcomes.
//!
//! A start is a name of the class `Start` of `support::surface`, or a name of
//! its class `ApplicationRoute`: the routes that it builds, built on a System
//! without a request, and `handle_response_inner`, called as a request
//! handler calls it, without a poll of its response. The start
//! `get_server_fn_service` looks up a path without a server function; the
//! lookup of a registered one is a start of its own.
//!
//! The server function of this binary, [`Registered`], has a middleware
//! factory that tries to install [`Probe`] whenever it runs, so a start that
//! runs the factory before the adapter installs its executor leaves the
//! executor to [`Probe`].
//!
//! The names of the classes `PlainRoute` and `No` have starts too: the route
//! of `site_pkg_dir_service` serves a request for a file that is not there,
//! `RequestRuntime` and `REQUEST_RUNTIME` each run a System that does
//! nothing, and each function of the class `No` is called once outside a
//! request. The names of [`NOTHING_TO_START`] have no start.
//!
//! The last specification, `the_entries_of_one_process`, is for the developer
//! of an application who calls `try_init_executor` and reads the stderr of
//! the process: the adapter makes one attempt per process to install its
//! executor and gives its outcome to each entry. A child with the role
//! [`entries_role`] plays an [`Order`] of steps, writes a line to stderr
//! after each of them and prints the [`Outcome`] of each explicit entry and
//! of [`Probe`]; the parent compares the whole stderr of the child. Its
//! levels are who installed the executor first, the order of the lazy and
//! the explicit entries, and whether several threads enter at once. After
//! another installer, the entry that makes the attempt reports it: an
//! explicit entry by its result, a lazy entry by one warning.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_router::{Method, RouteList, SsrMode};
use lets_expect::*;
use ntex::web::{App, test};
use support::process;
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

fn static_generation() {
    let root = support::root::TempRoot::new("executor_clean_start");
    let options = LeptosOptions::builder()
        .output_name("executor_clean_start")
        .site_root(root.path().to_string_lossy().into_owned())
        .build();
    support::runtime::run(move || async move {
        let generator = adapter::StaticRouteGenerator::new(&RouteList::default(), Page, || {});
        let _ = generator.try_generate(&options).await;
    });
}

/// A server-function middleware that passes the service through unchanged.
struct PassThrough;

impl server_fn::middleware::Layer<adapter::NtexRequest, adapter::NtexServerResponse>
    for PassThrough
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<
            adapter::NtexRequest,
            adapter::NtexServerResponse,
        >,
    ) -> server_fn::middleware::BoxedService<adapter::NtexRequest, adapter::NtexServerResponse>
    {
        inner
    }
}

/// The middleware factory of [`Registered`]: application code that tries to
/// install [`Probe`], as an application that brings an executor of its own
/// would.
fn installing_a_probe() -> PassThrough {
    let _ = any_spawner::Executor::init_custom_executor(Probe);
    PassThrough
}

#[server(name = Registered, prefix = "/executor_clean_start", endpoint = "registered", server = adapter::NtexServerFnBackend)]
#[middleware(installing_a_probe())]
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
    support::runtime::run(|| async {
        // The call is the start; the response is not polled.
        drop(adapter::handle_response_inner(
            || {},
            || "page",
            test::TestRequest::get().to_http_request(),
            ntex::http::Payload::None,
            no_stream,
        ));
    });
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

/// Builds the route that `route` gives on a System, without a request.
fn registration(route: fn() -> ntex::web::Route<()>) {
    support::runtime::run(move || async move { drop(route()) });
}

/// A GET of a file that is not there to the route of `site_pkg_dir_service`.
fn package_request() {
    let root = support::root::TempRoot::new("executor_clean_start");
    let options = LeptosOptions::builder()
        .output_name("executor_clean_start")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    support::runtime::run(move || async move {
        let app = test::init_service(
            App::new().service(adapter::site_pkg_dir_service::<(), ()>(&options)),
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
        "render_app_async" => || registration(|| adapter::render_app_async(Page, Method::Get)),
        "render_app_async_with_context" => {
            || registration(|| adapter::render_app_async_with_context(|| {}, Page, Method::Get))
        }
        "render_app_to_stream" => {
            || registration(|| adapter::render_app_to_stream(Page, Method::Get))
        }
        "render_app_to_stream_in_order" => {
            || registration(|| adapter::render_app_to_stream_in_order(Page, Method::Get))
        }
        "render_app_to_stream_in_order_with_context" => || {
            registration(|| {
                adapter::render_app_to_stream_in_order_with_context(|| {}, Page, Method::Get)
            })
        },
        "render_app_to_stream_with_context" => {
            || registration(|| adapter::render_app_to_stream_with_context(|| {}, Page, Method::Get))
        }
        "render_app_to_stream_with_context_and_replace_blocks" => || {
            registration(|| {
                adapter::render_app_to_stream_with_context_and_replace_blocks(
                    || {},
                    Page,
                    Method::Get,
                    true,
                )
            })
        },
        "file_and_error_handler" => {
            || registration(|| adapter::file_and_error_handler(|_: LeptosOptions| Page()))
        }
        "file_and_error_handler_with_context" => || {
            registration(|| {
                adapter::file_and_error_handler_with_context(|| {}, |_: LeptosOptions| Page())
            })
        },
        "handle_server_fns" => || registration(adapter::handle_server_fns),
        "handle_server_fns_with_context" => {
            || registration(|| adapter::handle_server_fns_with_context(|| {}))
        }
        "LeptosRoutes" => || {
            use adapter::LeptosRoutes;
            support::runtime::run(|| async {
                drop(App::default().leptos_routes(page_listing(), Page))
            });
        },
        "leptos_routes_service" => || {
            support::runtime::run(|| async {
                drop(App::default().service(adapter::leptos_routes_service(page_listing(), Page)))
            });
        },
        "leptos_routes_service_with_context" => || {
            support::runtime::run(|| async {
                drop(
                    App::default().service(adapter::leptos_routes_service_with_context(
                        page_listing(),
                        || {},
                        Page,
                    )),
                )
            });
        },
        "site_pkg_dir_service" => package_request,
        "RequestRuntime" => || support::runtime::run(|| async {}),
        "REQUEST_RUNTIME" => || support::runtime::run_with(adapter::REQUEST_RUNTIME, || async {}),
        "extract" => || {
            drop(futures::executor::block_on(adapter::extract::<
                ntex::web::HttpRequest,
            >()))
        },
        "extract_with_state" => || {
            drop(futures::executor::block_on(adapter::extract_with_state::<
                ntex::web::HttpRequest,
                (),
            >(&())))
        },
        "redirect" => || adapter::redirect("/"),
        "generate_request_and_parts" => || {
            let (req, payload, ()) = test::TestRequest::get().to_http_parts();
            drop(adapter::generate_request_and_parts(req, payload));
        },
        "register_explicit" => adapter::register_explicit::<Registered>,
        "server_fn_paths" => || {
            let _ = adapter::server_fn_paths().count();
        },
        "register_leptos_routes" => {
            || {
                support::runtime::run(|| async {
                    drop(App::default().configure(|cfg| {
                        adapter::register_leptos_routes(cfg, page_listing(), Page)
                    }))
                });
            }
        }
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

/// The outcomes that the child printed after the start `name`.
fn after(name: &str) -> String {
    process::fresh("process_role", name).observation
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
                observed if observed == ADAPTER_EXECUTOR => None,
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
                observed if observed == FIRST_INSTALLER => None,
                observed => Some(format!("{name}: {observed:?}")),
            },
        });
    misfiled.chain(started).collect()
}

/// Opening words of the warning about an executor installed by someone else.
const FOREIGN_EXECUTOR: &str = "an async executor was installed outside";

/// A lazy entry: a call of the adapter that installs its executor before it
/// runs application code and returns no outcome of the installation.
#[derive(Clone, Copy, Debug)]
enum Lazy {
    /// [`server_function_service`].
    ServerFunctionLookup,
    /// `generate_route_list` of [`Page`].
    RouteWalk,
}

/// A step of an [`Order`], which [`perform`] plays.
#[derive(Clone, Copy, Debug)]
enum Step {
    Lazy(Lazy),
    /// A call of `try_init_executor`.
    Explicit,
    /// Another installer installs [`Probe`].
    Another,
    /// [`on_several_threads`], whose threads make the entry of [`First`]
    /// first.
    SeveralThreads(First),
}

/// Which entry each thread of [`on_several_threads`] makes first.
#[derive(Clone, Copy, Debug)]
enum First {
    Lazy,
    Explicit,
}

/// Whether a call of `any_spawner::Executor::poll_local` on a thread
/// returned or panicked.
#[derive(Debug)]
enum Poll {
    Returned,
    Panicked,
}

/// What a step gave the application.
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a child prints the fields as the `Debug` text of its outcomes"
)]
enum Outcome {
    /// The outcome of another installer.
    Another(Install),
    /// The outcome of an explicit entry.
    Explicit(Install),
    /// The outcome of the explicit entry of a thread of
    /// [`on_several_threads`], and its call of `poll_local` after it.
    Thread(Install, Poll),
}

/// An order in which a process enters the adapter.
#[derive(Clone, Copy, Debug)]
enum Order {
    LazyThenExplicit,
    ExplicitThenLazy,
    SeveralThreads,
    AnotherFirstThenLazyThenExplicit,
    AnotherFirstThenExplicitThenLazy,
    AnotherFirstThenOnlyExplicit,
    AnotherFirstThenSeveralThreads,
    AnotherFirstThenSeveralThreadsExplicitFirstThenLazy,
}

impl Order {
    /// The steps of the order.
    fn steps(self) -> &'static [Step] {
        use Lazy::{RouteWalk, ServerFunctionLookup};
        use Step::{Another, Explicit, SeveralThreads};
        match self {
            Order::LazyThenExplicit => &[
                Step::Lazy(ServerFunctionLookup),
                Another,
                Step::Lazy(RouteWalk),
                Explicit,
            ],
            Order::ExplicitThenLazy => &[
                Explicit,
                Another,
                Step::Lazy(ServerFunctionLookup),
                Explicit,
            ],
            Order::SeveralThreads => &[SeveralThreads(First::Lazy), Another],
            Order::AnotherFirstThenLazyThenExplicit => &[
                Another,
                Step::Lazy(ServerFunctionLookup),
                Explicit,
                Step::Lazy(RouteWalk),
            ],
            Order::AnotherFirstThenExplicitThenLazy => &[
                Another,
                Explicit,
                Step::Lazy(ServerFunctionLookup),
                Explicit,
                Step::Lazy(RouteWalk),
            ],
            Order::AnotherFirstThenOnlyExplicit => &[Another, Explicit, Explicit],
            Order::AnotherFirstThenSeveralThreads => &[Another, SeveralThreads(First::Lazy)],
            Order::AnotherFirstThenSeveralThreadsExplicitFirstThenLazy => &[
                Another,
                SeveralThreads(First::Explicit),
                Step::Lazy(RouteWalk),
            ],
        }
    }
}

/// The variants of [`Order`], by which the child finds its case.
const ORDERS: [Order; 8] = [
    Order::LazyThenExplicit,
    Order::ExplicitThenLazy,
    Order::SeveralThreads,
    Order::AnotherFirstThenLazyThenExplicit,
    Order::AnotherFirstThenExplicitThenLazy,
    Order::AnotherFirstThenOnlyExplicit,
    Order::AnotherFirstThenSeveralThreads,
    Order::AnotherFirstThenSeveralThreadsExplicitFirstThenLazy,
];

/// The outcome of an installation of [`Probe`] by another installer.
fn another() -> Install {
    Install::from(any_spawner::Executor::init_custom_executor(Probe))
}

/// The outcome of an explicit entry.
fn explicit() -> Install {
    Install::from(adapter::try_init_executor())
}

/// Four threads that one barrier releases at once, each a lazy and an
/// explicit entry, `first` of them first, then a call of `poll_local`: their
/// outcomes, in the order in which the threads were started.
#[allow(
    clippy::disallowed_methods,
    reason = "a starting line that releases its threads at once: a thread reaches it before any code of the library, in a child process whose end the leaf awaits with a bound"
)]
fn on_several_threads(first: First) -> Vec<Outcome> {
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    let installation = match first {
                        First::Lazy => {
                            server_function_service();
                            explicit()
                        }
                        First::Explicit => {
                            let installation = explicit();
                            server_function_service();
                            installation
                        }
                    };
                    let poll = match std::panic::catch_unwind(any_spawner::Executor::poll_local) {
                        Ok(()) => Poll::Returned,
                        Err(_) => Poll::Panicked,
                    };
                    Outcome::Thread(installation, poll)
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("an entering thread ends"))
            .collect()
    })
}

/// Plays `step`, then writes the line `{step:?} returned` to stderr, and
/// returns what it gave the application.
fn perform(step: Step) -> Vec<Outcome> {
    let outcomes = match step {
        Step::Lazy(Lazy::ServerFunctionLookup) => {
            server_function_service();
            vec![]
        }
        Step::Lazy(Lazy::RouteWalk) => {
            drop(adapter::generate_route_list(Page));
            vec![]
        }
        Step::Explicit => vec![Outcome::Explicit(explicit())],
        Step::Another => vec![Outcome::Another(another())],
        Step::SeveralThreads(first) => on_several_threads(first),
    };
    eprintln!("{step:?} returned");
    outcomes
}

fn entries_scenario(case: &str) {
    let order = ORDERS
        .into_iter()
        .find(|order| format!("{order:?}") == case)
        .unwrap_or_else(|| panic!("this spec has no order named {case}"));
    let outcomes: Vec<Outcome> = order.steps().iter().copied().flat_map(perform).collect();
    process::observed(outcomes);
}

/// The role of a child process that plays an [`Order`].
#[test]
fn entries_role() {
    process::play(entries_scenario);
}

/// What the application saw of a process that entered the adapter in an
/// [`Order`].
#[derive(Debug)]
struct Entries {
    /// The outcomes that the child printed, in the order of its steps.
    outcomes: String,
    /// The lines of the stderr of the child, in their order, each cut after
    /// [`FOREIGN_EXECUTOR`] where it carries it.
    stderr: Vec<String>,
}

fn entries(order: Order) -> Entries {
    let report = process::fresh("entries_role", &format!("{order:?}"));
    Entries {
        outcomes: report.observation,
        stderr: report
            .stderr_lines
            .into_iter()
            .map(|line| match line.find(FOREIGN_EXECUTOR) {
                Some(at) => line[..at + FOREIGN_EXECUTOR.len()].to_owned(),
                None => line,
            })
            .collect(),
    }
}

lets_expect! {
    expect(after(name)) as a_fresh_process {
        when nothing_of_the_adapter_runs {
            let name = "nothing";
            to leaves_the_executor_to_the_first_installer { equal(FIRST_INSTALLER.to_owned()) }
        }

        when the_route_list_is_generated {
            let name = "generate_route_list";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_route_list_is_generated_with_exclusions {
            let name = "generate_route_list_with_exclusions";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_route_list_is_generated_with_a_static_generator {
            let name = "generate_route_list_with_ssg";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_route_list_is_generated_with_exclusions_and_a_static_generator {
            let name = "generate_route_list_with_exclusions_and_ssg";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_route_list_is_generated_with_exclusions_a_static_generator_and_context {
            let name = "generate_route_list_with_exclusions_and_ssg_and_context";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_executor_is_installed_explicitly {
            let name = "try_init_executor";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when a_generator_built_from_a_route_list_generates_static_pages {
            let name = "StaticRouteGenerator";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when the_service_of_a_server_function_is_looked_up {
            let name = "get_server_fn_service";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }

            when a_function_is_registered_at_the_path {
                let name = "get_server_fn_service of a registered function";
                to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
            }
        }

        when an_application_handler_renders_a_response {
            let name = "handle_response_inner";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }

        when a_rendered_route_is_built {
            let name = "render_app_async";
            to installs_the_executor_of_the_adapter { equal(ADAPTER_EXECUTOR.to_owned()) }
        }
    }

    expect(starts_without_the_adapter_executor()) as each_start_of_the_surface {
        to installs_the_executor_of_the_adapter { equal(Vec::<String>::new()) }
    }

    expect(starts_that_install_the_adapter_executor_against_their_class()) as each_name_of_the_surface_that_neither_installs_nor_serves {
        to leaves_the_executor_to_the_first_installer { equal(Vec::<String>::new()) }
    }

    expect(entries(order)) as the_entries_of_one_process {
        let order = Order::LazyThenExplicit;

        to installs_the_executor_of_the_adapter_and_writes_no_warning {
            have(outcomes) equal("[Another(AlreadySet), Explicit(Installed)]".to_owned()),
            have(stderr) equal(vec![
                "Lazy(ServerFunctionLookup) returned".to_owned(),
                "Another returned".to_owned(),
                "Lazy(RouteWalk) returned".to_owned(),
                "Explicit returned".to_owned(),
            ]),
        }

        // Only explicit entries are the start `try_init_executor` above;
        // only lazy entries are specified with the warning in
        // tests/diagnostic_sink_failure.rs.
        when the_application_installs_explicitly_first {
            let order = Order::ExplicitThenLazy;
            to installs_the_executor_of_the_adapter_and_writes_no_warning {
                have(outcomes) equal("[Explicit(Installed), Another(AlreadySet), Explicit(Installed)]".to_owned()),
                have(stderr) equal(vec![
                    "Explicit returned".to_owned(),
                    "Another returned".to_owned(),
                    "Lazy(ServerFunctionLookup) returned".to_owned(),
                    "Explicit returned".to_owned(),
                ]),
            }
        }

        // Each thread enters lazily, then explicitly, then polls the
        // executor.
        when several_threads_enter_at_once {
            let order = Order::SeveralThreads;
            to installs_the_executor_of_the_adapter_and_writes_no_warning {
                have(outcomes) equal("[Thread(Installed, Returned), Thread(Installed, Returned), Thread(Installed, Returned), Thread(Installed, Returned), Another(AlreadySet)]".to_owned()),
                have(stderr) equal(vec![
                    "SeveralThreads(Lazy) returned".to_owned(),
                    "Another returned".to_owned(),
                ]),
            }
        }

        // The sinks of the warning are specified in
        // tests/diagnostic_sink_failure.rs; one explicit entry is the start
        // `nothing` above.
        when another_executor_was_installed_first {
            let order = Order::AnotherFirstThenLazyThenExplicit;

            to refuses_each_explicit_installation_and_warns_once {
                have(outcomes) equal("[Another(Installed), Explicit(AlreadySet)]".to_owned()),
                have(stderr) equal(vec![
                    "Another returned".to_owned(),
                    "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                    "Lazy(ServerFunctionLookup) returned".to_owned(),
                    "Explicit returned".to_owned(),
                    "Lazy(RouteWalk) returned".to_owned(),
                ]),
            }

            when the_application_installs_explicitly_first {
                let order = Order::AnotherFirstThenExplicitThenLazy;
                to refuses_each_explicit_installation_and_writes_no_warning {
                    have(outcomes) equal("[Another(Installed), Explicit(AlreadySet), Explicit(AlreadySet)]".to_owned()),
                    have(stderr) equal(vec![
                        "Another returned".to_owned(),
                        "Explicit returned".to_owned(),
                        "Lazy(ServerFunctionLookup) returned".to_owned(),
                        "Explicit returned".to_owned(),
                        "Lazy(RouteWalk) returned".to_owned(),
                    ]),
                }
            }

            when the_application_only_installs_explicitly {
                let order = Order::AnotherFirstThenOnlyExplicit;
                to refuses_each_explicit_installation_and_writes_no_warning {
                    have(outcomes) equal("[Another(Installed), Explicit(AlreadySet), Explicit(AlreadySet)]".to_owned()),
                    have(stderr) equal(vec![
                        "Another returned".to_owned(),
                        "Explicit returned".to_owned(),
                        "Explicit returned".to_owned(),
                    ]),
                }
            }

            // Each thread enters lazily, then explicitly, then polls the
            // executor.
            when several_threads_enter_at_once {
                let order = Order::AnotherFirstThenSeveralThreads;
                to refuses_each_explicit_installation_and_warns_once {
                    have(outcomes) equal("[Another(Installed), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned)]".to_owned()),
                    have(stderr) equal(vec![
                        "Another returned".to_owned(),
                        "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                        "SeveralThreads(Lazy) returned".to_owned(),
                    ]),
                }
            }

            // Each thread enters explicitly, then lazily, then polls the
            // executor; then the main thread, which made no explicit entry,
            // enters lazily.
            when several_threads_enter_at_once_explicitly_first {
                let order = Order::AnotherFirstThenSeveralThreadsExplicitFirstThenLazy;
                to refuses_each_explicit_installation_and_writes_no_warning {
                    have(outcomes) equal("[Another(Installed), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned), Thread(AlreadySet, Returned)]".to_owned()),
                    have(stderr) equal(vec![
                        "Another returned".to_owned(),
                        "SeveralThreads(Explicit) returned".to_owned(),
                        "Lazy(RouteWalk) returned".to_owned(),
                    ]),
                }
            }
        }
    }
}
