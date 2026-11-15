//! The `tracing` spans of the adapter that the registration of a route or a
//! call of `redirect` opens, and the span in which the future of a request
//! runs.
//!
//! The subscriber that records them is the global default of this process,
//! installed by [`install`] before a leaf registers a route; it writes what
//! happens to the spans of the adapter on a thread into the journal of that
//! thread alone, so the leaves can run on threads side by side.

#![cfg(feature = "tracing")]

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::LeptosRoutes as _;
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::web::{App, HttpRequest, ServiceConfig, test};
use std::cell::RefCell;
use std::sync::{Mutex, Once};
use tracing::{Event, Metadata, Subscriber, field::Field, span};

/// The mode of a page.
#[derive(Clone, Copy, Debug)]
enum Rendered {
    OutOfOrder,
    PartiallyBlocked,
    InOrder,
    Async,
    Static,
}

/// What registers a route of the adapter.
#[derive(Clone, Copy, Debug)]
enum Registration {
    /// `LeptosRoutes::leptos_routes` on the configuration of the
    /// application, for a listing of the mode for `GET` at `/page`, which
    /// also registers the server function of this binary.
    LeptosRoutes(Rendered),
    /// A builder of the adapter that renders a page for `GET`, at `/page`.
    Builder(Builder),
    /// `handle_server_fns` at `/spans/{tail}*`.
    HandleServerFns,
    /// `handle_server_fns_with_context` at `/spans/{tail}*`.
    HandleServerFnsWithContext,
    /// `file_and_error_handler` at `/{tail}*`.
    FileAndErrorHandler,
    /// `file_and_error_handler_with_context` at `/{tail}*`.
    FileAndErrorHandlerWithContext,
    /// `site_pkg_dir_service` of the options of the site.
    SitePkgDirService,
}

/// The `render_app_*` builder of the adapter whose route renders a page.
#[derive(Clone, Copy, Debug)]
enum Builder {
    ToStream,
    ToStreamWithContext,
    ToStreamWithContextAndReplaceBlocks,
    ToStreamInOrder,
    ToStreamInOrderWithContext,
    Async,
    AsyncWithContext,
}

/// A request and the route that answers it.
#[derive(Clone, Copy, Debug)]
enum Answered {
    /// `GET /page` to the route that `registration` registers.
    Page(Registration),
    /// `POST /spans/marked`, the server function of this binary, to the
    /// route that `registration` registers.
    ServerFn(Registration),
    /// `GET /spans/marked` to the route of the server function that
    /// `LeptosRoutes` registers, which lists only `POST`.
    UnlistedMethodOfAServerFn,
    /// `GET /file.txt`, a file of the site, to `registration`.
    SiteFile(Registration),
    /// `GET /missing.txt`, which no file of the site holds, to
    /// `registration`.
    MissingSiteFile(Registration),
    /// `GET /pkg/app.js`, a file of the package directory, to
    /// `site_pkg_dir_service`.
    PackageFile,
    /// `POST /pkg/app.js` to `site_pkg_dir_service`, which lists only
    /// `GET` and `HEAD`.
    UnlistedMethodOfAPackageFile,
    /// `GET /handled` to an application handler that answers with
    /// `handle_response_inner`.
    HandleResponseInner,
}

thread_local! {
    /// What happened on this thread to the spans of the adapter, in order:
    /// `open <name> <target> <fields>` when one is created, `close <name>` when it is
    /// closed, and, for each call of [`app`], `app in <name>` with the
    /// innermost span of the adapter that the thread is in, or
    /// `app outside a span`.
    static JOURNAL: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// The names of the spans of the adapter that this thread is in,
    /// innermost last.
    static ENTERED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

fn journal(line: String) {
    JOURNAL.with(|journal| journal.borrow_mut().push(line));
}

/// Writes `<field>=<value>` for each field of a span.
struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push_str(&format!(" {field}={value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {field}={value:?}"));
    }
}

/// Records, for each thread, what happens to the spans of a target of the
/// adapter on the thread.
struct Recording {
    /// The metadata of each span, by its id less one.
    spans: Mutex<Vec<&'static Metadata<'static>>>,
}

impl Recording {
    /// The name of the span `id`, when its target is of the adapter.
    fn of_the_adapter(&self, id: &span::Id) -> Option<&'static str> {
        let metadata = self.spans.lock().unwrap()[id.into_u64() as usize - 1];
        metadata
            .target()
            .starts_with("leptos_ntex_unofficial")
            .then_some(metadata.name())
    }
}

