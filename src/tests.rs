// ---------------------------------------------------------------------------
// In-crate tests: unlike the specs in `tests/`, they can reach items the
// crate does not export.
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
                                // snapshot value: a stored page is served with
                                // the framing of its file.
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

/// A `SsrMode::Static` route whose render calls `redirect` to `/elsewhere`,
/// so it captures a `302 Found` redirect instead of a success status.
/// `error_status` does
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
                            crate::redirect("/elsewhere");
                            view! { <h1>"Redirecting"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// Three `SsrMode::Static` routes that differ only in the status of the
/// render: `/ok` keeps the default, `/gone` sets 404 and `/server-error`
/// sets 500. The specs `the_static_generation` and
/// `the_static_error_response` render them: the 404 and 500 renders are
/// answered with their status and are not written to disk, while `ok.html`
/// is.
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
                            // A status of the 5xx class: `error_status` skips
                            // every 4xx and 5xx, so a 500 is not written to
                            // disk either.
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
                                <p>"This page is rendered on the server and sent by ntex."</p>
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

#[server(
    name = EchoNameCbor,
    prefix = "/api",
    endpoint = "echo_name_cbor",
    input = server_fn::codec::Cbor,
    server = crate::NtexServerFnBackend
)]
async fn echo_name_cbor(name: String) -> Result<String, ServerFnError> {
    Ok(format!("Hello, {name}"))
}

/// Streaming-INPUT server fn (`input = StreamingText`): the request body is
/// decoded by [`NtexRequest::try_into_stream`], whose payload-limit boundary
/// (`cumulative > limit`) is what `a_payload_against_the_limit` in
/// `server_fn_http` pins when the function reads the body as a stream. The
/// fn fully drains the input and returns the total number of received bytes,
/// so a non-overflowing body surfaces as `200 OK` with that count (proving
/// the drain ran), while an overflow trips the request-scoped
/// `PayloadTooLarge` marker the dispatcher promotes to 413. Distinct from the
/// buffered `try_into_string` and `try_into_bytes` paths of `EchoName` and
/// `EchoNameCbor` and from the `Websocket` echo (which uses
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

/// A streaming-input server fn that reads its input to the end, skips the
/// error that ends it and answers the number of bytes of the chunks it read.
#[server(
    name = CountReadBytes,
    prefix = "/api",
    endpoint = "count_read_bytes",
    input = server_fn::codec::StreamingText,
    server = crate::NtexServerFnBackend
)]
async fn count_read_bytes(input: server_fn::codec::TextStream) -> Result<usize, ServerFnError> {
    use futures::StreamExt;
    let mut total = 0usize;
    let mut stream = input.into_inner();
    while let Some(chunk) = stream.next().await {
        if let Ok(chunk) = chunk {
            total += chunk.len();
        }
    }
    Ok(total)
}

// --- Middleware short-circuit fixtures ------------------------------------
//
// A server_fn middleware `Layer` that answers `service.run` with the response
// of its builder fn pointer, never calling the inner server fn.
// `GuardedByRedirect` answers with a `302` to `/login`; other specifications
// give it builders of their own.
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

/// What runs the ntex System of [`SystemRuns::run`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum SystemRuns {
    /// [`crate::RequestRuntime`] over the default runtime, as
    /// `support::runtime::run` builds it.
    WithARequestRuntime,
    /// The default runtime of ntex, without a `RequestRuntime`.
    WithoutARequestRuntime,
}

impl SystemRuns {
    /// Runs the future that `make` creates through `support::runtime::run`,
    /// or through `support::runtime::run_with` with the default runtime of
    /// ntex, as `self` says, and returns its output.
    pub(crate) fn run<T, F>(self, make: impl FnOnce() -> F + Send + 'static) -> T
    where
        F: std::future::Future<Output = T> + 'static,
        T: Send + 'static,
    {
        match self {
            Self::WithARequestRuntime => support::runtime::run(make),
            Self::WithoutARequestRuntime => {
                support::runtime::run_with(ntex::rt::DefaultRuntime, make)
            }
        }
    }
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

/// What a response shows of who answered it: a refusal of the adapter
/// carries `Cache-Control: no-store`, and its `405` also `Allow`; the
/// answers of ntex, of the default service and of a handler of the
/// application carry neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Answered {
    pub(crate) status: u16,
    /// The `Allow` of the response.
    pub(crate) allow: Option<String>,
    /// The `Cache-Control` of the response.
    pub(crate) cache_control: Option<String>,
}

impl Answered {
    /// What `head` shows of who answered.
    pub(crate) fn of(head: &support::http::Head) -> Self {
        Self {
            status: head.status,
            allow: head.field("allow"),
            cache_control: head.field("cache-control"),
        }
    }

