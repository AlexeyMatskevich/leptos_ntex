//! The reports that each `Start` reaches go to their sinks, and the start
//! that made a report finishes with the same outcome when a write to stderr
//! fails or the `tracing` subscriber panics; a start that answers requests
//! finishes with the same outcome when the subscriber panics in a call for
//! the span of a request, also with a payload whose destructor panics.
//!
//! Every observation runs in a fresh child process, since the reports about
//! the process configuration are made at most once per process, and a stderr
//! whose writes fail and a global `tracing` subscriber hold for a whole
//! process: the subject re-executes this binary for the selected leaf, the
//! child performs one start under one sink, writes [`RETURNED`] on stderr
//! once the start has returned and prints its outcome on stdout, and the
//! parent reads the child's stderr.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_ntex_unofficial::generate_route_list;
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::web::test;
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};
use support::root::TempRoot;

const CHILD_START: &str = "LEPTOS_NTEX_DIAG_START";
const CHILD_SINK: &str = "LEPTOS_NTEX_DIAG_SINK";
/// The length of the chain of payloads that a panicking subscriber panics
/// with; `0` for a text payload.
const CHILD_CHAIN: &str = "LEPTOS_NTEX_DIAG_CHAIN";
const OUTCOME: &str = "outcome: ";
const EVENT: &str = "event: ";
/// The line that the child writes on stderr once the start has returned.
const RETURNED: &str = "the start returned";
/// Opening words of the report about a missing request scope.
const MISSING_SCOPE: &str = "leptos_ntex cannot serve requests";
/// Opening words of the report about an executor installed by someone else.
const FOREIGN_EXECUTOR: &str = "an async executor was installed outside";
/// Opening words of the report about a static path that names no page.
const NEVER_ADMITTED: &str = "static generation of /docs/index failed";

/// What the child process does that reaches a report.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// Answers two requests with `handle_response_inner` without a System
    /// and without a request scope.
    PageHandler,
    /// Renders two static paths without a System and without a request
    /// scope.
    StaticGenerator,
    /// Installs an executor first, then lists the routes twice.
    RouteListingAfterForeignExecutor,
    /// Installs an executor first, then, under a request scope, generates
    /// the static pages of two generators that `StaticRouteGenerator::new`
    /// built, one after the other.
    StaticGenerationAfterForeignExecutor,
    /// Installs an executor first, then looks up the service of a path
    /// without a server function twice with `get_server_fn_service`.
    ServerFnServiceAfterForeignExecutor,
    /// Generates the static paths `/docs/plain` and `/docs/index` under a
    /// request scope; the second cannot name the file of a page.
    StaticPathNeverAdmitted,
    /// Under a System whose runner opens a request scope, registers the
    /// route of `render_app_to_stream_with_context` for a page and answers
    /// two requests with it.
    #[cfg(feature = "tracing")]
    PageRoute,
    /// Installs an executor first, then calls `try_init_executor`, then
    /// lists the routes twice.
    #[cfg(feature = "tracing")]
    RouteListingAfterRefusedExplicitInstallation,
}

/// Where the child's diagnostics go.
#[derive(Clone, Copy, Debug)]
enum Sink {
    /// stderr open, no `tracing` subscriber installed.
    Unobserved,
    /// A write to stderr fails: stderr is a pipe whose reading end is closed
    /// before the start.
    FailedWriteToStderr,
    /// A global `tracing` subscriber records every event.
    #[cfg(feature = "tracing")]
    RecordingSubscriber,
    /// A global `tracing` subscriber panics on every event.
    #[cfg(feature = "tracing")]
    PanickingSubscriber,
    /// A global `tracing` subscriber panics in `enabled` for the metadata
    /// of a target of the adapter.
    #[cfg(feature = "tracing")]
    PanickingInEnabled,
    /// A global `tracing` subscriber panics in `new_span` for a span of a
    /// target of the adapter.
    #[cfg(feature = "tracing")]
    PanickingInNewSpan,
    /// A global `tracing` subscriber panics in `enter` of a span of a target
    /// of the adapter.
    #[cfg(feature = "tracing")]
    PanickingInEnter,
    /// A global `tracing` subscriber panics in `exit` of a span of a target
    /// of the adapter.
    #[cfg(feature = "tracing")]
    PanickingInExit,
    /// A global `tracing` subscriber panics in `try_close` of a span of a
    /// target of the adapter.
    #[cfg(feature = "tracing")]
    PanickingInTryClose,
}

