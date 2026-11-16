//! What becomes of the work of a route of the adapter that waits before its
//! answer, given a request body, when the client ends the connection: the
//! entries of [`Waiting`] for the bodies of [`Body`], each on a System of
//! its own over `support::wire::MemoryPeer`; and what the input of a server
//! function whose middleware waits takes of a body that arrives after the
//! head of its request.
//!
//! Pruned: a body of which more bytes follow the point where the adapter
//! drops it than the read buffer of the connection takes. Once nothing takes
//! the body, ntex-io 3.13.1 stops reading the connection while its read
//! buffer holds the high watermark of its configuration (`read_buf().high`,
//! `16 * 1024 - 24` bytes by default), so the end of the connection behind
//! those bytes is not read.

use super::*;
use futures::channel::oneshot;
use leptos_router::Method;
use lets_expect::*;
use ntex::web::{App, HttpRequest, ServiceConfig};
use server_fn::{ServerFn, error::ServerFnError};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
};
use support::{
    gate::{Gate, Pass, gate},
    http::Call,
    wire::{self, Framing, MemoryPeer, Version},
};

/// A route of the adapter whose handler waits before its answer, and where
/// it waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    /// `render_app_async_with_context` on POST: its page waits in a
    /// `Suspend`.
    Page,
    /// A route of the application on POST that answers with
    /// `handle_response_inner`: its page waits in a `Suspend`.
    ResponseInner,
    /// A static route whose page is not stored: the request waits at
    /// `AsyncStep::CacheMissed`.
    StaticMiss,
    /// A static route whose page was generated at startup: the read of the
    /// stored page waits at `BlockingStep::ReadStarting`.
    StaticHit,
    /// `file_and_error_handler_with_context` for a path without a file: its
    /// shell waits in a `Suspend`.
    FallbackShell,
    /// `file_and_error_handler_with_context` for a file of the site: the
    /// open of the file waits at `BlockingStep::AssetOpening`.
    FallbackFile,
    /// `site_pkg_dir_service` for a file of the package directory: the open
    /// of the file waits at `BlockingStep::AssetOpening`.
    PackageFile,
    /// `handle_server_fns_with_context` for [`ReadsThenWaits`], which reads
    /// its body whole, then waits.
    FunctionReadingItsBody,
    /// `handle_server_fns_with_context` for [`WaitsWithoutBodyInput`], which
    /// reads its arguments from the query, then waits.
    FunctionWithoutBodyInput,
}

impl Waiting {
    const ALL: [Self; 9] = [
        Self::Page,
        Self::ResponseInner,
        Self::StaticMiss,
        Self::StaticHit,
        Self::FallbackShell,
        Self::FallbackFile,
        Self::PackageFile,
        Self::FunctionReadingItsBody,
        Self::FunctionWithoutBodyInput,
    ];
}

/// The payload limit of server functions in the applications of this file:
/// above [`GIVEN`].
const BODY_LIMIT: usize = 512 * 1024;

/// The length of a body within [`BODY_LIMIT`] that runs beyond what ntex
/// 4.8.0 decodes of a body ahead of a handler that does not read it: the
/// dispatcher stops reading at 32 768 bytes held in the stream of the body
/// (`HIGH_WATERMARK` of `ntex_util::channel::bstream` in ntex-util 4.11.0).
const GIVEN: usize = 256 * 1024;

/// The length of a body within what ntex decodes ahead, as [`GIVEN`] gives.
const SHORT: usize = 1024;

/// The bytes of a body of [`Body::Stalled`] that are sent.
const SENT_BEFORE_THE_STALL: usize = 128 * 1024;

/// The body that the request of a row carries, sent with its head before
/// the work of the route waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    /// No body.
    None,
    /// [`SHORT`] bytes in one chunk of the framing, sent whole.
    Short(Framing),
    /// [`GIVEN`] bytes in one chunk of the framing, sent whole.
    Within(Framing),
    /// [`GIVEN`] bytes in one chunk of the framing, of which the first
    /// [`SENT_BEFORE_THE_STALL`] are sent, after the size line of the chunk
    /// in chunked coding, and nothing after them.
    Stalled(Framing),
    /// [`BODY_LIMIT`] + [`GIVEN`] bytes, which `content-length` declares,
    /// of which the first [`SHORT`] are sent.
    DeclaredBeyond,
    /// Two chunks of [`GIVEN`] bytes and one of [`SHORT`] bytes in chunked
    /// coding, [`SHORT`] bytes more than [`BODY_LIMIT`], sent whole.
    ReadBeyond,
}

/// The pass of the gate at which the application code of a row waits; the
/// first code that asks for it takes it.
#[derive(Clone)]
struct Held(Arc<Mutex<Option<Pass>>>);

thread_local! {
    /// The [`Held`] of the row whose System runs on this thread.
    static ROW: std::cell::RefCell<Option<Held>> = const { std::cell::RefCell::new(None) };
}

impl Held {
    /// The [`Held`] of the row whose System runs on this thread.
    fn of_the_row() -> Self {
        ROW.with(|row| row.borrow().clone())
            .expect("the row sets its gate on the thread of its System")
    }

