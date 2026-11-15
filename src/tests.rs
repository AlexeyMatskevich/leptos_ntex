// ---------------------------------------------------------------------------
// In-crate tests. Kept in the crate (rather than in tests/integration.rs)
// because they touch crate-private helpers — `handle_response_inner`, the
// `entry::process` regression probe, direct access to the
// registration table — that are not exported from the public API.
// ---------------------------------------------------------------------------

use crate as adapter;
#[path = "../tests/support/mod.rs"]
pub(crate) mod support;

use leptos::prelude::*;
use leptos_meta::{MetaTags, provide_meta_context};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};

#[component]
fn StaticApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Static Home"</h1> }
                    />
                    <Route
                        path=path!("/about")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Static About"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

#[component]
fn StaticHeaderApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/headers")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                res.set_status(ntex::http::StatusCode::CREATED);
                                res.insert_header(
                                    ntex::http::header::HeaderName::from_static("x-static-cache"),
                                    ntex::http::header::HeaderValue::from_static("preserved"),
                                );
                                // A deliberately WRONG body-framing header: the
                                // served `Content-Length` must come from the
                                // on-disk file (`NamedFile`), NOT from this stale
                                // snapshot value — that is exactly what the
                                // cache-hit framing-strip (CB-07) guarantees.
                                res.insert_header(
                                    ntex::http::header::CONTENT_LENGTH,
                                    ntex::http::header::HeaderValue::from_static("5"),
                                );
                            }
                            view! { <h1>"Static Headers"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// A `SsrMode::Static` route whose render captures a `302 Found` redirect
/// (status + `Location`) instead of a success status. `error_status` does
/// not skip 3xx, so the route is written to disk and its redirect snapshot is
/// cached — a conditional / range request to it must still redirect (`302`),
/// not be turned into a `304` / `206`.
#[component]
fn StaticRedirectApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/go")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                res.set_status(ntex::http::StatusCode::FOUND);
                                res.insert_header(
                                    ntex::http::header::LOCATION,
                                    ntex::http::header::HeaderValue::from_static("/elsewhere"),
                                );
                            }
                            view! { <h1>"Redirecting"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// Three `SsrMode::Static` routes that differ only on the render-status axis:
/// `/ok` renders with the default status, `/gone` calls
/// `ResponseOptions::set_status(404)`, and `/server-error` sets `500`. Drives
/// the `static_generator_skips_writing_error_routes` test: leptos's static-file
/// builder must NOT persist an ERROR render to disk (the dynamic handler
/// re-renders the real error), so both `gone.html` and `server-error.html` must
/// be absent — `error_status` skips every 4xx/5xx — while `ok.html` is
/// written.
#[component]
fn StaticStatusApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/ok")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Static OK"</h1> }
                    />
                    <Route
                        path=path!("/gone")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                res.set_status(ntex::http::StatusCode::NOT_FOUND);
                            }
                            view! { <h1>"Gone Body"</h1> }
                        }
                    />
                    <Route
                        path=path!("/server-error")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            // A non-404 ERROR render: drives the broadened
                            // `error_status` skip (every 4xx/5xx, not just
                            // 404) — a 500 must NOT be cached to disk either.
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                res.set_status(ntex::http::StatusCode::INTERNAL_SERVER_ERROR);
                            }
                            view! { <h1>"Server Error Body"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

#[component]
fn MixedApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/out")
                        view=|| view! { <h1>"OutOfOrder"</h1> }
                    />
                    <Route
                        path=path!("/in")
                        ssr=SsrMode::InOrder
                        view=|| view! { <h1>"InOrder"</h1> }
                    />
                    <Route
                        path=path!("/async")
                        ssr=SsrMode::Async
                        view=|| view! { <h1>"Async"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

fn mixed_shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <MetaTags/>
            </head>
            <body>
                <MixedApp/>
            </body>
        </html>
    }
}