    /// What a response of `status` with the fields `headers` shows of who
    /// answered.
    pub(crate) fn of_fields(status: u16, headers: &ntex::http::HeaderMap) -> Self {
        Self {
            status,
            allow: support::http::field(headers, "allow"),
            cache_control: support::http::field(headers, "cache-control"),
        }
    }

    /// A refusal of the adapter with `status` and without `Allow`.
    pub(crate) fn refusal(status: u16) -> Self {
        Self {
            status,
            allow: None,
            cache_control: Some("no-store".to_owned()),
        }
    }

    /// The `405` refusal of the adapter that allows `allow`.
    pub(crate) fn refused_method(allow: &str) -> Self {
        Self {
            allow: Some(allow.to_owned()),
            ..Self::refusal(405)
        }
    }

    /// An answer of `status` with neither field.
    pub(crate) fn without_fields(status: u16) -> Self {
        Self {
            status,
            allow: None,
            cache_control: None,
        }
    }
}

/// Whether a request reached the file lookup of the file fallback in the
/// site root, which the fallback makes before it answers, unless the
/// configuration holds no `LeptosOptions`, and which a route of a page or of
/// a server function and the package scope of a directory below the site
/// root do not make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileLookup {
    Reached,
    NotReached,
}

/// The first pass of a request through the file lookup in the site root,
/// watched from [`FileLookup::watch`] until [`LookupWatch::seen`].
pub(crate) struct LookupWatch {
    reached: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _armed: crate::checkpoint::Armed,
}

impl FileLookup {
    /// Watches the file lookup in the site root at `root` for one request.
    pub(crate) fn watch(root: &std::path::Path) -> LookupWatch {
        use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
        use std::sync::{Arc, atomic::AtomicBool};
        let reached = Arc::new(AtomicBool::new(false));
        let set = reached.clone();
        let armed = arm_blocking(
            BlockingStep::AssetOpening,
            Key::path(
                &root
                    .canonicalize()
                    .expect("the site root of the stand exists"),
            ),
            BlockingAction::Run(Box::new(move || {
                set.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            })),
        );
        LookupWatch {
            reached,
            _armed: armed,
        }
    }
}

impl LookupWatch {
    /// Whether the request reached the lookup; ends the watch.
    pub(crate) fn seen(self) -> FileLookup {
        if self.reached.load(std::sync::atomic::Ordering::SeqCst) {
            FileLookup::Reached
        } else {
            FileLookup::NotReached
        }
    }
}

/// The response shows `expected` of who answered it.
pub(crate) fn answered_as(
    expected: Answered,
) -> impl Fn(&support::http::Snapshot) -> lets_expect::AssertionResult {
    move |snapshot| {
        let actual = Answered::of(&snapshot.head);
        if actual == expected {
            Ok(())
        } else {
            Err(lets_expect::AssertionError::new(vec![format!(
                "expected the answer {expected:?}, got {actual:?}"
            )]))
        }
    }
}

/// Arms the place where a lock that waits finds the file at `path` held,
/// with `action`; `None` when `path` names no file.
pub(crate) fn lock_contention_at(
    path: &std::path::Path,
    action: crate::checkpoint::BlockingAction,
) -> Option<crate::checkpoint::Armed> {
    use crate::checkpoint::{BlockingStep, Key, arm_blocking};
    let object = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| crate::platform::object(&metadata))?;
    Some(arm_blocking(
        BlockingStep::LockContended,
        Key::Object(object),
        action,
    ))
}

/// Watches the inventories of the entries below the directory at `path`,
/// through whichever descriptor of the directory the library takes them.
pub(crate) fn inventories_of(path: &std::path::Path) -> crate::checkpoint::Watch {
    use crate::checkpoint::{Key, Observed, watch};
    let object = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| crate::platform::object(&metadata))
        .expect("the directory of the fixture has an object");
    watch(Observed::InventoryTaken, Key::Object(object))
}

/// [`lock_contention_at`] whose attempt announces the held file through
/// `contention`.
pub(crate) fn contention_at(
    path: &std::path::Path,
    contention: support::blocking::Contention,
) -> Option<crate::checkpoint::Armed> {
    lock_contention_at(
        path,
        crate::checkpoint::BlockingAction::Run(Box::new(move || {
            contention.found();
            Ok(())
        })),
    )
}

mod answer_destruction;
mod connection_lifetime;
pub(crate) mod diagnostic_sites;
mod environment;
mod executor;
mod file_fallback;
mod form_redirect_origin;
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
mod scope_probe;
mod server_fn_http;
mod slow_clients;
mod static_route_forms;
mod static_routes;
mod system_lifetime;
mod task_ownership;
mod task_panic_scope;
#[cfg(all(test, feature = "tracing"))]
pub(crate) mod tracing_default;
mod unit_specs;
#[cfg(all(test, target_os = "macos"))]
mod unwind_tables;
mod waiting_work;
mod websocket;

mod head_containment;
mod protocol_contract;
mod reply_contract;