    /// Makes this the [`Held`] of the row whose System runs on this thread.
    fn for_the_row(&self) {
        ROW.with(|row| *row.borrow_mut() = Some(self.clone()));
    }

    /// Waits at the gate of the pass, when it is still here.
    async fn wait(&self) {
        let pass = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(pass) = pass {
            pass.through().await;
        }
    }
}

/// The header fields that [`set_fields`] sets, one of each class of the
/// section "Header fields" of the rustdoc of `ResponseOptions`: content,
/// selection, freshness and application.
const SET_FIELDS: [&str; 4] = ["etag", "content-language", "cache-control", "x-app"];

/// The status `201` and the fields of [`SET_FIELDS`], each with the value
/// `"set"`, that the application code of a row sets through
/// `ResponseOptions` before it waits.
fn set_fields() {
    if let Some(options) = use_context::<crate::ResponseOptions>() {
        options.set_status(ntex::http::StatusCode::CREATED);
        for name in SET_FIELDS {
            options.insert_header(
                ntex::http::header::HeaderName::from_static(name),
                ntex::http::header::HeaderValue::from_static("\"set\""),
            );
        }
    }
}

/// A view that sets [`set_fields`] and whose resource waits at the gate of
/// the [`Held`] of its row, which an async render awaits.
#[component]
fn Waits() -> impl IntoView {
    set_fields();
    let held = Held::of_the_row();
    let waited = Resource::new(
        || (),
        move |()| {
            let held = held.clone();
            async move {
                held.wait().await;
                String::new()
            }
        },
    );
    view! {
        <Suspense fallback=|| ()>
            {move || Suspend::new(async move { waited.await })}
        </Suspense>
    }
}

/// The static route `/about`.
#[component]
fn WaitingStatic() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route
                    path=path!("/about")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| view! { <p>"About"</p> }
                />
            </Routes>
        </Router>
    }
}

#[server(
    name = ReadsThenWaits,
    prefix = "/api",
    endpoint = "reads_then_waits",
    server = crate::NtexServerFnBackend
)]
async fn reads_then_waits() -> Result<(), ServerFnError> {
    set_fields();
    Held::of_the_row().wait().await;
    Ok(())
}

#[server(
    name = WaitsWithoutBodyInput,
    prefix = "/api",
    endpoint = "waits_without_body_input",
    input = server_fn::codec::GetUrl,
    server = crate::NtexServerFnBackend
)]
async fn waits_without_body_input() -> Result<(), ServerFnError> {
    set_fields();
    Held::of_the_row().wait().await;
    Ok(())
}

/// The site of a row: a root with `hello.txt` and `pkg/app.js`, and the
/// static routes of [`WaitingStatic`], generated for [`Waiting::StaticHit`].
struct Site {
    root: crate::tests::support::root::TempRoot,
    options: LeptosOptions,
    pages: Vec<crate::NtexRouteListing>,
}

async fn site(entry: Waiting) -> Site {
    let root = crate::tests::support::root::TempRoot::new("waiting_work");
    std::fs::write(root.join("hello.txt"), "world!").expect("the site takes a file");
    std::fs::create_dir(root.join("pkg")).expect("the site takes a package directory");
    std::fs::write(root.join("pkg/app.js"), "console.log(1);").expect("the site takes a file");
    let options = LeptosOptions::builder()
        .output_name("waiting_work")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let pages = match entry {
        Waiting::StaticHit | Waiting::StaticMiss => {
            let (pages, generator) = crate::generate_route_list_with_ssg(WaitingStatic);
            if entry == Waiting::StaticHit {
                generator
                    .try_generate(&options)
                    .await
                    .expect("the static page generates");
            }
            pages
        }
        _ => Vec::new(),
    };
    crate::register_explicit::<ReadsThenWaits>();
    crate::register_explicit::<WaitsWithoutBodyInput>();
    Site {
        root,
        options,
        pages,
    }
}

/// The request of `entry`, without its body.
fn request(entry: Waiting) -> Call {
    let call = match entry {
        Waiting::Page => Call::post("/"),
        Waiting::ResponseInner => Call::post("/inner"),
        Waiting::StaticMiss | Waiting::StaticHit => Call::get("/about"),
        Waiting::FallbackShell => Call::get("/missing"),
        Waiting::FallbackFile => Call::get("/hello.txt"),
        Waiting::PackageFile => Call::get("/pkg/app.js"),
        Waiting::FunctionReadingItsBody => Call::post(ReadsThenWaits::PATH)
            .header("content-type", "application/x-www-form-urlencoded"),
        Waiting::FunctionWithoutBodyInput => Call::get(WaitsWithoutBodyInput::PATH),
    };
    call.header("host", "example.test")
}