#[component]
fn UnitApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/")
                        view=|| view! {
                            <>
                                <h1>"Leptos over ntex"</h1>
                                <p>"SSR is rendered through an adapter derived from leptos_actix."</p>
                            </>
                        }
                    />
                    <Route
                        path=path!("/about")
                        view=|| view! {
                            <>
                                <h1>"About"</h1>
                                <p>"This route is generated from the Leptos router and served by ntex."</p>
                            </>
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

fn unit_shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <MetaTags/>
            </head>
            <body>
                <UnitApp/>
            </body>
        </html>
    }
}

// A view that reads an async `Resource` under `<Suspense>`. The whole point
// is that the three streaming modes render its `<Suspense>` DIFFERENTLY:
//   * OutOfOrder: emits the FALLBACK in the shell, then streams the resolved
//     fragment out of order (so the body contains BOTH the fallback marker
//     and an out-of-order replacement chunk).
//   * InOrder / Async: block until the resource resolves, so the body has the
//     RESOLVED content in place and NO fallback marker.
// Deleting the InOrder/Async match arm falls back to the OutOfOrder renderer,
// which a fallback-marker assertion then catches.
thread_local! {
    // A fixture may hand the pending resource an explicit release, so that
    // the moment it resolves is decided by the test rather than by timing.
    pub(super) static RESOURCE_RELEASE: std::cell::RefCell<Option<futures::channel::oneshot::Receiver<()>>> =
        const { std::cell::RefCell::new(None) };
}

#[component]
fn SuspendedView() -> impl IntoView {
    let data = Resource::new(
        || (),
        |_| async move {
            match RESOURCE_RELEASE.with(|release| release.borrow_mut().take()) {
                // The test releases the value once the shell is out, so
                // OutOfOrder demonstrably streams the fallback first.
                Some(release) => {
                    let _ = release.await;
                }
                // Without a release, a real delay keeps the resource pending
                // while the shell renders in ordinary fixtures.
                None => {
                    let _ = sent_sleep(ntex::time::Millis(50)).await;
                }
            }
            String::from("RESOLVED-CONTENT")
        },
    );
    view! {
        <Suspense fallback=move || view! { <span>"FALLBACK-MARKER"</span> }>
            {move || Suspend::new(async move {
                let value = data.await;
                view! { <span>{value}</span> }
            })}
        </Suspense>
    }
}

#[component]
fn SuspenseApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <p>"Not Found"</p> }>
                    <Route path=path!("/out") ssr=SsrMode::OutOfOrder view=SuspendedView/>
                    <Route path=path!("/in") ssr=SsrMode::InOrder view=SuspendedView/>
                    <Route path=path!("/async") ssr=SsrMode::Async view=SuspendedView/>
                </Routes>
            </main>
        </Router>
    }
}

// Routes exercising the non-Static `PathSegment` kinds: a `:param` and a
// terminal `*splat`. The splat view must win over the router fallback for
// BOTH single-segment and nested URLs — the regression pinned here is the
// actix-style `{any:.*}` conversion, under which nested URLs fell through
// to the fallback.
#[component]
fn SplatApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route path=path!("/users/:id") view=|| view! { <h1>"User Param"</h1> } />
                    <Route path=path!("/files/*any") view=|| view! { <h1>"Splat Files"</h1> } />
                </Routes>
            </main>
        </Router>
    }
}

fn splat_shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <MetaTags/>
            </head>
            <body>
                <SplatApp/>
            </body>
        </html>
    }
}

// Single-variant apps so the `PathSegment`-kind route-list spec can pin each
// kind in its own context: a `:param`, a terminal `*splat`, and an optional
// `:id?` (which `expand_optionals` rewrites into two listings before
// `NtexPattern::from_segments` runs).
#[component]
fn ParamRouteApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                <Route path=path!("/users/:id") view=|| view! { <h1>"u"</h1> } />
            </Routes>
        </Router>
    }
}

#[component]
fn SplatRouteApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                <Route path=path!("/files/*any") view=|| view! { <h1>"f"</h1> } />
            </Routes>
        </Router>
    }
}

#[component]
fn OptionalParamRouteApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                <Route path=path!("/users/:id?") view=|| view! { <h1>"u"</h1> } />
            </Routes>
        </Router>
    }
}