impl Subscriber for Recording {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        let metadata = span.metadata();
        if metadata.target().starts_with("leptos_ntex_unofficial") {
            let mut fields = Fields(String::new());
            span.record(&mut fields);
            journal(format!(
                "open {} {}{}",
                metadata.name(),
                metadata.target(),
                fields.0
            ));
        }
        let mut spans = self.spans.lock().unwrap();
        spans.push(metadata);
        span::Id::from_u64(spans.len() as u64)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, id: &span::Id) {
        if let Some(name) = self.of_the_adapter(id) {
            ENTERED.with(|entered| entered.borrow_mut().push(name));
        }
    }
    fn exit(&self, id: &span::Id) {
        if self.of_the_adapter(id).is_some() {
            ENTERED.with(|entered| entered.borrow_mut().pop());
        }
    }
    fn try_close(&self, id: span::Id) -> bool {
        if let Some(name) = self.of_the_adapter(&id) {
            journal(format!("close {name}"));
        }
        true
    }
}

/// Installs [`Recording`] as the global default subscriber of this process,
/// once.
fn install() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        tracing::subscriber::set_global_default(Recording {
            spans: Mutex::new(Vec::new()),
        })
        .expect("this test installs the only subscriber of its process");
    });
}

/// The application code of every route of this binary: writes into the
/// journal of the thread the span of the adapter that the thread is in.
fn app() -> &'static str {
    let innermost = ENTERED.with(|entered| entered.borrow().last().copied());
    journal(match innermost {
        Some(name) => format!("app in {name}"),
        None => "app outside a span".to_owned(),
    });
    "page"
}

#[server(name = Marked, prefix = "/spans", endpoint = "marked", server = adapter::NtexServerFnBackend)]
async fn marked() -> Result<(), ServerFnError> {
    app();
    Ok(())
}

fn no_stream(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async { Box::pin(futures::stream::empty()) as PinnedStream<String> })
}

/// The site of the leaves: a root with `file.txt` and `pkg/app.js`.
fn site() -> (support::root::TempRoot, LeptosOptions) {
    let root = support::root::TempRoot::new("tracing_spans");
    std::fs::write(root.join("file.txt"), "file").unwrap();
    std::fs::create_dir(root.join("pkg")).unwrap();
    std::fs::write(root.join("pkg").join("app.js"), "script").unwrap();
    let options = LeptosOptions::builder()
        .output_name("tracing_spans")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    (root, options)
}

/// The listing of `/page` for `GET` in `rendered`.
fn listing(rendered: Rendered) -> Vec<adapter::NtexRouteListing> {
    let mode = match rendered {
        Rendered::OutOfOrder => SsrMode::OutOfOrder,
        Rendered::PartiallyBlocked => SsrMode::PartiallyBlocked,
        Rendered::InOrder => SsrMode::InOrder,
        Rendered::Async => SsrMode::Async,
        Rendered::Static => SsrMode::Static(StaticRoute::new()),
    };
    vec![adapter::NtexRouteListing::new(
        "/page".to_owned(),
        mode,
        [Method::Get],
        Vec::new(),
    )]
}

/// The route of `builder` for `GET`.
fn built(builder: Builder) -> ntex::web::Route<()> {
    match builder {
        Builder::ToStream => adapter::render_app_to_stream(app, Method::Get),
        Builder::ToStreamWithContext => {
            adapter::render_app_to_stream_with_context(|| {}, app, Method::Get)
        }
        Builder::ToStreamWithContextAndReplaceBlocks => {
            adapter::render_app_to_stream_with_context_and_replace_blocks(
                || {},
                app,
                Method::Get,
                true,
            )
        }
        Builder::ToStreamInOrder => adapter::render_app_to_stream_in_order(app, Method::Get),
        Builder::ToStreamInOrderWithContext => {
            adapter::render_app_to_stream_in_order_with_context(|| {}, app, Method::Get)
        }
        Builder::Async => adapter::render_app_async(app, Method::Get),
        Builder::AsyncWithContext => {
            adapter::render_app_async_with_context(|| {}, app, Method::Get)
        }
    }
}

/// Registers the routes of `registration` on a configuration of the
/// application.
fn register(registration: Registration, options: &LeptosOptions, cfg: &mut ServiceConfig) {
    match registration {
        Registration::LeptosRoutes(rendered) => {
            cfg.leptos_routes(listing(rendered), app);
        }
        Registration::Builder(builder) => {
            cfg.route("/page", built(builder));
        }
        Registration::HandleServerFns => {
            cfg.route("/spans/{tail}*", adapter::handle_server_fns());
        }
        Registration::HandleServerFnsWithContext => {
            cfg.route(
                "/spans/{tail}*",
                adapter::handle_server_fns_with_context(|| {}),
            );
        }
        Registration::FileAndErrorHandler => {
            cfg.route("/{tail}*", adapter::file_and_error_handler(|_| app()));
        }
        Registration::FileAndErrorHandlerWithContext => {
            cfg.route(
                "/{tail}*",
                adapter::file_and_error_handler_with_context(|| {}, |_| app()),
            );
        }
        Registration::SitePkgDirService => {
            cfg.service(adapter::site_pkg_dir_service::<(), ()>(options));
        }
    }
}

