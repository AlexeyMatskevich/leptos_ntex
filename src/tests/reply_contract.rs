//! What a client sees of the answers of the adapter, over the entries that
//! [`Entry`] lists.
//!
//! Each entry is served on a System of its own, on a thread of its own:
//! by the HTTP/1 service of ntex over `support::wire::MemoryPeer`, whose
//! responses are read with `MemoryPeer::response`, or in the process, where
//! `support::http::call` reads the response that the route hands to ntex.

use super::*;
use leptos_router::Method;
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{App, DefaultError, HttpResponse, ServiceConfig},
};
use server_fn::{ServerFn, error::ServerFnError};
use std::{
    future::Future,
    panic::{self, AssertUnwindSafe},
};
use support::{
    http::{Call, Head, Snapshot},
    wire::{self, Framing, MemoryPeer, Version},
};

/// Declares an enum and `ALL`, its variants in the order of the list, from
/// one list, so that `ALL` holds each variant.
macro_rules! table {
    ($(#[$meta:meta])* enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum $name {
            $($(#[$variant_meta])* $variant,)+
        }

        impl $name {
            const ALL: &'static [$name] = &[$($name::$variant,)+];
        }
    };
}

table! {
    /// A way in which a request reaches a handler of the adapter: the route
    /// that takes it, and the state of the site, of the request or of the
    /// runtime that selects the answer of that route.
    enum Entry {
        /// `render_app_to_stream` on GET.
        RenderedOutOfOrder,
        /// `render_app_to_stream_in_order` on GET.
        RenderedInOrder,
        /// `render_app_async` on GET.
        RenderedAsync,
        /// `render_app_to_stream` on POST.
        RenderedForPost,
        /// The route of an `SsrMode` that the adapter does not render.
        UnsupportedMode,
        /// `file_and_error_handler` for a path without a file: the shell.
        FallbackShell,
        /// `file_and_error_handler` for a file of the site.
        FallbackFile,
        /// `file_and_error_handler` for a file whose only coding the
        /// request refuses.
        FallbackRefusedCoding,
        /// `file_and_error_handler` for a file that fails the precondition
        /// of the request.
        FallbackFailedPrecondition,
        /// `site_pkg_dir_service` for a file of the package directory.
        PackageAsset,
        /// `site_pkg_dir_service` for a path without a file.
        PackageMiss,
        /// A static route whose page was generated at startup.
        StaticHit,
        /// A static route whose page is not published yet.
        StaticMiss,
        /// A static route whose render sets an error status.
        StaticError,
        /// A static route requested by another spelling of its path.
        StaticSpelling,
        /// `handle_server_fns` for a function that returns its value.
        FunctionResult,
        /// `handle_server_fns` for a function whose output is a stream.
        FunctionStream,
        /// `handle_server_fns` for a function that returns an error.
        FunctionError,
        /// `handle_server_fns` for a function whose middleware answers.
        FunctionMiddleware,
        /// `handle_server_fns` for a function called from an HTML form.
        FunctionFormRedirect,
        /// The route of a function at its own path, registered with the
        /// routes of the application.
        FunctionAtItsPath,
        /// `handle_server_fns` for a path without a function.
        CatchAllWithoutFunction,
        /// `handle_server_fns` for a function that does not take the
        /// method of the request.
        CatchAllWrongMethod,
        /// `handle_server_fns` for a body whose declared length exceeds
        /// the payload limit.
        DeclaredTooLarge,
        /// `handle_server_fns` for a chunked body that exceeds the payload
        /// limit once read.
        ReadTooLarge,
        /// `handle_server_fns` for a WebSocket handshake that the adapter
        /// refuses.
        RefusedHandshake,
        /// A rendered route on a System built without `RequestRuntime`.
        WithoutRequestScope,
    }
}

/// The methods for which an entry is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Methods {
    /// The route of the entry is bound to GET, and with GET to HEAD.
    GetAndHead,
    /// The answer of the entry is defined for a request of the one method
    /// named: the method of its route, of its server function or of the
    /// WebSocket handshake.
    Only(&'static str),
    /// The answer of the entry is a refusal of `handle_server_fns` by the
    /// path or the method of the request itself, so the entry is defined for
    /// the methods that no server function at the path of the request takes:
    /// each method at a path without a function, and each method other than
    /// that of the function at its path.
    NotTakenByAFunction,
}

/// The methods for which `entry` is defined, as the variant of [`Methods`]
/// whose description it meets.
fn method(entry: Entry) -> Methods {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::UnsupportedMode
        | Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticSpelling
        | Entry::WithoutRequestScope => Methods::GetAndHead,
        Entry::RenderedForPost
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge => Methods::Only("POST"),
        Entry::RefusedHandshake => Methods::Only("GET"),
        Entry::CatchAllWithoutFunction | Entry::CatchAllWrongMethod => Methods::NotTakenByAFunction,
    }
}

/// The runtime of the System that serves an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    /// `RequestRuntime` around the default runtime of ntex.
    Scoped,
    /// The default runtime of ntex alone, without a `RequestScope`.
    Plain,
}