/// The bytes on the wire of the request of `entry` with `body`.
fn sent(entry: Waiting, body: Body) -> Vec<u8> {
    let call = request(entry);
    let given = || vec![b'a'; GIVEN];
    match body {
        Body::None => wire::request(&call, Version::Http11, Framing::ContentLength),
        Body::Short(framing) => {
            wire::request(&call.body([vec![b'a'; SHORT]]), Version::Http11, framing)
        }
        Body::Within(framing) => wire::request(&call.body([given()]), Version::Http11, framing),
        Body::Stalled(framing) => {
            let mut bytes = wire::request(&call.body([given()]), Version::Http11, framing);
            let head = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map_or(0, |at| at + 4);
            let size_line = match framing {
                Framing::ContentLength => 0,
                Framing::Chunked => format!("{GIVEN:x}\r\n").len(),
            };
            bytes.truncate(head + size_line + SENT_BEFORE_THE_STALL);
            bytes
        }
        Body::DeclaredBeyond => {
            let mut bytes = wire::request(
                &call.body([vec![b'a'; BODY_LIMIT + GIVEN]]),
                Version::Http11,
                Framing::ContentLength,
            );
            let head = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map_or(0, |at| at + 4);
            bytes.truncate(head + SHORT);
            bytes
        }
        Body::ReadBeyond => wire::request(
            &call.body([given(), given(), vec![b'a'; SHORT]]),
            Version::Http11,
            Framing::Chunked,
        ),
    }
}

/// Registers on `cfg` the route of `entry`.
fn routes(entry: Waiting, pages: Vec<crate::NtexRouteListing>, cfg: &mut ServiceConfig) {
    match entry {
        Waiting::Page => {
            cfg.route(
                "/",
                crate::render_app_async_with_context(|| {}, Waits, Method::Post),
            );
        }
        Waiting::ResponseInner => {
            cfg.route(
                "/inner",
                ntex::web::post().to(
                    move |req: HttpRequest, payload: ntex::web::types::Payload| {
                        crate::handle_response_inner(
                            || {},
                            Waits,
                            req,
                            payload.into_inner(),
                            crate::render::async_stream_builder,
                        )
                    },
                ),
            );
        }
        Waiting::StaticMiss | Waiting::StaticHit => {
            crate::register_leptos_routes(cfg, pages, WaitingStatic);
        }
        Waiting::FallbackShell | Waiting::FallbackFile => {
            cfg.route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(
                    || {},
                    |_: LeptosOptions| {
                        view! { <Waits/> }
                    },
                ),
            );
        }
        Waiting::PackageFile => {}
        Waiting::FunctionReadingItsBody | Waiting::FunctionWithoutBodyInput => {
            cfg.route("/api/{tail}*", crate::handle_server_fns_with_context(|| {}));
        }
    }
}

/// Arms the place of the library at which the work of `entry` waits, with
/// `pass`, or hands `pass` to the application code of `entry` as the
/// [`Held`] of the row, on this thread.
fn waiting_place(entry: Waiting, site: &Site, pass: Pass) -> Option<crate::checkpoint::Armed> {
    use crate::checkpoint::{
        AsyncAction, AsyncStep, BlockingAction, BlockingStep, Key, arm_async, arm_blocking,
    };
    let root = std::path::PathBuf::from(&*site.options.site_root);
    let canonical = |dir: &std::path::Path| {
        std::fs::canonicalize(dir).expect("the directory of the site resolves")
    };
    let armed = match entry {
        Waiting::StaticMiss => arm_async(
            AsyncStep::CacheMissed,
            Key::path(&root),
            AsyncAction::Hold(pass),
        ),
        Waiting::StaticHit => arm_blocking(
            BlockingStep::ReadStarting,
            Key::path(&canonical(&root).join("about.html")),
            BlockingAction::Hold(pass),
        ),
        Waiting::FallbackFile => arm_blocking(
            BlockingStep::AssetOpening,
            Key::path(&canonical(&root)),
            BlockingAction::Hold(pass),
        ),
        Waiting::PackageFile => arm_blocking(
            BlockingStep::AssetOpening,
            Key::path(&canonical(&root.join("pkg"))),
            BlockingAction::Hold(pass),
        ),
        Waiting::Page
        | Waiting::ResponseInner
        | Waiting::FallbackShell
        | Waiting::FunctionReadingItsBody
        | Waiting::FunctionWithoutBodyInput => {
            Held(Arc::new(Mutex::new(Some(pass)))).for_the_row();
            return None;
        }
    };
    Held(Arc::new(Mutex::new(None))).for_the_row();
    Some(armed)
}

/// A middleware of the application that sends on its channel once the
/// answer of the inner service to the first request it takes ends: it
/// completes or is dropped.
struct Ending(Rc<Cell<Option<oneshot::Sender<()>>>>);

impl<S, St> ntex::service::Middleware<S, St> for Ending {
    type Service = EndingService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        EndingService {
            service,
            ended: Rc::clone(&self.0),
        }
    }
}

/// The service of [`Ending`].
struct EndingService<S> {
    service: S,
    ended: Rc<Cell<Option<oneshot::Sender<()>>>>,
}

/// Sends on its channel when it is dropped.
struct OnEnd(Option<oneshot::Sender<()>>);