/// Runs `future` on a System whose runner opens a request scope, after
/// installing [`Recording`] and emptying the journal of this thread; then
/// the journal.
#[allow(
    clippy::disallowed_methods,
    reason = "the journal belongs to the thread of the System and is read after the System returned"
)]
fn journal_of<F: std::future::Future + 'static>(future: F) -> Vec<String> {
    install();
    JOURNAL.with(|journal| journal.borrow_mut().clear());
    support::runtime::block_on(
        ntex::rt::System::build()
            .testing()
            .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime)),
        || async move {
            future.await;
        },
    );
    JOURNAL.with(|journal| std::mem::take(&mut *journal.borrow_mut()))
}

/// The journal of this thread while `registration` registers its routes.
fn registered(registration: Registration) -> Vec<String> {
    let (_root, options) = site();
    journal_of(async move {
        drop(App::new().configure(|cfg| register(registration, &options, cfg)));
    })
}

/// The journal of this thread from the end of the registration of the route
/// of `request` to the end of the body of its answer.
fn answering(request: Answered) -> Vec<String> {
    let (_root, options) = site();
    let (registration, method, path) = match request {
        Answered::Page(registration) => (Some(registration), ntex::http::Method::GET, "/page"),
        Answered::ServerFn(registration) => (
            Some(registration),
            ntex::http::Method::POST,
            "/spans/marked",
        ),
        Answered::UnlistedMethodOfAServerFn => (
            Some(Registration::LeptosRoutes(Rendered::OutOfOrder)),
            ntex::http::Method::GET,
            "/spans/marked",
        ),
        Answered::SiteFile(registration) => {
            (Some(registration), ntex::http::Method::GET, "/file.txt")
        }
        Answered::MissingSiteFile(registration) => {
            (Some(registration), ntex::http::Method::GET, "/missing.txt")
        }
        Answered::PackageFile => (
            Some(Registration::SitePkgDirService),
            ntex::http::Method::GET,
            "/pkg/app.js",
        ),
        Answered::UnlistedMethodOfAPackageFile => (
            Some(Registration::SitePkgDirService),
            ntex::http::Method::POST,
            "/pkg/app.js",
        ),
        Answered::HandleResponseInner => (None, ntex::http::Method::GET, "/handled"),
    };
    journal_of(async move {
        let service = match registration {
            Some(registration) => {
                let application = App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                    .configure(|cfg| register(registration, &options, cfg));
                JOURNAL.with(|journal| journal.borrow_mut().clear());
                test::init_service(application).await
            }
            None => {
                test::init_service(App::new().route(
                    "/handled",
                    ntex::web::get().to(|req: HttpRequest| {
                        adapter::handle_response_inner(
                            || {},
                            app,
                            req,
                            ntex::http::Payload::None,
                            no_stream,
                        )
                    }),
                ))
                .await
            }
        };
        let request = test::TestRequest::with_uri(path)
            .method(method)
            .header("content-type", "application/x-www-form-urlencoded")
            .to_request();
        let response = test::call_service(&service, request).await;
        test::read_body(response).await;
    })
}

/// The journal of this thread while `redirect` runs outside a route.
fn redirected() -> Vec<String> {
    journal_of(async {
        adapter::redirect("/target");
    })
}