/// The sinks that panic in a call that the span of a request makes.
#[cfg(feature = "tracing")]
const SPAN_CALL_SINKS: [Sink; 5] = [
    Sink::PanickingInEnabled,
    Sink::PanickingInNewSpan,
    Sink::PanickingInEnter,
    Sink::PanickingInExit,
    Sink::PanickingInTryClose,
];

#[derive(Debug, PartialEq)]
struct Observation {
    /// Report lines on stderr, each cut after the report's opening words.
    stderr: Vec<String>,
    /// The report lines of `stderr` that come before the line [`RETURNED`];
    /// `None` when that line is not on stderr.
    stderr_before_the_start_returned: Option<Vec<String>>,
    /// `<LEVEL> <target> [<sorted field names>] <opening words>` for each
    /// recorded report event: the level, target and field names of its
    /// `tracing::Metadata` and the opening of its message. The components
    /// that locate the call site (name, file, line, module path) are left out.
    events: Vec<String>,
    /// What the start produced; `None` when the child did not finish it.
    outcome: Option<String>,
}

fn report_openings(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            [MISSING_SCOPE, FOREIGN_EXECUTOR, NEVER_ADMITTED]
                .iter()
                .find_map(|opening| {
                    line.find(opening)
                        .map(|at| line[..at + opening.len()].to_owned())
                })
        })
        .collect()
}

fn observe(start: Start, sink: Sink) -> Observation {
    observe_with_chain(start, sink, 0)
}

/// [`observe`] with a subscriber that panics with a chain of `chain`
/// payloads, each of which panics in its destructor with the next one; the
/// last panics with a text.
fn observe_with_chain(start: Start, sink: Sink, chain: u32) -> Observation {
    if std::env::var_os(CHILD_START).is_some() {
        child();
    }
    let leaf = std::thread::current()
        .name()
        .expect("libtest names the selected leaf")
        .to_owned();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
        .env(CHILD_START, format!("{start:?}"))
        .env(CHILD_SINK, format!("{sink:?}"))
        .env(CHILD_CHAIN, chain.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the observed process");
    let stderr = child.stderr.take().unwrap();
    let stderr = match sink {
        Sink::FailedWriteToStderr => {
            drop(stderr);
            None
        }
        _ => Some(std::thread::spawn(move || {
            let mut text = String::new();
            let _ = { stderr }.read_to_string(&mut text);
            text
        })),
    };
    // The child waits for this line, so the reading end of its stderr is
    // already closed when it starts.
    writeln!(child.stdin.take().unwrap(), "start").expect("release the observed process");
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .expect("read the observed process");
    child.wait().expect("wait for the observed process");
    let stderr = stderr
        .map(|reader| reader.join().expect("read stderr"))
        .unwrap_or_default();
    let lines: Vec<&str> = stderr.lines().collect();
    Observation {
        stderr: report_openings(&stderr),
        stderr_before_the_start_returned: lines
            .iter()
            .position(|line| *line == RETURNED)
            .map(|at| report_openings(&lines[..at].join("\n"))),
        events: stdout
            .lines()
            .filter_map(|line| line.strip_prefix(EVENT))
            .map(str::to_owned)
            .collect(),
        outcome: stdout
            .lines()
            .find_map(|line| line.strip_prefix(OUTCOME))
            .map(str::to_owned),
    }
}

fn child() -> ! {
    let start = std::env::var(CHILD_START).unwrap();
    let sink = std::env::var(CHILD_SINK).unwrap();
    #[cfg(feature = "tracing")]
    let chain: u32 = std::env::var(CHILD_CHAIN).unwrap().parse().unwrap();
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .expect("wait for the parent");
    // A technical deadline for a broken child, not a synchronization point;
    // a start that panics drops `finished` and ends the child at once.
    let (finished, finished_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if finished_rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .is_err()
        {
            std::process::exit(2);
        }
    });
    match sink.as_str() {
        "Unobserved" | "FailedWriteToStderr" => {}
        #[cfg(feature = "tracing")]
        "RecordingSubscriber" => recording::install(None, chain),
        #[cfg(feature = "tracing")]
        "PanickingSubscriber" => recording::install(Some("event"), chain),
        #[cfg(feature = "tracing")]
        "PanickingInEnabled" => recording::install(Some("enabled"), chain),
        #[cfg(feature = "tracing")]
        "PanickingInNewSpan" => recording::install(Some("new_span"), chain),
        #[cfg(feature = "tracing")]
        "PanickingInEnter" => recording::install(Some("enter"), chain),
        #[cfg(feature = "tracing")]
        "PanickingInExit" => recording::install(Some("exit"), chain),
        #[cfg(feature = "tracing")]
        "PanickingInTryClose" => recording::install(Some("try_close"), chain),
        other => panic!("this spec has no sink named {other}"),
    }
    let outcome = match start.as_str() {
        "PageHandler" => page_handler(),
        "StaticGenerator" => static_generator(),
        "RouteListingAfterForeignExecutor" => route_listing_after_foreign_executor(),
        "StaticGenerationAfterForeignExecutor" => static_generation_after_foreign_executor(),
        "ServerFnServiceAfterForeignExecutor" => server_fn_service_after_foreign_executor(),
        "StaticPathNeverAdmitted" => static_path_never_admitted(),
        #[cfg(feature = "tracing")]
        "PageRoute" => page_route(),
        #[cfg(feature = "tracing")]
        "RouteListingAfterRefusedExplicitInstallation" => {
            route_listing_after_refused_explicit_installation()
        }
        other => panic!("this spec has no start named {other}"),
    };
    let _ = writeln!(std::io::stderr(), "{RETURNED}");
    let mut stdout = std::io::stdout().lock();
    // libtest has already written this leaf's name without a line break.
    let _ = writeln!(stdout);
    #[cfg(feature = "tracing")]
    for event in recording::events() {
        let _ = writeln!(stdout, "{EVENT}{event}");
    }
    let _ = writeln!(stdout, "{OUTCOME}{outcome}");
    let _ = stdout.flush();
    let _ = finished.send(());
    std::process::exit(0)
}