impl Drop for OnEnd {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

impl<S, St, In> ntex::service::Service<St, ntex::web::WebRequest<In>> for EndingService<S>
where
    S: ntex::service::Service<St, ntex::web::WebRequest<In>, Res = ntex::web::WebResponse>,
{
    type Res = ntex::web::WebResponse;
    type Error = S::Error;

    ntex::forward!(St, service);

    async fn call(
        &self,
        req: ntex::web::WebRequest<In>,
        ctx: ntex::service::Ctx<'_, Self, St>,
    ) -> Result<ntex::web::WebResponse, S::Error> {
        let _on_end = OnEnd(self.ended.take());
        ctx.call(&self.service, req).await
    }
}

/// Whether the answer of the route of `entry` to its request with `body`
/// ends within the step deadline after the client ends the connection,
/// once the work of the route waits at its place.
fn ends_after_the_client_left(entry: Waiting, body: Body) -> bool {
    support::runtime::run(move || async move {
        let site = site(entry).await;
        let (mut gate, pass): (Gate, Pass) = gate();
        let armed = waiting_place(entry, &site, pass);
        let (ended, end) = oneshot::channel();
        let Site {
            root,
            options,
            pages,
        } = site;
        let app = App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(options.clone())
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT)),
            )
            .middleware(Ending(Rc::new(Cell::new(Some(ended)))))
            .configure(move |cfg| {
                cfg.service(crate::site_pkg_dir_service(&options));
                routes(entry, pages, cfg);
            });
        let peer = MemoryPeer::serve(app).await;
        peer.send(&sent(entry, body));
        gate.reached("the wait of the work of the route").await;
        // The client half of the transport closes the connection for the
        // server when it is dropped.
        drop(peer);
        let deadline = ntex::time::Millis::from(step_deadline());
        let ended = ntex::time::timeout(deadline, end).await.is_ok();
        drop(gate);
        drop((armed, root));
        ended
    })
}

/// Whether the table leaves the row of `entry` and `body` out:
///
/// - for [`Waiting::FunctionReadingItsBody`], a body that stops before its
///   end: the function holds the reader of the body while it waits for the
///   rest, so its work waits in that read and not at its gate, and a body
///   that a reader holds is left to it (the leaf `when_a_reader_holds_it` of
///   `the_read_of_a_request_body_while_its_handler_works` in
///   `src/entry/request_body_specs.rs`);
/// - for [`Waiting::FunctionReadingItsBody`], a body beyond [`BODY_LIMIT`],
///   and for [`Waiting::FunctionWithoutBodyInput`], a declared length beyond
///   [`BODY_LIMIT`]: the route answers them with `413` before the function
///   waits (the rows `Entry::DeclaredTooLarge` and `Entry::ReadTooLarge` of
///   the leaf `the_entries_of_the_adapter` in `src/tests/reply_contract.rs`).
fn excluded(entry: Waiting, body: Body) -> bool {
    match entry {
        Waiting::FunctionReadingItsBody => matches!(
            body,
            Body::Stalled(_) | Body::DeclaredBeyond | Body::ReadBeyond
        ),
        Waiting::FunctionWithoutBodyInput => body == Body::DeclaredBeyond,
        _ => false,
    }
}

/// The number of rows of [`left_running`] that run at once.
const ROWS_AT_ONCE: usize = 4;