#[component]
fn NestedApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <p>"Not Found"</p> }>
                    <Route path=path!("/outer/inner") view=|| view! { <h1>"Nested"</h1> } />
                </Routes>
            </main>
        </Router>
    }
}

// An app that declares NO routes (no `<Router>`/`<Routes>`), so
// `RouteList::generate` yields an empty list and `generate_route_list*` takes
// its synthetic-fallback branch, injecting a single GET `/`. Drives the
// empty-route-tree exclusion spec in `unit_specs.rs`.
#[component]
fn EmptyApp() -> impl IntoView {
    view! { <h1>"empty"</h1> }
}

fn suspense_shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <MetaTags/>
            </head>
            <body>
                <SuspenseApp/>
            </body>
        </html>
    }
}

#[server(
    name = EchoName,
    prefix = "/api",
    endpoint = "echo_name",
    server = crate::NtexServerFnBackend
)]
async fn echo_name(name: String) -> Result<String, ServerFnError> {
    Ok(format!("Hello, {name}"))
}

#[server(
    name = RedirectToAbout,
    prefix = "/api",
    endpoint = "redirect_to_about",
    server = crate::NtexServerFnBackend
)]
async fn redirect_to_about() -> Result<(), ServerFnError> {
    crate::redirect("/about");
    Ok(())
}

#[server(
    name = AlwaysErr,
    prefix = "/api",
    endpoint = "always_err",
    server = crate::NtexServerFnBackend
)]
async fn always_err() -> Result<(), ServerFnError> {
    Err(ServerFnError::new("boom"))
}

/// Streaming-INPUT server fn (`input = StreamingText`): the request body is
/// decoded by [`NtexRequest::try_into_stream`], whose per-chunk payload-limit
/// boundary (`cumulative > limit`) is what
/// `streaming_input_payload_limit_boundary` pins. The fn fully drains the input
/// and returns the total number of received bytes, so a non-overflowing body
/// surfaces as `200 OK` with that count (proving the drain ran), while an
/// overflow trips the request-scoped `PayloadTooLarge` marker the dispatcher
/// promotes to 413. Distinct from the buffered `try_into_bytes` path the
/// existing 413 tests exercise and from the `Websocket` echo (which uses
/// `try_into_websocket`, not `try_into_stream`).
#[server(
    name = DrainStreamingInput,
    prefix = "/api",
    endpoint = "drain_streaming_input",
    input = server_fn::codec::StreamingText,
    server = crate::NtexServerFnBackend
)]
async fn drain_streaming_input(
    input: server_fn::codec::TextStream,
) -> Result<usize, ServerFnError> {
    use futures::StreamExt;
    let mut total = 0usize;
    let mut stream = input.into_inner();
    while let Some(chunk) = stream.next().await {
        total += chunk?.len();
    }
    Ok(total)
}

// --- Middleware short-circuit fixtures ------------------------------------
//
// A server_fn middleware `Layer` that short-circuits `service.run` with its OWN
// response (an auth-redirect `302`, or a conditional `304`), never calling the
// inner server fn. Drives the `middleware_redirect` and
// `middleware_not_modified` contracts in `server_fn_http`.
//
// One generic `Layer` carries a builder fn pointer so each guarded server fn
// can short-circuit with a different response without duplicating the
// `Service`/`Layer` boilerplate.
use crate::server_fn::request::NtexRequest as MwReq;
use crate::server_fn::response::NtexServerResponse as MwRes;

struct ShortCircuitLayer(fn() -> MwRes);
struct ShortCircuitService(fn() -> MwRes);

impl server_fn::middleware::Service<MwReq, MwRes> for ShortCircuitService {
    fn run(
        &mut self,
        _req: MwReq,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = MwRes> + Send>> {
        let build = self.0;
        Box::pin(async move { build() })
    }
}

impl server_fn::middleware::Layer<MwReq, MwRes> for ShortCircuitLayer {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<MwReq, MwRes>,
    ) -> server_fn::middleware::BoxedService<MwReq, MwRes> {
        // Reuse the inner service's error serializer; replace the service with
        // one that always short-circuits, so the inner server fn never runs.
        server_fn::middleware::BoxedService::new(inner.ser, ShortCircuitService(self.0))
    }
}