fn site_root(name: &str) -> TempRoot {
    TempRoot::new(&format!("diag_{name}"))
}

fn no_stream(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async { Box::pin(futures::stream::empty()) as PinnedStream<String> })
}

fn page_handler() -> String {
    (0..2)
        .map(|_| {
            futures::executor::block_on(leptos_ntex_unofficial::handle_response_inner(
                || {},
                || "page",
                test::TestRequest::with_uri("/").to_http_request(),
                ntex::http::Payload::None,
                no_stream,
            ))
            .status()
            .as_u16()
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn two_static_paths() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/one") ssr=SsrMode::Static(StaticRoute::new()) view=|| "one"/>
                <Route path=path!("/two") ssr=SsrMode::Static(StaticRoute::new()) view=|| "two"/>
            </Routes>
        </Router>
    }
}

fn static_generator() -> String {
    futures::executor::block_on(async {
        let root = site_root("static");
        let options = LeptosOptions::builder()
            .output_name("diag")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let (_routes, generator) =
            leptos_ntex_unofficial::generate_route_list_with_ssg(two_static_paths);
        match generator.try_generate(&options).await {
            Ok(_) => "generated".to_owned(),
            Err(error) => format!("{} paths failed", error.failures().len()),
        }
    })
}

/// The executor of this specification that a `Start` installs first: it
/// hands each task to the ntex runtime of the thread that spawns it.
struct OnNtexRuntime;

impl any_spawner::CustomExecutor for OnNtexRuntime {
    fn spawn(&self, task: any_spawner::PinnedFuture<()>) {
        ntex::rt::spawn(task);
    }
    fn spawn_local(&self, task: any_spawner::PinnedLocalFuture<()>) {
        ntex::rt::spawn(task);
    }
    fn poll_local(&self) {}
}

fn route_listing_after_foreign_executor() -> String {
    any_spawner::Executor::init_custom_executor(OnNtexRuntime)
        .expect("the first executor installs");
    let first = generate_route_list(two_static_paths).len();
    let second = generate_route_list(two_static_paths).len();
    format!("{first} and {second} routes listed")
}

#[cfg(feature = "tracing")]
fn route_listing_after_refused_explicit_installation() -> String {
    any_spawner::Executor::init_custom_executor(OnNtexRuntime)
        .expect("the first executor installs");
    let explicit = match leptos_ntex_unofficial::try_init_executor() {
        Ok(()) => "Installed".to_owned(),
        Err(error) => format!("{error:?}"),
    };
    let first = generate_route_list(two_static_paths).len();
    let second = generate_route_list(two_static_paths).len();
    format!("{explicit}, then {first} and {second} routes listed")
}

#[allow(
    clippy::disallowed_methods,
    reason = "the child observes its stderr and the panics of its tracing subscriber, which a run of support::runtime would count"
)]
fn static_generation_after_foreign_executor() -> String {
    any_spawner::Executor::init_custom_executor(OnNtexRuntime)
        .expect("the first executor installs");
    let runner = ntex::rt::System::new(
        "scoped",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    );
    support::runtime::block_on(runner, || async {
        let root = site_root("foreign_executor");
        let options = LeptosOptions::builder()
            .output_name("diag")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let mut generated = 0;
        for _ in 0..2 {
            let generator = leptos_ntex_unofficial::StaticRouteGenerator::new(
                &leptos_router::RouteList::default(),
                two_static_paths,
                || {},
            );
            if generator.try_generate(&options).await.is_ok() {
                generated += 1;
            }
        }
        format!("{generated} generations finished")
    })
}