/// The runtime of the System that serves `entry`.
fn stand(entry: Entry) -> Stand {
    match entry {
        Entry::WithoutRequestScope => Stand::Plain,
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::UnsupportedMode
        | Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticSpelling
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake => Stand::Scoped,
    }
}

/// The payload limit of server functions in the applications of entries.
const LIMIT: usize = 64;

/// The request of `entry` and how it delimits its body.
fn request(entry: Entry) -> (Call, Framing) {
    let function = |path: &str| {
        Call::post(path)
            .header("host", "example.test")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
    };
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::UnsupportedMode
        | Entry::WithoutRequestScope => (Call::get("/"), Framing::ContentLength),
        Entry::RenderedForPost => (Call::post("/"), Framing::ContentLength),
        Entry::FallbackShell => (Call::get("/missing"), Framing::ContentLength),
        Entry::FallbackFile => (Call::get("/hello.txt"), Framing::ContentLength),
        Entry::FallbackRefusedCoding => (
            Call::get("/hello.txt").header("accept-encoding", "identity;q=0"),
            Framing::ContentLength,
        ),
        Entry::FallbackFailedPrecondition => (
            Call::get("/hello.txt").header("if-match", "\"another\""),
            Framing::ContentLength,
        ),
        Entry::PackageAsset => (Call::get("/pkg/app.js"), Framing::ContentLength),
        Entry::PackageMiss => (Call::get("/pkg/missing.js"), Framing::ContentLength),
        Entry::StaticHit | Entry::StaticMiss => (Call::get("/about"), Framing::ContentLength),
        Entry::StaticError => (Call::get("/gone"), Framing::ContentLength),
        Entry::StaticSpelling => (Call::get("/%61bout"), Framing::ContentLength),
        Entry::FunctionResult | Entry::FunctionAtItsPath => (
            function(EchoName::PATH).body(["name=Alice"]),
            Framing::ContentLength,
        ),
        Entry::FunctionStream => (function(StreamedReply::PATH), Framing::ContentLength),
        Entry::FunctionError => (function(AlwaysErr::PATH), Framing::ContentLength),
        Entry::FunctionMiddleware => (function(GuardedByRedirect::PATH), Framing::ContentLength),
        Entry::FunctionFormRedirect => {
            let mut call = function(EchoName::PATH)
                .header("referer", "http://example.test/form")
                .body(["name=Alice"]);
            call.headers.retain(|(name, _)| name != "accept");
            (call.header("accept", "text/html"), Framing::ContentLength)
        }
        Entry::CatchAllWithoutFunction => (Call::get("/api/none"), Framing::ContentLength),
        Entry::CatchAllWrongMethod => (Call::get(EchoName::PATH), Framing::ContentLength),
        Entry::DeclaredTooLarge => (
            function(EchoName::PATH).body([vec![b'a'; LIMIT + 1]]),
            Framing::ContentLength,
        ),
        Entry::ReadTooLarge => (
            function(EchoName::PATH).body([vec![b'a'; LIMIT], vec![b'a'; LIMIT]]),
            Framing::Chunked,
        ),
        Entry::RefusedHandshake => {
            let mut call = support::ws::handshake(EchoWebsocket::PATH);
            call.headers
                .retain(|(name, _)| name != "sec-websocket-version");
            (
                call.header("sec-websocket-version", "99"),
                Framing::ContentLength,
            )
        }
    }
}