fn mw_redirect_to_login() -> MwRes {
    MwRes::from(
        ntex::web::HttpResponse::Found()
            .header(ntex::http::header::LOCATION, "/login")
            .build(),
    )
}

fn mw_not_modified() -> MwRes {
    MwRes::from(ntex::web::HttpResponse::NotModified().build())
}

#[server(
    name = GuardedByRedirect,
    prefix = "/api",
    endpoint = "guarded_by_redirect",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(mw_redirect_to_login))]
async fn guarded_by_redirect() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware short-circuits before the body runs".into())
}

#[server(
    name = GuardedByNotModified,
    prefix = "/api",
    endpoint = "guarded_by_not_modified",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(mw_not_modified))]
async fn guarded_by_not_modified() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware short-circuits before the body runs".into())
}

#[server(
    name = EchoWebsocket,
    prefix = "/api",
    endpoint = "echo_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn echo_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    Ok(input)
}

// Echo websocket whose OUTPUT stream carries a drop probe. The regression
// pinned through it: the websocket bridge task must observe peer
// disconnects — without that signal it keeps a clone of the input sender
// alive forever, the server-fn forwarder never sees EOF, and this stream
// (plus both channels and the task) leaks on every closed connection.
static WS_PROBE_OUTPUT_DROPPED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[server(
    name = LeakProbeWebsocket,
    prefix = "/api",
    endpoint = "leak_probe_websocket",
    protocol = server_fn::Websocket<server_fn::codec::JsonEncoding, server_fn::codec::JsonEncoding>,
    server = crate::NtexServerFnBackend
)]
async fn leak_probe_websocket(
    input: server_fn::BoxedStream<String, ServerFnError>,
) -> Result<server_fn::BoxedStream<String, ServerFnError>, ServerFnError> {
    use futures::StreamExt;

    struct DropProbe;
    impl Drop for DropProbe {
        fn drop(&mut self) {
            WS_PROBE_OUTPUT_DROPPED.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let probe = DropProbe;
    let input: std::pin::Pin<
        Box<dyn futures::Stream<Item = Result<String, ServerFnError>> + Send>,
    > = input.into();
    Ok(input
        .map(move |item| {
            let _alive = &probe;
            item
        })
        .into())
}

#[server(
    name = ProbePath,
    prefix = "/api",
    endpoint = "probe_path",
    server = crate::NtexServerFnBackend
)]
async fn probe_path() -> Result<String, ServerFnError> {
    let req: ntex::web::HttpRequest = crate::extract()
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    Ok(req.path().to_string())
}

#[server(
    name = MultiLocation,
    prefix = "/api",
    endpoint = "multi_location",
    server = crate::NtexServerFnBackend
)]
async fn multi_location() -> Result<(), ServerFnError> {
    let res = leptos::prelude::use_context::<crate::ResponseOptions>()
        .ok_or_else(|| ServerFnError::new("no ResponseOptions in context".to_string()))?;
    res.append_header(
        ntex::http::header::LOCATION,
        ntex::http::header::HeaderValue::from_static("/one"),
    );
    res.append_header(
        ntex::http::header::LOCATION,
        ntex::http::header::HeaderValue::from_static("/two"),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared helper for the test submodules below.
// ---------------------------------------------------------------------------

/// Runs each specification subject on the application's native ntex runtime.
/// Subjects return their observable results after their asynchronous work ends.
/// No panic may begin on the thread of the run, as `support::panics::under`
/// counts them.
pub(crate) fn run_ntex<T: 'static>(future: impl std::future::Future<Output = T> + 'static) -> T {
    run_ntex_expecting_panics(0, future)
}

/// A wait of `duration` that a `Send` future can hold: a task of the current
/// runtime sleeps, since the timers of ntex are not `Send`, and the receiver
/// completes once that task ends.
pub(crate) fn sent_sleep(duration: ntex::time::Millis) -> futures::channel::oneshot::Receiver<()> {
    let (slept, wait) = futures::channel::oneshot::channel();
    drop(ntex::rt::spawn(async move {
        ntex::time::sleep(duration).await;
        let _ = slept.send(());
    }));
    wait
}

/// What runs the ntex System of [`run_ntex_on`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum SystemRuns {
    /// [`crate::RequestRuntime`] over the default runtime, as [`run_ntex`]
    /// builds it.
    WithARequestRuntime,
    /// The default runtime of ntex, without a `RequestRuntime`.
    WithoutARequestRuntime,
}