/// The rows of the entries of [`Waiting::ALL`] for each of `bodies`, except
/// those that [`excluded`] leaves out, whose answer does not end by
/// [`ends_after_the_client_left`], each run on a thread of its own,
/// [`ROWS_AT_ONCE`] at a time.
fn left_running(bodies: &[Body]) -> Vec<(Waiting, Body)> {
    let rows = bodies
        .iter()
        .flat_map(|&body| Waiting::ALL.map(|entry| (entry, body)))
        .filter(|&(entry, body)| !excluded(entry, body))
        .collect::<Vec<_>>();
    rows.chunks(ROWS_AT_ONCE)
        .flat_map(|chunk| {
            std::thread::scope(|scope| {
                let runs = chunk
                    .iter()
                    .map(|&(entry, body)| {
                        let run = scope.spawn(move || ends_after_the_client_left(entry, body));
                        (entry, body, run)
                    })
                    .collect::<Vec<_>>();
                runs.into_iter()
                    .filter_map(|(entry, body, run)| {
                        let ended = run
                            .join()
                            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
                        (!ended).then_some((entry, body))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect()
}

/// A middleware of the application that puts in place of the body of each
/// request a body whose first poll yields an error.
struct FailingBody;

impl<S, St> ntex::service::Middleware<S, St> for FailingBody {
    type Service = FailingBodyService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        FailingBodyService { service }
    }
}

/// The service of [`FailingBody`].
struct FailingBodyService<S> {
    service: S,
}

impl<S, St, In> ntex::service::Service<St, ntex::web::WebRequest<In>> for FailingBodyService<S>
where
    S: ntex::service::Service<St, ntex::web::WebRequest<In>, Res = ntex::web::WebResponse>,
{
    type Res = ntex::web::WebResponse;
    type Error = S::Error;

    ntex::forward!(St, service);

    async fn call(
        &self,
        mut req: ntex::web::WebRequest<In>,
        ctx: ntex::service::Ctx<'_, Self, St>,
    ) -> Result<ntex::web::WebResponse, S::Error> {
        req.set_payload(ntex::http::Payload::Stream(Box::pin(
            futures::stream::once(async { Err(ntex::http::error::PayloadError::Incomplete(None)) }),
        )));
        ctx.call(&self.service, req).await
    }
}

/// A function of this crate that builds the route of a row of
/// [`answered_otherwise_to_a_failing_body`], with the request of that row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Builder {
    /// `render_app_async` on POST, for [`Waits`].
    RenderAppAsync,
    /// `render_app_async_with_context` on POST, for [`Waits`].
    RenderAppAsyncWithContext,
    /// `render_app_to_stream` on POST, for [`Waits`].
    RenderAppToStream,
    /// `render_app_to_stream_with_context` on POST, for [`Waits`].
    RenderAppToStreamWithContext,
    /// `render_app_to_stream_with_context_and_replace_blocks` on POST, for
    /// [`Waits`], replacing blocks.
    RenderAppToStreamWithContextAndReplaceBlocks,
    /// `render_app_to_stream_in_order` on POST, for [`Waits`].
    RenderAppToStreamInOrder,
    /// `render_app_to_stream_in_order_with_context` on POST, for [`Waits`].
    RenderAppToStreamInOrderWithContext,
    /// `LeptosRoutes::leptos_routes` of an `App`, for the async page of
    /// [`WaitingPages`].
    AppLeptosRoutes,
    /// `LeptosRoutes::leptos_routes_with_context` of an `App`, for that page.
    AppLeptosRoutesWithContext,
    /// `LeptosRoutes::leptos_routes` of a `ServiceConfig`, for that page.
    ConfigLeptosRoutes,
    /// `LeptosRoutes::leptos_routes_with_context` of a `ServiceConfig`, for
    /// that page.
    ConfigLeptosRoutesWithContext,
    /// `register_leptos_routes`, for that page.
    RegisterLeptosRoutes,
    /// `handle_response_inner`, in a route of the application on POST, for
    /// [`Waits`].
    ResponseInner,
    /// `register_leptos_routes` for a static route whose page is not stored,
    /// waiting at `AsyncStep::CacheMissed`.
    StaticMiss,
    /// `register_leptos_routes` for a static route whose page was generated,
    /// waiting at `BlockingStep::ReadStarting`.
    StaticHit,
    /// `file_and_error_handler` for a path without a file, whose shell is
    /// [`Waits`].
    FallbackShell,
    /// `file_and_error_handler_with_context` for that path.
    FallbackShellWithContext,
    /// `file_and_error_handler` for a file of the site, waiting at
    /// `BlockingStep::AssetOpening`.
    FallbackFile,
    /// `file_and_error_handler` for that file by PUT, waiting there.
    FallbackOtherMethod,
    /// `site_pkg_dir_service` for a file of the package directory, waiting
    /// at `BlockingStep::AssetOpening`.
    PackageFile,
    /// `handle_server_fns` for [`WaitsWithoutBodyInput`].
    HandleServerFns,
    /// `handle_server_fns_with_context` for [`WaitsWithoutBodyInput`].
    HandleServerFnsWithContext,
    /// `LeptosRoutes::leptos_routes` of a `ServiceConfig`, for the route of
    /// [`WaitsWithoutBodyInput`] at its own path.
    FunctionAtItsPath,
}

impl Builder {
    const ALL: [Self; 23] = [
        Self::RenderAppAsync,
        Self::RenderAppAsyncWithContext,
        Self::RenderAppToStream,
        Self::RenderAppToStreamWithContext,
        Self::RenderAppToStreamWithContextAndReplaceBlocks,
        Self::RenderAppToStreamInOrder,
        Self::RenderAppToStreamInOrderWithContext,
        Self::AppLeptosRoutes,
        Self::AppLeptosRoutesWithContext,
        Self::ConfigLeptosRoutes,
        Self::ConfigLeptosRoutesWithContext,
        Self::RegisterLeptosRoutes,
        Self::ResponseInner,
        Self::StaticMiss,
        Self::StaticHit,
        Self::FallbackShell,
        Self::FallbackShellWithContext,
        Self::FallbackFile,
        Self::FallbackOtherMethod,
        Self::PackageFile,
        Self::HandleServerFns,
        Self::HandleServerFnsWithContext,
        Self::FunctionAtItsPath,
    ];

    /// The entry whose site, request and place of the wait the row of this
    /// builder takes.
    fn entry(self) -> Waiting {
        match self {
            Self::RenderAppAsync
            | Self::RenderAppAsyncWithContext
            | Self::RenderAppToStream
            | Self::RenderAppToStreamWithContext
            | Self::RenderAppToStreamWithContextAndReplaceBlocks
            | Self::RenderAppToStreamInOrder
            | Self::RenderAppToStreamInOrderWithContext
            | Self::AppLeptosRoutes
            | Self::AppLeptosRoutesWithContext
            | Self::ConfigLeptosRoutes
            | Self::ConfigLeptosRoutesWithContext
            | Self::RegisterLeptosRoutes => Waiting::Page,
            Self::ResponseInner => Waiting::ResponseInner,
            Self::StaticMiss => Waiting::StaticMiss,
            Self::StaticHit => Waiting::StaticHit,
            Self::FallbackShell | Self::FallbackShellWithContext => Waiting::FallbackShell,
            Self::FallbackFile | Self::FallbackOtherMethod => Waiting::FallbackFile,
            Self::PackageFile => Waiting::PackageFile,
            Self::HandleServerFns | Self::HandleServerFnsWithContext | Self::FunctionAtItsPath => {
                Waiting::FunctionWithoutBodyInput
            }
        }
    }

    /// The request of the row of this builder, without its body.
    fn request(self) -> Call {
        let call = request(self.entry());
        match self {
            Self::AppLeptosRoutes
            | Self::AppLeptosRoutesWithContext
            | Self::ConfigLeptosRoutes
            | Self::ConfigLeptosRoutesWithContext
            | Self::RegisterLeptosRoutes => Call {
                method: "GET",
                target: "/async".to_owned(),
                ..call
            },
            Self::FallbackOtherMethod => Call {
                method: "PUT",
                ..call
            },
            _ => call,
        }
    }

    /// Registers on `cfg` the route of this builder.
    fn routes(self, pages: Vec<crate::NtexRouteListing>, cfg: &mut ServiceConfig) {
        let listed = || crate::generate_route_list(WaitingPages);
        match self {
            Self::RenderAppAsync => {
                cfg.route("/", crate::render_app_async(Waits, Method::Post));
            }
            Self::RenderAppToStream => {
                cfg.route("/", crate::render_app_to_stream(Waits, Method::Post));
            }
            Self::RenderAppToStreamWithContext => {
                cfg.route(
                    "/",
                    crate::render_app_to_stream_with_context(|| {}, Waits, Method::Post),
                );
            }
            Self::RenderAppToStreamWithContextAndReplaceBlocks => {
                cfg.route(
                    "/",
                    crate::render_app_to_stream_with_context_and_replace_blocks(
                        || {},
                        Waits,
                        Method::Post,
                        true,
                    ),
                );
            }
            Self::RenderAppToStreamInOrder => {
                cfg.route(
                    "/",
                    crate::render_app_to_stream_in_order(Waits, Method::Post),
                );
            }
            Self::RenderAppToStreamInOrderWithContext => {
                cfg.route(
                    "/",
                    crate::render_app_to_stream_in_order_with_context(|| {}, Waits, Method::Post),
                );
            }
            Self::ConfigLeptosRoutes => {
                crate::LeptosRoutes::leptos_routes(cfg, listed(), WaitingPages);
            }
            Self::ConfigLeptosRoutesWithContext => {
                crate::LeptosRoutes::leptos_routes_with_context(cfg, listed(), || {}, WaitingPages);
            }
            Self::RegisterLeptosRoutes => {
                crate::register_leptos_routes(cfg, listed(), WaitingPages)
            }
            Self::FallbackShell | Self::FallbackFile | Self::FallbackOtherMethod => {
                cfg.route(
                    "/{tail}*",
                    crate::file_and_error_handler(|_: LeptosOptions| view! { <Waits/> }),
                );
            }
            Self::HandleServerFns => {
                cfg.route("/api/{tail}*", crate::handle_server_fns());
            }
            Self::FunctionAtItsPath => {
                crate::LeptosRoutes::leptos_routes(cfg, Vec::new(), Waits);
            }
            Self::RenderAppAsyncWithContext
            | Self::ResponseInner
            | Self::StaticMiss
            | Self::StaticHit
            | Self::FallbackShellWithContext
            | Self::PackageFile
            | Self::HandleServerFnsWithContext => routes(self.entry(), pages, cfg),
            Self::AppLeptosRoutes | Self::AppLeptosRoutesWithContext => {
                unreachable!("the routes of this builder are registered on the App")
            }
        }
    }
}

/// The async page `/async`, a [`Waits`].
#[component]
fn WaitingPages() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route path=path!("/async") ssr=SsrMode::Async view=Waits/>
            </Routes>
        </Router>
    }
}

/// What a client reads of an answer: its status, the fields of
/// [`SET_FIELDS`] that its head has with the value that [`set_fields`] sets,
/// and its body.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    set_fields: Vec<&'static str>,
    body: Vec<u8>,
}

/// The answer of the route of `builder` to its request with a body of
/// [`SHORT`] bytes, under [`FailingBody`], with the place at which the work
/// of its entry waits armed; `None` when no answer comes within half the
/// step deadline.
fn answer_to_a_failing_body(builder: Builder) -> Option<Answer> {
    support::runtime::run(move || async move {
        let entry = builder.entry();
        let site = site(entry).await;
        let (gate, pass): (Gate, Pass) = gate();
        let armed = waiting_place(entry, &site, pass);
        let Site {
            root,
            options,
            pages,
        } = site;
        let app = || {
            App::new()
                .with_config(
                    ntex::web::WebAppConfig::new()
                        .set_value(options.clone())
                        .set_value(
                            crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT),
                        ),
                )
                .middleware(FailingBody)
        };
        let package = || crate::site_pkg_dir_service(&options);
        let listed = || crate::generate_route_list(WaitingPages);
        // `LeptosRoutes` on an `App` takes no service registered before it,
        // so the package service follows the pages there.
        let mut peer = match builder {
            Builder::AppLeptosRoutes => {
                MemoryPeer::serve(
                    crate::LeptosRoutes::leptos_routes(app(), listed(), WaitingPages)
                        .service(package()),
                )
                .await
            }
            Builder::AppLeptosRoutesWithContext => {
                MemoryPeer::serve(
                    crate::LeptosRoutes::leptos_routes_with_context(
                        app(),
                        listed(),
                        || {},
                        WaitingPages,
                    )
                    .service(package()),
                )
                .await
            }
            _ => {
                MemoryPeer::serve(app().configure(move |cfg| {
                    cfg.service(package());
                    builder.routes(pages, cfg);
                }))
                .await
            }
        };
        let call = builder.request().body([vec![b'a'; SHORT]]);
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let wait = ntex::time::Millis::from(step_deadline() / 2);
        let answer = ntex::time::timeout(wait, peer.response(&call))
            .await
            .ok()
            .map(|response| Answer {
                status: response.head.status,
                set_fields: SET_FIELDS
                    .into_iter()
                    .filter(|name| {
                        response
                            .head
                            .values(name)
                            .iter()
                            .any(|&value| value == b"\"set\"")
                    })
                    .collect(),
                body: match response.body {
                    wire::Body::Complete(body) => body,
                    wire::Body::Forbidden => Vec::new(),
                },
            });
        drop(gate);
        drop((armed, root));
        answer
    })
}