fn server_fn_service_after_foreign_executor() -> String {
    any_spawner::Executor::init_custom_executor(OnNtexRuntime)
        .expect("the first executor installs");
    let missing = (0..2)
        .filter(|_| {
            leptos_ntex_unofficial::get_server_fn_service(
                "/diagnostic_sink_failure/unregistered",
                &ntex::http::Method::POST,
            )
            .is_none()
        })
        .count();
    format!("{missing} lookups found no function")
}

fn docs() -> impl IntoView {
    let slugs = StaticRoute::new().prerender_params(|| async {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert("slug", vec!["plain".to_owned(), "index".to_owned()]);
        params
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/docs/:slug") ssr=SsrMode::Static(slugs) view=|| "doc"/>
            </Routes>
        </Router>
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "the child observes its stderr and the panics of its tracing subscriber, which a run of support::runtime would count"
)]
fn static_path_never_admitted() -> String {
    let runner = ntex::rt::System::new(
        "scoped",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    );
    support::runtime::block_on(runner, || async {
        let root = site_root("never_admitted");
        let options = LeptosOptions::builder()
            .output_name("diag")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let (_routes, generator) = leptos_ntex_unofficial::generate_route_list_with_ssg(docs);
        match generator.try_generate(&options).await {
            Ok(_) => "generated".to_owned(),
            Err(error) => format!("{} paths failed", error.failures().len()),
        }
    })
}

#[cfg(feature = "tracing")]
#[allow(
    clippy::disallowed_methods,
    reason = "the child observes its stderr and the panics of its tracing subscriber, which a run of support::runtime would count"
)]
fn page_route() -> String {
    ntex::rt::System::new(
        "scoped",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    )
    .block_on(async {
        let app = test::init_service(ntex::web::App::new().route(
            "/",
            leptos_ntex_unofficial::render_app_to_stream_with_context::<_, (), ()>(
                || {},
                || "page",
                leptos_router::Method::Get,
            ),
        ))
        .await;
        let mut statuses = Vec::new();
        for _ in 0..2 {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/").to_request()).await;
            statuses.push(response.status().as_u16().to_string());
            test::read_body(response).await;
        }
        statuses.join(" ")
    })
}

#[cfg(feature = "tracing")]
mod recording {
    use std::sync::Mutex;
    use tracing::{Event, Metadata, Subscriber, field::Field, span};

    static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    struct Recording {
        /// The callback that panics: `event` for every event, the others for
        /// a target of the adapter.
        panics: Option<&'static str>,
        /// The length of the chain of payloads it panics with; `0` for a
        /// text payload.
        chain: u32,
        /// Whether the target of each span is of the adapter, by its id less
        /// one.
        spans: Mutex<Vec<bool>>,
    }