/// The status with which the handler of `entry` answers its request.
fn answer(entry: Entry) -> u16 {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::FallbackFile
        | Entry::PackageAsset
        | Entry::StaticHit
        | Entry::StaticMiss
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionAtItsPath => 200,
        Entry::FunctionMiddleware | Entry::FunctionFormRedirect => 302,
        Entry::CatchAllWithoutFunction | Entry::RefusedHandshake => 400,
        Entry::FallbackShell | Entry::PackageMiss | Entry::StaticSpelling => 404,
        Entry::CatchAllWrongMethod => 405,
        Entry::FallbackRefusedCoding => 406,
        Entry::StaticError => 410,
        Entry::FallbackFailedPrecondition => 412,
        Entry::DeclaredTooLarge | Entry::ReadTooLarge => 413,
        Entry::UnsupportedMode | Entry::FunctionError | Entry::WithoutRequestScope => 500,
    }
}

#[server(
    name = StreamedReply,
    prefix = "/api",
    endpoint = "streamed_reply",
    output = server_fn::codec::StreamingText,
    server = crate::NtexServerFnBackend
)]
async fn streamed_reply() -> Result<server_fn::codec::TextStream, ServerFnError> {
    Ok(server_fn::codec::TextStream::from(futures::stream::iter([
        "first ", "second",
    ])))
}

/// Static routes `/about`, whose page renders, and `/gone`, whose render
/// sets `410 Gone`.
#[component]
fn StaticPages() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <p>"Not Found"</p> }>
                <Route
                    path=path!("/about")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| view! { <p>"About"</p> }
                />
                <Route
                    path=path!("/gone")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| {
                        if let Some(response) = use_context::<crate::ResponseOptions>() {
                            response.set_status(StatusCode::GONE);
                        }
                        view! { <p>"Gone"</p> }
                    }
                />
            </Routes>
        </Router>
    }
}

fn page() -> impl IntoView {
    view! { <p>"Page"</p> }
}

/// The site of an entry: a root with `hello.txt` and `pkg/app.js`, and the
/// static routes of [`StaticPages`] for the static entries.
struct Site {
    root: TempSiteRoot,
    options: LeptosOptions,
    pages: Vec<crate::NtexRouteListing>,
}

async fn site(entry: Entry) -> Site {
    let root = temp_site_root("reply_contract");
    std::fs::write(root.join("hello.txt"), "world!").expect("the site takes a file");
    std::fs::create_dir(root.join("pkg")).expect("the site takes a package directory");
    std::fs::write(root.join("pkg/app.js"), "console.log(1);").expect("the site takes a file");
    let options = LeptosOptions::builder()
        .output_name("reply_contract")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let pages = if matches!(
        entry,
        Entry::StaticHit | Entry::StaticMiss | Entry::StaticError | Entry::StaticSpelling
    ) {
        let (pages, generator) = gen_route_list_with_ssg(StaticPages);
        if entry == Entry::StaticHit {
            generator
                .try_generate(&options)
                .await
                .expect("the static pages generate");
        }
        pages
    } else {
        Vec::new()
    };
    crate::register_explicit::<EchoName>();
    crate::register_explicit::<StreamedReply>();
    crate::register_explicit::<AlwaysErr>();
    crate::register_explicit::<GuardedByRedirect>();
    crate::register_explicit::<EchoWebsocket>();
    Site {
        root,
        options,
        pages,
    }
}