/// The builders of [`Builder::ALL`] whose [`answer_to_a_failing_body`] is
/// another than a `400` without the fields of [`SET_FIELDS`] and with an
/// empty body, each with that answer.
fn answered_otherwise_to_a_failing_body() -> Vec<(Builder, Option<Answer>)> {
    Builder::ALL
        .into_iter()
        .filter_map(|builder| {
            let answer = answer_to_a_failing_body(builder);
            let expected = Answer {
                status: 400,
                set_fields: Vec::new(),
                body: Vec::new(),
            };
            (answer.as_ref() != Some(&expected)).then_some((builder, answer))
        })
        .collect()
}

/// A route of the adapter whose handler answers at its first poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AtTheFirstPoll {
    /// `site_pkg_dir_service` for a file of the package directory, by PUT.
    PackageOtherMethod,
    /// A static route of `register_leptos_routes`, for `/%61bout`, a
    /// spelling of `/about` other than its canonical one.
    StaticOtherSpelling,
    /// `handle_server_fns_with_context` for a path without a function.
    FunctionWithoutAPath,
}

/// The status of the answer of the route of `route` to its request with a
/// body of [`SHORT`] bytes, under [`FailingBody`], and whether its body is
/// empty; `None` when no answer comes within half the step deadline.
fn answer_at_the_first_poll(route: AtTheFirstPoll) -> Option<(u16, bool)> {
    support::runtime::run(move || async move {
        let entry = match route {
            AtTheFirstPoll::PackageOtherMethod => Waiting::PackageFile,
            AtTheFirstPoll::StaticOtherSpelling => Waiting::StaticMiss,
            AtTheFirstPoll::FunctionWithoutAPath => Waiting::FunctionWithoutBodyInput,
        };
        let Site {
            root,
            options,
            pages,
        } = site(entry).await;
        Held(Arc::new(Mutex::new(None))).for_the_row();
        let app = App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(options.clone())
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT)),
            )
            .middleware(FailingBody)
            .configure(move |cfg| {
                cfg.service(crate::site_pkg_dir_service(&options));
                routes(entry, pages, cfg);
            });
        let mut peer = MemoryPeer::serve(app).await;
        let call = match route {
            AtTheFirstPoll::PackageOtherMethod => Call {
                method: "PUT",
                ..request(entry)
            },
            AtTheFirstPoll::StaticOtherSpelling => Call::get("/%61bout"),
            AtTheFirstPoll::FunctionWithoutAPath => Call::post("/api/without_a_function"),
        }
        .header("host", "example.test")
        .body([vec![b'a'; SHORT]]);
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        let wait = ntex::time::Millis::from(step_deadline() / 2);
        let answer = ntex::time::timeout(wait, peer.response(&call))
            .await
            .ok()
            .map(|response| {
                let empty = match response.body {
                    wire::Body::Complete(body) => body.is_empty(),
                    wire::Body::Forbidden => true,
                };
                (response.head.status, empty)
            });
        drop(root);
        answer
    })
}