    impl Recording {
        /// Panics when `callback` panics and `of_the_adapter` holds.
        fn fail(&self, callback: &str, of_the_adapter: bool) {
            if of_the_adapter && self.panics == Some(callback) {
                throw(self.chain);
            }
        }

        /// Whether the target of the span `id` is of the adapter.
        fn of_the_adapter(&self, id: &span::Id) -> bool {
            self.spans.lock().unwrap()[id.into_u64() as usize - 1]
        }
    }

    /// A payload whose destructor panics with the next payload of its chain.
    struct Chained(u32);

    impl Drop for Chained {
        fn drop(&mut self) {
            throw(self.0 - 1);
        }
    }

    /// Panics with a text when `chain` is 0, with a [`Chained`] of `chain`
    /// otherwise.
    fn throw(chain: u32) -> ! {
        if chain == 0 {
            panic!("the tracing subscriber failed");
        }
        std::panic::panic_any(Chained(chain))
    }

    fn of_the_adapter(metadata: &Metadata<'_>) -> bool {
        metadata.target().starts_with("leptos_ntex_unofficial")
    }

    struct Message(String);
    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    impl Subscriber for Recording {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            self.fail("enabled", of_the_adapter(metadata));
            true
        }
        fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
            let adapter = of_the_adapter(span.metadata());
            self.fail("new_span", adapter);
            let mut spans = self.spans.lock().unwrap();
            spans.push(adapter);
            span::Id::from_u64(spans.len() as u64)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &Event<'_>) {
            self.fail("event", true);
            let mut message = Message(String::new());
            event.record(&mut message);
            let mut fields: Vec<_> = event.metadata().fields().iter().map(|f| f.name()).collect();
            fields.sort_unstable();
            for opening in super::report_openings(&message.0) {
                EVENTS.lock().unwrap().push(format!(
                    "{} {} [{}] {opening}",
                    event.metadata().level(),
                    event.metadata().target(),
                    fields.join(", ")
                ));
            }
        }
        fn enter(&self, id: &span::Id) {
            self.fail("enter", self.of_the_adapter(id));
        }
        fn exit(&self, id: &span::Id) {
            self.fail("exit", self.of_the_adapter(id));
        }
        fn try_close(&self, id: span::Id) -> bool {
            self.fail("try_close", self.of_the_adapter(&id));
            true
        }
    }

    pub(super) fn install(panics: Option<&'static str>, chain: u32) {
        tracing::subscriber::set_global_default(Recording {
            panics,
            chain,
            spans: Mutex::new(Vec::new()),
        })
        .expect("the child installs the only subscriber");
    }

    pub(super) fn events() -> Vec<String> {
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }
}