/// Registers on `cfg` the routes through which the request of `entry`
/// reaches its handler.
fn routes(entry: Entry, site: Site, cfg: &mut ServiceConfig<DefaultError>) {
    match entry {
        Entry::RenderedOutOfOrder | Entry::WithoutRequestScope => {
            cfg.route("/", crate::render_app_to_stream(page, Method::Get));
        }
        Entry::RenderedInOrder => {
            cfg.route("/", crate::render_app_to_stream_in_order(page, Method::Get));
        }
        Entry::RenderedAsync => {
            cfg.route("/", crate::render_app_async(page, Method::Get));
        }
        Entry::RenderedForPost => {
            cfg.route("/", crate::render_app_to_stream(page, Method::Post));
        }
        Entry::UnsupportedMode => {
            cfg.route(
                "/",
                crate::render::unsupported_ssr_mode_route(Method::Get, &SsrMode::Async),
            );
        }
        Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition => {
            cfg.route(
                "/{tail}*",
                crate::file_and_error_handler(|_: LeptosOptions| view! { <p>"Missing"</p> }),
            );
        }
        Entry::PackageAsset | Entry::PackageMiss => {
            cfg.service(crate::site_pkg_dir_service(&site.options));
        }
        Entry::StaticHit | Entry::StaticMiss | Entry::StaticError | Entry::StaticSpelling => {
            crate::register_leptos_routes(cfg, site.pages, StaticPages);
        }
        Entry::FunctionAtItsPath => crate::register_leptos_routes(cfg, Vec::new(), page),
        Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake => {
            cfg.route("/api/{tail}*", crate::handle_server_fns());
        }
    }
}

/// The application of an entry over its `Site`: the options of the site,
/// the payload limit [`LIMIT`], the routes of the entry, and `421
/// Misdirected Request`, a status that no entry names, for a request that
/// no route takes.
macro_rules! application {
    ($entry:expr, $site:expr) => {{
        let entry: Entry = $entry;
        let site: Site = $site;
        App::new()
            .state(site.options.clone())
            .state(crate::LeptosServerFnConfig::new().with_payload_limit(LIMIT))
            .default_service(ntex::web::to(|| async {
                HttpResponse::build(StatusCode::MISDIRECTED_REQUEST).finish()
            }))
            .configure(move |cfg| routes(entry, site, cfg))
    }};
}

/// Runs the future that `make` creates on a new System of the stand of
/// `entry`, on a thread of its own: `Ok` of its output, or `Err` of the
/// message of the failure of the run, such as a stand that could not read
/// a response.
fn on_stand<T, F>(entry: Entry, make: impl FnOnce() -> F + Send + 'static) -> Result<T, String>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    panic::catch_unwind(AssertUnwindSafe(|| match stand(entry) {
        Stand::Scoped => support::runtime::run(make),
        Stand::Plain => support::runtime::run_with(ntex::rt::DefaultRuntime, make),
    }))
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
            })
            .unwrap_or_else(|| "the run failed with a payload that is not text".to_owned())
    })
}

/// Serves the application of `entry` with the HTTP/1 service of ntex, on
/// the stand of `entry`, and runs `exchange` with a peer of it, as
/// [`on_stand`] runs a future.
fn exchanged<T, F>(
    entry: Entry,
    exchange: impl FnOnce(MemoryPeer) -> F + Send + 'static,
) -> Result<T, String>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let peer = MemoryPeer::serve(application!(entry, site)).await;
        let outcome = exchange(peer).await;
        drop(root);
        outcome
    })
}

/// [`exchanged`] with two peers of one service of the application, whose
/// first two cache misses of a static page wait for each other.
fn exchanged_by_two_misses<T, F>(
    entry: Entry,
    exchange: impl FnOnce([MemoryPeer; 2]) -> F + Send + 'static,
) -> Result<T, String>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let _misses = crate::static_routes::test_hooks::two_misses(std::path::PathBuf::from(
            &*site.options.site_root,
        ));
        let peers = MemoryPeer::serve_each(application!(entry, site)).await;
        let outcome = exchange(peers).await;
        drop(root);
        outcome
    })
}