thread_local! {
    /// The pass at which the middleware of [`CountsItsInput`] waits on the
    /// thread of the System that serves it.
    static MIDDLEWARE_PASS: std::cell::RefCell<Option<Pass>> = const { std::cell::RefCell::new(None) };
}

/// A server-function middleware that waits at [`MIDDLEWARE_PASS`] before it
/// runs the service of the function.
struct WaitsOnce;

/// The service of [`WaitsOnce`].
struct WaitsOnceService(server_fn::middleware::BoxedService<MwReq, MwRes>);

impl server_fn::middleware::Service<MwReq, MwRes> for WaitsOnceService {
    fn run(
        &mut self,
        req: MwReq,
        ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MwRes> + Send>> {
        let pass = MIDDLEWARE_PASS.with(|pass| pass.borrow_mut().take());
        let _ = ser;
        let inner = self.0.run(req);
        Box::pin(async move {
            if let Some(pass) = pass {
                pass.through().await;
            }
            inner.await
        })
    }
}

impl server_fn::middleware::Layer<MwReq, MwRes> for WaitsOnce {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<MwReq, MwRes>,
    ) -> server_fn::middleware::BoxedService<MwReq, MwRes> {
        server_fn::middleware::BoxedService::new(inner.ser, WaitsOnceService(inner))
    }
}