lets_expect! {
    expect(observe(start, sink)) as the_missing_scope_report {
        let start = Start::PageHandler;
        let sink = Sink::Unobserved;

        to is_written_to_stderr_once_as_an_error {
            have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
        }
        to is_written_before_the_start_returns {
            have(stderr_before_the_start_returned) equal(Some(vec!["error: leptos_ntex cannot serve requests".to_owned()]))
        }
        to answers_both_requests_with_500 { have(outcome) equal(Some("500 500".to_owned())) }

        when a_static_generator_renders_without_a_scope {
            let start = Start::StaticGenerator;
            to is_written_to_stderr_once_as_an_error {
                have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
            }
            to is_written_before_the_start_returns {
                have(stderr_before_the_start_returned) equal(Some(vec!["error: leptos_ntex cannot serve requests".to_owned()]))
            }
            to fails_both_paths { have(outcome) equal(Some("2 paths failed".to_owned())) }
        }

        when a_write_to_stderr_fails {
            let sink = Sink::FailedWriteToStderr;
            to still_answers_both_requests_with_500 {
                have(outcome) equal(Some("500 500".to_owned()))
            }
            when a_static_generator_renders_without_a_scope {
                let start = Start::StaticGenerator;
                to still_fails_both_paths { have(outcome) equal(Some("2 paths failed".to_owned())) }
            }
        }
    }

    expect(observe(start, sink)) as the_foreign_executor_warning {
        let start = Start::RouteListingAfterForeignExecutor;
        let sink = Sink::Unobserved;

        to is_written_to_stderr_once_as_a_warning {
            have(stderr) equal(vec![
                "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
            ])
        }
        to lets_both_route_listings_finish {
            have(outcome) equal(Some("2 and 2 routes listed".to_owned()))
        }

        when a_generator_built_from_a_route_list_generates_static_pages_twice {
            let start = Start::StaticGenerationAfterForeignExecutor;
            to is_written_to_stderr_once_as_a_warning {
                have(stderr) equal(vec![
                    "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                ])
            }
            to lets_both_generations_finish {
                have(outcome) equal(Some("2 generations finished".to_owned()))
            }
        }

        when the_service_of_a_server_function_is_looked_up_twice {
            let start = Start::ServerFnServiceAfterForeignExecutor;
            to is_written_to_stderr_once_as_a_warning {
                have(stderr) equal(vec![
                    "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                ])
            }
            to lets_both_lookups_finish {
                have(outcome) equal(Some("2 lookups found no function".to_owned()))
            }
        }

        when a_write_to_stderr_fails {
            let sink = Sink::FailedWriteToStderr;
            to still_lets_both_route_listings_finish {
                have(outcome) equal(Some("2 and 2 routes listed".to_owned()))
            }
        }
    }
}

#[cfg(not(feature = "tracing"))]
mod without_tracing {
    use super::*;

    lets_expect! {
        expect(observe(Start::StaticPathNeverAdmitted, sink)) as the_report_of_a_static_path_never_admitted {
            let sink = Sink::Unobserved;

            to is_written_to_stderr_once_as_a_warning {
                have(stderr) equal(vec![format!("warning: {NEVER_ADMITTED}")])
            }
            to is_written_before_the_start_returns {
                have(stderr_before_the_start_returned) equal(Some(vec![format!("warning: {NEVER_ADMITTED}")]))
            }
            to fails_the_path { have(outcome) equal(Some("1 paths failed".to_owned())) }

            when a_write_to_stderr_fails {
                let sink = Sink::FailedWriteToStderr;
                to still_fails_the_path { have(outcome) equal(Some("1 paths failed".to_owned())) }
            }
        }
    }
}

#[cfg(feature = "tracing")]
mod with_a_tracing_subscriber {
    use super::*;

    /// `<sink>: <outcome>` of the page route under each of
    /// [`SPAN_CALL_SINKS`] with a chain of `chain` payloads.
    fn page_route_outcomes(chain: u32) -> Vec<String> {
        SPAN_CALL_SINKS
            .iter()
            .map(|&sink| {
                let outcome = observe_with_chain(Start::PageRoute, sink, chain).outcome;
                format!("{sink:?}: {outcome:?}")
            })
            .collect()
    }

    /// `<sink>: Some("200 200")` for each of [`SPAN_CALL_SINKS`].
    fn both_requests_answered_under_each_sink() -> Vec<String> {
        SPAN_CALL_SINKS
            .iter()
            .map(|sink| format!("{sink:?}: Some(\"200 200\")"))
            .collect()
    }

    lets_expect! {
        expect(observe(start, sink)) as the_missing_scope_report {
            let start = Start::PageHandler;
            let sink = Sink::RecordingSubscriber;

            to is_recorded_once_as_an_error_event {
                have(events) equal(vec!["ERROR leptos_ntex_unofficial::diag [message] leptos_ntex cannot serve requests".to_owned()])
            }
            to is_written_to_stderr_once_as_well {
                have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
            }

            when a_static_generator_renders_without_a_scope {
                let start = Start::StaticGenerator;
                to is_recorded_once_as_an_error_event {
                    have(events) equal(vec!["ERROR leptos_ntex_unofficial::diag [message] leptos_ntex cannot serve requests".to_owned()])
                }
                to is_written_to_stderr_once_as_well {
                    have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
                }
            }

            when the_subscriber_panics {
                let sink = Sink::PanickingSubscriber;
                to still_answers_both_requests_with_500 {
                    have(outcome) equal(Some("500 500".to_owned()))
                }
                when a_static_generator_renders_without_a_scope {
                    let start = Start::StaticGenerator;
                    to still_fails_both_paths {
                        have(outcome) equal(Some("2 paths failed".to_owned()))
                    }
                }
            }
        }

        expect(observe(Start::StaticPathNeverAdmitted, sink)) as the_report_of_a_static_path_never_admitted {
            let sink = Sink::RecordingSubscriber;

            to is_recorded_once_as_a_warning_event {
                have(events) equal(vec![format!("WARN leptos_ntex_unofficial::diag [message] {NEVER_ADMITTED}")])
            }
            to is_not_written_to_stderr { have(stderr) equal(Vec::<String>::new()) }

            when the_subscriber_panics {
                let sink = Sink::PanickingSubscriber;
                to still_fails_the_path { have(outcome) equal(Some("1 paths failed".to_owned())) }
            }
        }

        expect(observe(start, sink)) as the_foreign_executor_warning {
            let start = Start::RouteListingAfterForeignExecutor;
            let sink = Sink::RecordingSubscriber;

            to is_recorded_once_as_a_warning_event_with_only_a_message {
                have(events) equal(vec![
                    "WARN leptos_ntex_unofficial::diag [message] leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                ])
            }
            to is_written_to_stderr_once_as_well {
                have(stderr) equal(vec![
                    "warning: leptos_ntex_unofficial: an async executor was installed outside".to_owned(),
                ])
            }

            when the_subscriber_panics {
                let sink = Sink::PanickingSubscriber;
                to still_lets_both_route_listings_finish {
                    have(outcome) equal(Some("2 and 2 routes listed".to_owned()))
                }
            }

            when try_init_executor_returned_already_set_first {
                let start = Start::RouteListingAfterRefusedExplicitInstallation;
                to is_neither_recorded_nor_written_to_stderr {
                    have(events) equal(Vec::<String>::new()),
                    have(stderr) equal(Vec::<String>::new()),
                    have(outcome) equal(Some("AlreadySet, then 2 and 2 routes listed".to_owned())),
                }
            }
        }

        expect(observe(Start::PageRoute, sink)) as the_span_of_a_request {
            let sink = Sink::PanickingInEnabled;

            when the_subscriber_panics_in_enabled {
                let sink = Sink::PanickingInEnabled;
                to lets_the_page_route_answer_both_requests {
                    have(outcome) equal(Some("200 200".to_owned()))
                }
            }
            when the_subscriber_panics_in_new_span {
                let sink = Sink::PanickingInNewSpan;
                to lets_the_page_route_answer_both_requests {
                    have(outcome) equal(Some("200 200".to_owned()))
                }
            }
            when the_subscriber_panics_in_enter {
                let sink = Sink::PanickingInEnter;
                to lets_the_page_route_answer_both_requests {
                    have(outcome) equal(Some("200 200".to_owned()))
                }
            }
            when the_subscriber_panics_in_exit {
                let sink = Sink::PanickingInExit;
                to lets_the_page_route_answer_both_requests {
                    have(outcome) equal(Some("200 200".to_owned()))
                }
            }
            when the_subscriber_panics_in_try_close {
                let sink = Sink::PanickingInTryClose;
                to lets_the_page_route_answer_both_requests {
                    have(outcome) equal(Some("200 200".to_owned()))
                }
            }
        }

        expect(page_route_outcomes(chain)) as the_span_of_a_request_under_a_panic_whose_payload_panics_as_it_is_destroyed {
            let chain = 1;

            to lets_the_page_route_answer_both_requests_under_each_failing_call {
                equal(both_requests_answered_under_each_sink())
            }
            when the_payload_of_that_destructor_panics_too {
                let chain = 2;
                to lets_the_page_route_answer_both_requests_under_each_failing_call {
                    equal(both_requests_answered_under_each_sink())
                }
            }
        }

        expect(observe_with_chain(Start::PageHandler, Sink::PanickingSubscriber, chain)) as the_missing_scope_report_under_a_panic_whose_payload_panics_as_it_is_destroyed {
            let chain = 1;

            to still_answers_both_requests_with_500 {
                have(outcome) equal(Some("500 500".to_owned()))
            }
            to is_written_to_stderr_once {
                have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
            }
            when the_payload_of_that_destructor_panics_too {
                let chain = 2;
                to still_answers_both_requests_with_500 {
                    have(outcome) equal(Some("500 500".to_owned()))
                }
                to is_written_to_stderr_once {
                    have(stderr) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
                }
            }
        }
    }
}