/// Calls the application of `entry` with `call` in the process, without
/// the HTTP/1 service of ntex, on the stand of `entry`, and reads the
/// response whole with `support::http::call`, as [`on_stand`] runs a
/// future.
fn called(entry: Entry, call: Call) -> Result<Snapshot, String> {
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let service = ntex::web::test::init_service(application!(entry, site)).await;
        let snapshot = support::http::call(&service, call).await;
        drop(root);
        snapshot
    })
}

/// The entries among `entries` whose request is answered with another
/// status than [`answer`] names, each with what was observed.
fn misanswered(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter_map(|&entry| {
            let (call, framing) = request(entry);
            let observed = exchanged(entry, move |mut peer| async move {
                peer.send(&wire::request(&call, Version::Http11, framing));
                peer.response(&call).await.head.status
            });
            match observed {
                Ok(status) if status == answer(entry) => None,
                Ok(status) => Some((entry, format!("answered {status}, not {}", answer(entry)))),
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

/// How a response head delimits its body.
#[derive(Debug, PartialEq, Eq)]
enum Delimited {
    /// One `content-length` line, with its value.
    Length(Vec<u8>),
    /// One `transfer-encoding: chunked` line.
    Chunked,
    /// Neither line.
    Neither,
}

/// How `head` delimits its body.
///
/// The area of this reading: heads with one `content-length` line, one
/// `transfer-encoding` line whose value is `chunked`, or neither; `Err`
/// names any other head, so that a comparison over it fails and the area is
/// revisited.
fn delimited(head: &Head) -> Result<Delimited, String> {
    let lengths = head.values("content-length");
    let codings = head.values("transfer-encoding");
    match (lengths.as_slice(), codings.as_slice()) {
        ([length], []) => Ok(Delimited::Length(length.to_vec())),
        ([], [coding]) if coding.eq_ignore_ascii_case(b"chunked") => Ok(Delimited::Chunked),
        ([], []) => Ok(Delimited::Neither),
        _ => Err(format!(
            "the comparison of framing reads heads with one content-length line, one chunked transfer-encoding line or neither; revisit it for content-length {:?} and transfer-encoding {:?}",
            texts(&lengths),
            texts(&codings),
        )),
    }
}

/// The values of header lines as text, with invalid UTF-8 replaced.
fn texts(values: &[&[u8]]) -> Vec<String> {
    values
        .iter()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .collect()
}

/// The header fields whose lines the head of a response to HEAD repeats
/// from the response to GET.
const REPEATED: [&str; 3] = ["content-type", "etag", "vary"];

/// What `head`, the head of the response to HEAD, does not repeat of `get`,
/// the head of the response to GET of the same target, as text.
///
/// HEAD repeats the status, the lines of [`REPEATED`] and the framing of
/// GET.
fn unrepeated(get: &Head, head: &Head) -> Vec<String> {
    let mut found = Vec::new();
    if head.status != get.status {
        found.push(format!(
            "status {} for HEAD, {} for GET",
            head.status, get.status
        ));
    }
    for name in REPEATED {
        if head.values(name) != get.values(name) {
            found.push(format!(
                "{name} {:?} for HEAD, {:?} for GET",
                texts(&head.values(name)),
                texts(&get.values(name)),
            ));
        }
    }
    match (delimited(get), delimited(head)) {
        (Ok(of_get), Ok(of_head)) => {
            if of_head != of_get {
                found.push(format!("framing {of_head:?} for HEAD, {of_get:?} for GET"));
            }
        }
        (Err(outside), _) | (_, Err(outside)) => found.push(outside),
    }
    found
}

/// How [`heads_unlike_get`] sends HEAD and GET of an entry, so that the
/// site answers each in the state that the entry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pairing {
    /// HEAD and then GET on one connection at once: the answer to HEAD
    /// leaves the state of the site as it was.
    OneConnection,
    /// HEAD and GET on two connections, as two cache misses of a static
    /// page that wait for each other and then for one generation: the
    /// answer to a cache miss publishes the page, so a second request on
    /// one connection would read a published page.
    TwoCacheMisses,
}

/// The [`Pairing`] of `entry`.
fn pairing(entry: Entry) -> Pairing {
    match entry {
        Entry::StaticMiss => Pairing::TwoCacheMisses,
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::UnsupportedMode
        | Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticError
        | Entry::StaticSpelling
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake
        | Entry::WithoutRequestScope => Pairing::OneConnection,
    }
}

/// The entries among `entries` whose method is [`Methods::GetAndHead`] and
/// whose response to HEAD does not repeat the response to GET, each with
/// what differs.
///
/// HEAD and GET of the target of the entry are sent as its [`Pairing`]
/// says. On one connection the response to GET is read from the bytes that
/// follow the head of the response to HEAD, so bytes after that head make
/// the read of the second response fail; on two connections the bytes that
/// the server writes after that head while the runtime settles are among
/// what differs.
fn heads_unlike_get(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter(|&&entry| method(entry) == Methods::GetAndHead)
        .filter_map(|&entry| {
            let (get, framing) = request(entry);
            let head = Call {
                method: "HEAD",
                ..get.clone()
            };
            let observed = match pairing(entry) {
                Pairing::OneConnection => exchanged(entry, move |mut peer| async move {
                    let mut bytes = wire::request(&head, Version::Http11, framing);
                    bytes.extend(wire::request(&get, Version::Http11, framing));
                    peer.send(&bytes);
                    let of_head = peer.response(&head).await.head;
                    let of_get = peer.response(&get).await.head;
                    (of_get, of_head, Vec::new())
                }),
                Pairing::TwoCacheMisses => {
                    exchanged_by_two_misses(entry, move |[mut for_head, mut for_get]| async move {
                        for_head.send(&wire::request(&head, Version::Http11, framing));
                        for_get.send(&wire::request(&get, Version::Http11, framing));
                        let of_head = for_head.response(&head).await.head;
                        let after_head = for_head.written_while_settling().await;
                        let of_get = for_get.response(&get).await.head;
                        (of_get, of_head, after_head)
                    })
                }
            };
            match observed {
                Ok((of_get, of_head, after_head)) => {
                    let mut found = unrepeated(&of_get, &of_head);
                    if !after_head.is_empty() {
                        found.push(format!(
                            "bytes after the head of the response to HEAD: {:?}",
                            String::from_utf8_lossy(&after_head)
                        ));
                    }
                    (!found.is_empty()).then(|| (entry, found.join("; ")))
                }
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

/// The entries among `entries` whose method is [`Methods::GetAndHead`] and
/// whose response to HEAD, called in the process, has a body that yields
/// bytes, each with those bytes as text.
///
/// In the process the body is the one that the route hands to ntex; the
/// HTTP/1 service of `ntex` 3.12.3, which writes no body for HEAD, is not
/// involved.
fn heads_with_a_body(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter(|&&entry| method(entry) == Methods::GetAndHead)
        .filter_map(|&entry| {
            let (get, _) = request(entry);
            let head = Call {
                method: "HEAD",
                ..get
            };
            match called(entry, head) {
                Ok(snapshot) if snapshot.body.is_empty() => None,
                Ok(snapshot) => Some((
                    entry,
                    format!(
                        "{} bytes of body: {:?}",
                        snapshot.body.len(),
                        String::from_utf8_lossy(&snapshot.body)
                    ),
                )),
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

lets_expect! {
    expect(misanswered(Entry::ALL)) as the_entries_of_the_adapter {
        to are_each_answered_by_their_own_handler { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(heads_unlike_get(Entry::ALL)) as the_entries_answering_get_and_head {
        to head_repeats_get { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(heads_with_a_body(Entry::ALL)) as the_entries_answering_head_in_the_process {
        to head_yields_no_body { equal(Vec::<(Entry, String)>::new()) }
    }
}