#[server(
    name = CountsItsInput,
    prefix = "/api",
    endpoint = "counts_its_input",
    input = server_fn::codec::StreamingText,
    server = crate::NtexServerFnBackend
)]
#[middleware(WaitsOnce)]
async fn counts_its_input(input: server_fn::codec::TextStream) -> Result<usize, ServerFnError> {
    use futures::StreamExt;
    let mut input = input.into_inner();
    let mut counted = 0;
    while let Some(piece) = input.next().await {
        counted += piece?.len();
    }
    Ok(counted)
}

/// The body of the response to a request of [`CountsItsInput`] with a body
/// of [`GIVEN`] bytes in `framing`, whose head is sent first and whose body
/// is sent once the middleware of the function waits; the runtime settles
/// before the middleware goes on.
fn counted_after_the_head(framing: Framing) -> Result<Vec<u8>, String> {
    let call = Call::post(CountsItsInput::PATH)
        .header("host", "example.test")
        .header("content-type", "text/plain")
        .header("connection", "close");
    let bytes = wire::request(
        &call.clone().body([vec![b'a'; GIVEN]]),
        Version::Http11,
        framing,
    );
    let head = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(0, |at| at + 4);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        support::runtime::run(move || async move {
            crate::register_explicit::<CountsItsInput>();
            let (mut gate, pass) = gate();
            MIDDLEWARE_PASS.with(|held| *held.borrow_mut() = Some(pass));
            let app =
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(
                        crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT),
                    ))
                    .route("/api/{tail}*", crate::handle_server_fns());
            let mut peer = MemoryPeer::serve(app).await;
            peer.send(&bytes[..head]);
            gate.reached("the wait of the middleware of the function")
                .await;
            peer.send(&bytes[head..]);
            support::runtime::settle().await;
            gate.open();
            match peer.response(&call).await.body {
                wire::Body::Complete(body) => body,
                wire::Body::Forbidden => Vec::new(),
            }
        })
    }))
    .map_err(|_| "the exchange failed".to_owned())
}

lets_expect! {
    expect(answered_otherwise_to_a_failing_body()) as the_answer_of_the_routes_when_their_request_body_fails_while_they_wait {
        to is_an_empty_400_without_the_fields_set_through_response_options { equal(Vec::<(Builder, Option<Answer>)>::new()) }
    }
    expect(answer_at_the_first_poll(route)) as the_answer_that_a_handler_gives_at_its_first_poll_when_the_request_body_fails {
        let route = AtTheFirstPoll::PackageOtherMethod;

        to is_the_405_of_the_package_scope { equal(Some((405, true))) }
        when it_is_the_404_of_a_static_route_to_another_spelling_of_its_path {
            let route = AtTheFirstPoll::StaticOtherSpelling;
            to is_that_404 { equal(Some((404, true))) }
        }
        when it_is_the_400_of_the_route_of_server_functions_to_a_path_without_a_function {
            let route = AtTheFirstPoll::FunctionWithoutAPath;
            to is_that_400_with_its_diagnostic { equal(Some((400, false))) }
        }
    }
    expect(counted_after_the_head(framing)) as the_input_of_a_function_whose_middleware_waits_when_its_body_comes_after_its_head {
        let framing = Framing::ContentLength;

        to takes_the_whole_body { equal(Ok(GIVEN.to_string().into_bytes())) }
        when the_body_is_chunked {
            let framing = Framing::Chunked;
            to takes_the_whole_body { equal(Ok(GIVEN.to_string().into_bytes())) }
        }
    }

    expect(left_running(&bodies)) as the_work_of_the_routes_when_the_client_leaves {
        let bodies = [Body::None];

        to ends_for_a_request_without_a_body { equal(Vec::<(Waiting, Body)>::new()) }
        when the_body_is_within_what_ntex_decodes_ahead {
            let bodies = [Body::Short(Framing::ContentLength), Body::Short(Framing::Chunked)];
            to ends { equal(Vec::<(Waiting, Body)>::new()) }
        }
        when the_body_runs_beyond_what_ntex_decodes_ahead {
            let bodies = [Body::Within(Framing::ContentLength), Body::Within(Framing::Chunked)];
            to ends { equal(Vec::<(Waiting, Body)>::new()) }
        }
        when the_body_stops_before_its_end {
            let bodies = [Body::Stalled(Framing::ContentLength), Body::Stalled(Framing::Chunked)];
            to ends { equal(Vec::<(Waiting, Body)>::new()) }
        }
        when its_declared_length_exceeds_the_limit {
            let bodies = [Body::DeclaredBeyond];
            to ends { equal(Vec::<(Waiting, Body)>::new()) }
        }
        when it_exceeds_the_limit_once_read {
            let bodies = [Body::ReadBeyond];
            to ends { equal(Vec::<(Waiting, Body)>::new()) }
        }
    }
}