/// [`run_ntex`] on a System that `runner` says what runs.
pub(crate) fn run_ntex_on<T: 'static>(
    runner: SystemRuns,
    future: impl std::future::Future<Output = T> + 'static,
) -> T {
    match runner {
        SystemRuns::WithARequestRuntime => run_ntex(future),
        SystemRuns::WithoutARequestRuntime => support::panics::under(0, || {
            support::runtime::system("ntex", ntex::rt::Builder::testing, ntex::rt::DefaultRuntime)
                .block_on(future)
        }),
    }
}

/// [`run_ntex`] for a subject in which `expected` panics begin on the thread
/// of the run.
pub(crate) fn run_ntex_expecting_panics<T: 'static>(
    expected: usize,
    future: impl std::future::Future<Output = T> + 'static,
) -> T {
    support::panics::under(expected, || {
        support::runtime::system(
            "ntex",
            ntex::rt::Builder::testing,
            crate::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(future)
    })
}

/// The step deadline that `support::runtime::limits_from` gives for the
/// value of its `DEADLINE_VARIABLE` in the environment: the ceiling of a wait
/// whose end without its event the leaf reports as part of its outcome rather
/// than as a failed step.
pub(crate) fn step_deadline() -> std::time::Duration {
    let limits = support::runtime::limits_from(
        std::env::var_os(support::runtime::DEADLINE_VARIABLE).as_deref(),
    );
    std::time::Duration::from_millis(limits.step_ms)
}

/// What `call` returns on a thread of its own, or `None` when it has not
/// returned within ten seconds, for a call that waits without end; that
/// thread is then left behind. A panic of `call` resumes here.
pub(crate) fn returned_in_time<T: Send + 'static>(
    call: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    use std::sync::mpsc::RecvTimeoutError;
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = sender.send(call());
    });
    // TECHNICAL DEADLINE: a call that waits for a lock that nothing releases.
    match receiver.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(returned) => {
            let _ = worker.join();
            Some(returned)
        }
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => match worker.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => unreachable!("a call that returned sent what it returned"),
        },
    }
}

#[derive(Clone)]
pub(crate) struct TempSiteRoot(std::sync::Arc<TempSiteRootInner>);
struct TempSiteRootInner(std::path::PathBuf);

impl std::ops::Deref for TempSiteRoot {
    type Target = std::path::PathBuf;
    fn deref(&self) -> &Self::Target {
        &self.0.0
    }
}

impl AsRef<std::path::Path> for TempSiteRoot {
    fn as_ref(&self) -> &std::path::Path {
        self.0.0.as_path()
    }
}

impl Drop for TempSiteRootInner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A uniquely created directory, removed even when a specification panics.
pub(crate) fn temp_site_root(name: &str) -> TempSiteRoot {
    use std::sync::atomic::{AtomicU64, Ordering};
    static UNIQUE: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "leptos_ntex_{name}_{}_{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed),
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return TempSiteRoot(std::sync::Arc::new(TempSiteRootInner(path))),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test site root {}: {error}", path.display()),
        }
    }
}

mod answer_destruction;
mod connection_lifetime;
mod diagnostic_sites;
mod environment;
mod executor;
mod file_fallback;
mod method_ownership;
mod owner_lifecycle;
mod page_paths;
mod panic_boundary;
mod rendering;
mod request_body_panics;
mod response_fields;
mod response_options;
mod route_patterns;
mod route_walks;
mod server_fn_http;
mod static_route_forms;
mod static_routes;
mod system_lifetime;
mod task_ownership;
mod task_panic_scope;
mod unit_specs;
#[cfg(all(test, target_os = "macos"))]
mod unwind_tables;
mod waiting_work;
mod websocket;

mod head_containment;
mod protocol_contract;
mod reply_contract;