lets_expect! {
    expect(redirected()) as a_call_of_redirect {
        to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
    }

    expect(registered(registration)) as the_registration_of_a_route {
        let registration = Registration::LeptosRoutes(Rendered::OutOfOrder);

        to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }

        when it_lists_a_page_partially_blocked {
            let registration = Registration::LeptosRoutes(Rendered::PartiallyBlocked);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_lists_a_page_in_order {
            let registration = Registration::LeptosRoutes(Rendered::InOrder);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_lists_an_async_page {
            let registration = Registration::LeptosRoutes(Rendered::Async);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_lists_a_static_page {
            let registration = Registration::LeptosRoutes(Rendered::Static);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_to_stream {
            let registration = Registration::Builder(Builder::ToStream);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_to_stream_with_context {
            let registration = Registration::Builder(Builder::ToStreamWithContext);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_to_stream_with_context_and_replace_blocks {
            let registration = Registration::Builder(Builder::ToStreamWithContextAndReplaceBlocks);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_to_stream_in_order {
            let registration = Registration::Builder(Builder::ToStreamInOrder);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_to_stream_in_order_with_context {
            let registration = Registration::Builder(Builder::ToStreamInOrderWithContext);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_async {
            let registration = Registration::Builder(Builder::Async);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_render_app_async_with_context {
            let registration = Registration::Builder(Builder::AsyncWithContext);
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_handle_server_fns {
            let registration = Registration::HandleServerFns;
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_handle_server_fns_with_context {
            let registration = Registration::HandleServerFnsWithContext;
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_file_and_error_handler {
            let registration = Registration::FileAndErrorHandler;
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_file_and_error_handler_with_context {
            let registration = Registration::FileAndErrorHandlerWithContext;
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
        when it_is_site_pkg_dir_service {
            let registration = Registration::SitePkgDirService;
            to opens_no_span_of_the_adapter { equal(Vec::<String>::new()) }
        }
    }

    expect(answering(request)) as the_answer_to_a_request {
        let request = Answered::Page(Registration::LeptosRoutes(Rendered::OutOfOrder));

        to runs_the_page_inside_the_span_of_the_request {
            equal(vec![
                "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                "app in request".to_owned(),
                "close request".to_owned(),
            ])
        }

        when it_is_listed_partially_blocked {
            let request = Answered::Page(Registration::LeptosRoutes(Rendered::PartiallyBlocked));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_listed_in_order {
            let request = Answered::Page(Registration::LeptosRoutes(Rendered::InOrder));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_listed_async {
            let request = Answered::Page(Registration::LeptosRoutes(Rendered::Async));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_listed_static {
            let request = Answered::Page(Registration::LeptosRoutes(Rendered::Static));
            to renders_the_page_in_the_generation_outside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app outside a span".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_to_stream {
            let request = Answered::Page(Registration::Builder(Builder::ToStream));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_to_stream_with_context {
            let request = Answered::Page(Registration::Builder(Builder::ToStreamWithContext));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_to_stream_with_context_and_replace_blocks {
            let request = Answered::Page(Registration::Builder(Builder::ToStreamWithContextAndReplaceBlocks));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_to_stream_in_order {
            let request = Answered::Page(Registration::Builder(Builder::ToStreamInOrder));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_to_stream_in_order_with_context {
            let request = Answered::Page(Registration::Builder(Builder::ToStreamInOrderWithContext));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_async {
            let request = Answered::Page(Registration::Builder(Builder::Async));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_is_built_by_render_app_async_with_context {
            let request = Answered::Page(Registration::Builder(Builder::AsyncWithContext));
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/page".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_calls_a_server_function_that_leptos_routes_registered {
            let request = Answered::ServerFn(Registration::LeptosRoutes(Rendered::OutOfOrder));
            to runs_the_function_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=POST path=/spans/marked".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_calls_a_server_function_through_handle_server_fns {
            let request = Answered::ServerFn(Registration::HandleServerFns);
            to runs_the_function_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=POST path=/spans/marked".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_calls_a_server_function_through_handle_server_fns_with_context {
            let request = Answered::ServerFn(Registration::HandleServerFnsWithContext);
            to runs_the_function_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=POST path=/spans/marked".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_names_a_method_that_the_route_of_a_server_function_does_not_list {
            let request = Answered::UnlistedMethodOfAServerFn;
            to is_refused_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/spans/marked".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_asks_file_and_error_handler_for_a_file_of_the_site {
            let request = Answered::SiteFile(Registration::FileAndErrorHandler);
            to is_served_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/file.txt".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_asks_file_and_error_handler_for_a_missing_file {
            let request = Answered::MissingSiteFile(Registration::FileAndErrorHandler);
            to runs_the_shell_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/missing.txt".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_asks_file_and_error_handler_with_context_for_a_file_of_the_site {
            let request = Answered::SiteFile(Registration::FileAndErrorHandlerWithContext);
            to is_served_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/file.txt".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_asks_file_and_error_handler_with_context_for_a_missing_file {
            let request = Answered::MissingSiteFile(Registration::FileAndErrorHandlerWithContext);
            to runs_the_shell_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/missing.txt".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_asks_site_pkg_dir_service_for_a_file_of_the_package {
            let request = Answered::PackageFile;
            to is_served_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/pkg/app.js".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when it_names_a_method_that_site_pkg_dir_service_does_not_list {
            let request = Answered::UnlistedMethodOfAPackageFile;
            to is_refused_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=POST path=/pkg/app.js".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
        when an_application_handler_answers_it_with_handle_response_inner {
            let request = Answered::HandleResponseInner;
            to runs_the_page_inside_the_span_of_the_request {
                equal(vec![
                    "open request leptos_ntex_unofficial::diag method=GET path=/handled".to_owned(),
                    "app in request".to_owned(),
                    "close request".to_owned(),
                ])
            }
        }
    }
}
