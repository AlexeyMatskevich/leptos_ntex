//! What a client sees of the answers of the adapter, over the entries that
//! [`Entry`] lists.
//!
//! Each entry is served on a System of its own, on a thread of its own:
//! by the HTTP/1 service of ntex over `support::wire::MemoryPeer`, whose
//! responses are read with `MemoryPeer::response`, or in the process, where
//! `support::http::call` reads the response that the route hands to ntex.

use super::*;
use crate::entry::RefusalKind;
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
        /// `file_and_error_handler` for a file and a range of the request
        /// that the file cannot satisfy.
        FallbackUnsatisfiableRange,
        /// `file_and_error_handler` for a file and a `Range` that is not
        /// text.
        FallbackMalformedRange,
        /// `site_pkg_dir_service` for a file of the package directory.
        PackageAsset,
        /// `site_pkg_dir_service` for a path without a file.
        PackageMiss,
        /// A static route whose page was generated at startup.
        StaticHit,
        /// A static route whose page, generated at startup, sets the fields
        /// of [`Fields::File`].
        StaticHitWithFields,
        /// That route, for a request whose precondition its page fails.
        StaticFailedPrecondition,
        /// That route, for a range that its page cannot satisfy.
        StaticUnsatisfiableRange,
        /// That route, for a `Range` that is not text.
        StaticMalformedRange,
        /// A static route whose page is not published yet.
        StaticMiss,
        /// A static route whose render sets an error status.
        StaticError,
        /// A static route whose render sets `204 No Content`.
        StaticWithoutContent,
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
    /// named: the method of its route, of its server function, of the
    /// WebSocket handshake, or the one method for which a server reads
    /// `Range`.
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
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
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
        Entry::RefusedHandshake
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange => Methods::Only("GET"),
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
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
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
        Entry::FallbackUnsatisfiableRange => (
            Call::get("/hello.txt").header("range", "bytes=99-100"),
            Framing::ContentLength,
        ),
        Entry::FallbackMalformedRange => (
            Call::get("/hello.txt").header("range", NOT_TEXT_RANGE),
            Framing::ContentLength,
        ),
        Entry::PackageAsset => (Call::get("/pkg/app.js"), Framing::ContentLength),
        Entry::PackageMiss => (Call::get("/pkg/missing.js"), Framing::ContentLength),
        Entry::StaticHit | Entry::StaticMiss => (Call::get("/about"), Framing::ContentLength),
        Entry::StaticError => (Call::get("/gone"), Framing::ContentLength),
        Entry::StaticWithoutContent => (Call::get("/empty"), Framing::ContentLength),
        Entry::StaticHitWithFields => (Call::get("/fields"), Framing::ContentLength),
        Entry::StaticFailedPrecondition => (
            Call::get("/fields").header("if-match", "\"another\""),
            Framing::ContentLength,
        ),
        Entry::StaticUnsatisfiableRange => (
            Call::get("/fields").header("range", "bytes=99999-"),
            Framing::ContentLength,
        ),
        Entry::StaticMalformedRange => (
            Call::get("/fields").header("range", NOT_TEXT_RANGE),
            Framing::ContentLength,
        ),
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

/// A `Range` whose value is not text: `bytes=` and an `é` in UTF-8.
const NOT_TEXT_RANGE: &[u8] = b"bytes=\xc3\xa9";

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
        | Entry::StaticHitWithFields
        | Entry::StaticMiss
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionAtItsPath => 200,
        Entry::StaticWithoutContent => 204,
        Entry::FunctionMiddleware | Entry::FunctionFormRedirect => 302,
        Entry::CatchAllWithoutFunction
        | Entry::RefusedHandshake
        | Entry::FallbackMalformedRange
        | Entry::StaticMalformedRange => 400,
        Entry::FallbackShell | Entry::PackageMiss | Entry::StaticSpelling => 404,
        Entry::CatchAllWrongMethod => 405,
        Entry::FallbackRefusedCoding => 406,
        Entry::StaticError => 410,
        Entry::FallbackFailedPrecondition | Entry::StaticFailedPrecondition => 412,
        Entry::FallbackUnsatisfiableRange | Entry::StaticUnsatisfiableRange => 416,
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

/// Static routes `/about`, whose page renders, `/fields`, whose page sets
/// the fields of [`Fields::File`], `/gone`, whose render sets `410 Gone`,
/// and `/empty`, whose render sets `204 No Content`.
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
                    path=path!("/fields")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| {
                        set_file_fields(&expect_context::<crate::ResponseOptions>());
                        view! { <p>"Fields"</p> }
                    }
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
                <Route
                    path=path!("/empty")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| {
                        if let Some(response) = use_context::<crate::ResponseOptions>() {
                            response.set_status(StatusCode::NO_CONTENT);
                        }
                        view! { <p>"Empty"</p> }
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
    let generated = matches!(
        entry,
        Entry::StaticHit
            | Entry::StaticHitWithFields
            | Entry::StaticFailedPrecondition
            | Entry::StaticUnsatisfiableRange
            | Entry::StaticMalformedRange
            | Entry::StaticWithoutContent
    );
    let pages = if generated
        || matches!(
            entry,
            Entry::StaticMiss | Entry::StaticError | Entry::StaticSpelling
        ) {
        let (pages, generator) = gen_route_list_with_ssg(StaticPages);
        if generated {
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
/// reaches its handler. The routes whose builders take a context run
/// [`context`].
fn routes(entry: Entry, site: Site, cfg: &mut ServiceConfig<DefaultError>) {
    match entry {
        Entry::RenderedOutOfOrder | Entry::WithoutRequestScope => {
            cfg.route(
                "/",
                crate::render_app_to_stream_with_context(context, page, Method::Get),
            );
        }
        Entry::RenderedInOrder => {
            cfg.route(
                "/",
                crate::render_app_to_stream_in_order_with_context(context, page, Method::Get),
            );
        }
        Entry::RenderedAsync => {
            cfg.route(
                "/",
                crate::render_app_async_with_context(context, page, Method::Get),
            );
        }
        Entry::RenderedForPost => {
            cfg.route(
                "/",
                crate::render_app_to_stream_with_context(context, page, Method::Post),
            );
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
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange => {
            cfg.route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(context, |_: LeptosOptions| {
                    view! { <p>"Missing"</p> }
                }),
            );
        }
        Entry::PackageAsset | Entry::PackageMiss => {
            cfg.service(crate::site_pkg_dir_service(&site.options));
        }
        Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
        | Entry::StaticSpelling => {
            crate::register_leptos_routes(cfg, site.pages, StaticPages);
        }
        Entry::FunctionAtItsPath => {
            crate::LeptosRoutes::leptos_routes_with_context(cfg, Vec::new(), context, page);
        }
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
            cfg.route(
                "/api/{tail}*",
                crate::handle_server_fns_with_context(context),
            );
        }
    }
}

/// The request header that names the fields which [`context`] sets.
const SET: &str = "x-set-fields";

/// The marker value of each field that [`context`] sets, except
/// `Set-Cookie`.
const MARKER: &str = "x-app";

/// The cookies that [`context`] sets for [`Fields::Classes`].
const COOKIES: [&str; 2] = ["one=1", "two=2"];

/// What [`context`] sets through `ResponseOptions`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fields {
    /// The status `202 Accepted`; `etag` and `content-x-unknown`, fields of
    /// content; `content-language`, a field of selection; `cache-control`, a
    /// field of freshness; `x-application` and the two [`COOKIES`], fields
    /// of the application.
    Classes,
    /// The fields of the transport and of the WebSocket handshake that
    /// [`PROTOCOL`] names, and `x-application`, a field of the application
    /// that shows that the context ran.
    Protocol,
    /// The status `200 OK`.
    Success,
    /// No status: `ResponseOptions::overwrite` with parts without one.
    NoStatus,
    /// What [`set_file_fields`] sets.
    File,
    /// The status `204 No Content`.
    NoContent,
    /// The status `205 Reset Content`.
    ResetContent,
    /// The status `304 Not Modified`.
    NotModified,
    /// The status `103 Early Hints`.
    EarlyHints,
}

impl Fields {
    /// The value of the header [`SET`] that names these fields.
    fn value(self) -> &'static str {
        match self {
            Self::Classes => "classes",
            Self::Protocol => "protocol",
            Self::Success => "success",
            Self::NoStatus => "no-status",
            Self::File => "file",
            Self::NoContent => "no-content",
            Self::ResetContent => "reset-content",
            Self::NotModified => "not-modified",
            Self::EarlyHints => "early-hints",
        }
    }
}

/// The fields of the transport and of the WebSocket handshake that
/// [`context`] sets for [`Fields::Protocol`].
const PROTOCOL: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-length",
    "sec-websocket-x",
];

/// The media type that [`set_file_fields`] sets as `Content-Type`.
const MEDIA_TYPE: &str = "text/x-app";

/// The fields of content that [`set_file_fields`] sets with the value
/// [`MARKER`].
const FILE_CONTENT: [&str; 6] = [
    "etag",
    "last-modified",
    "accept-ranges",
    "content-range",
    "content-encoding",
    "content-x-unknown",
];

/// The fields of selection that [`set_file_fields`] sets with the value
/// [`MARKER`].
const FILE_SELECTION: [&str; 3] = ["content-language", "content-location", "repr-digest"];

/// Sets, through `options`, the status `200 OK`; [`MEDIA_TYPE`] as
/// `Content-Type` and the fields of [`FILE_CONTENT`], fields of content; the
/// fields of [`FILE_SELECTION`], fields of selection; `cache-control`, a
/// field of freshness; `x-application` and the two [`COOKIES`], fields of
/// the application.
fn set_file_fields(options: &crate::ResponseOptions) {
    let marker = || ntex::http::header::HeaderValue::from_static(MARKER);
    let name = ntex::http::header::HeaderName::from_static;
    options.set_status(StatusCode::OK);
    options.insert_header(
        name("content-type"),
        ntex::http::header::HeaderValue::from_static(MEDIA_TYPE),
    );
    for field in FILE_CONTENT
        .into_iter()
        .chain(FILE_SELECTION)
        .chain(["cache-control", "x-application"])
    {
        options.insert_header(name(field), marker());
    }
    for cookie in COOKIES {
        options.append_header(
            name("set-cookie"),
            ntex::http::header::HeaderValue::from_static(cookie),
        );
    }
}

/// The context of the applications of entries: sets, through
/// `ResponseOptions`, the [`Fields`] that the header [`SET`] of the request
/// names; nothing when the request has no such header.
fn context() {
    let set = use_context::<crate::Request>().and_then(|request| {
        request
            .with(|http| http.headers().get(SET).cloned())
            .ok()
            .flatten()
    });
    let Some(set) = set else {
        return;
    };
    let options = expect_context::<crate::ResponseOptions>();
    let marker = || ntex::http::header::HeaderValue::from_static(MARKER);
    let name = ntex::http::header::HeaderName::from_static;
    let fields = [
        Fields::Classes,
        Fields::Protocol,
        Fields::Success,
        Fields::NoStatus,
        Fields::File,
        Fields::NoContent,
        Fields::ResetContent,
        Fields::NotModified,
        Fields::EarlyHints,
    ]
    .into_iter()
    .find(|fields| fields.value().as_bytes() == set.as_bytes());
    match fields {
        Some(Fields::Classes) => {
            options.set_status(StatusCode::ACCEPTED);
            options.insert_header(name("etag"), marker());
            options.insert_header(name("content-x-unknown"), marker());
            options.insert_header(name("content-language"), marker());
            options.insert_header(name("cache-control"), marker());
            options.insert_header(name("x-application"), marker());
            for cookie in COOKIES {
                options.append_header(
                    name("set-cookie"),
                    ntex::http::header::HeaderValue::from_static(cookie),
                );
            }
        }
        Some(Fields::Protocol) => {
            for field in PROTOCOL {
                options.insert_header(name(field), marker());
            }
            options.insert_header(name("x-application"), marker());
        }
        Some(Fields::Success) => options.set_status(StatusCode::OK),
        Some(Fields::NoStatus) => options.overwrite(crate::ResponseParts::default()),
        Some(Fields::File) => set_file_fields(&options),
        Some(Fields::NoContent) => options.set_status(StatusCode::NO_CONTENT),
        Some(Fields::ResetContent) => options.set_status(StatusCode::RESET_CONTENT),
        Some(Fields::NotModified) => options.set_status(StatusCode::NOT_MODIFIED),
        Some(Fields::EarlyHints) => options.set_status(StatusCode::from_u16(103).unwrap()),
        None => panic!(
            "the header {SET} names no fields of the context: {:?}",
            String::from_utf8_lossy(set.as_bytes())
        ),
    }
}

/// Whether the handler of an entry runs [`context`] before it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Context {
    /// It does.
    Runs,
    /// It does not: the builder of its route takes no context, or the
    /// handler answers before it would run one.
    Skipped,
}

/// Whether the handler of `entry` runs [`context`] before it answers.
fn context_of(entry: Entry) -> Context {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake => Context::Runs,
        // `unsupported_ssr_mode_route`, `site_pkg_dir_service` and the
        // static routes of `register_leptos_routes` take no context; the
        // catch-all answers before it dispatches; a handler without a
        // `RequestScope` answers before it provides a context.
        Entry::UnsupportedMode
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
        | Entry::StaticSpelling
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::WithoutRequestScope => Context::Skipped,
    }
}

/// Whether the application sets the fields of [`Fields::File`] for the
/// request of `entry` when the request names them in [`SET`]: through
/// [`context`], or through the page `/fields` of [`StaticPages`], whatever
/// the request names.
fn sets_the_file_fields(entry: Entry) -> bool {
    match entry {
        Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange => true,
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::UnsupportedMode
        | Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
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
        | Entry::WithoutRequestScope => context_of(entry) == Context::Runs,
    }
}

/// Who writes the answer to the request of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Author {
    /// The application: a page, a server function or its middleware.
    Application,
    /// A file, evaluated against the request.
    File,
    /// The adapter, in place of the answer of the application.
    Adapter,
}

/// Who writes the answer to the request of `entry`.
fn author(entry: Entry) -> Author {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::FallbackShell
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath => Author::Application,
        Entry::FallbackFile
        | Entry::PackageAsset
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticWithoutContent => Author::File,
        Entry::UnsupportedMode
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
        | Entry::PackageMiss
        | Entry::StaticSpelling
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake
        | Entry::WithoutRequestScope => Author::Adapter,
    }
}

/// The head of the response to the request of `entry` with the header
/// [`SET`] that names `fields`, read on the wire.
fn head_with(entry: Entry, fields: Fields) -> Result<Head, String> {
    let (call, framing) = request(entry);
    let call = call.header(SET, fields.value());
    exchanged(entry, move |mut peer| async move {
        peer.send(&wire::request(&call, Version::Http11, framing));
        peer.response(&call).await.head
    })
}

/// The values of the lines of `name` in `head`, as text.
fn lines(head: &Head, name: &str) -> Vec<String> {
    texts(&head.values(name))
}

/// Whether the answer to the request of `entry` is a refusal of the range
/// of that request, which the evaluation of a file gives only from the base
/// status `200`: from another status that the application sets for the
/// file, the evaluation does not read the range and the file answers.
fn refuses_a_range(entry: Entry) -> bool {
    match entry {
        Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange => true,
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
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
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
        | Entry::WithoutRequestScope => false,
    }
}

/// The entries whose author is [`Author::Adapter`] and whose handler runs
/// [`context`]: the refusals among the entries that the sections "Status"
/// and "Header fields" of the rustdoc of `ResponseOptions` name. The
/// sections also name the `500` in place of an informational status, which
/// no entry provokes; `crate::entry::reply::specs`
/// `the_fields_of_the_application` holds what they say of it.
const NAMED_REFUSALS: [Entry; 6] = [
    Entry::FallbackRefusedCoding,
    Entry::FallbackFailedPrecondition,
    Entry::FallbackUnsatisfiableRange,
    Entry::FallbackMalformedRange,
    Entry::ReadTooLarge,
    Entry::RefusedHandshake,
];

/// The entries among `entries` whose author is [`Author::Adapter`] and
/// whose handler runs [`context`], other than those for which
/// [`refuses_a_range`] holds, and whose response to a request for
/// [`Fields::Classes`] carries a status other than [`answer`] names, a
/// field of content or of selection that the context set, or lacks a field
/// of freshness or of the application that the context set; each with what
/// was observed. When those entries, with those for which
/// [`refuses_a_range`] holds, are not [`NAMED_REFUSALS`], the entries in
/// which they differ, each with a message that the rustdoc is to be
/// revised for it.
///
/// [`Fields::Classes`] sets the status `202`, from which the evaluation of a
/// file reads no range, so an entry for which [`refuses_a_range`] holds is
/// not a refusal under it; [`refusals_with_file_fields_of_the_application`],
/// whose fields set `200`, holds the rule for those entries.
fn refusals_with_fields_of_the_application(entries: &[Entry]) -> Vec<(Entry, String)> {
    let refusals = entries
        .iter()
        .copied()
        .filter(|&entry| author(entry) == Author::Adapter && context_of(entry) == Context::Runs)
        .collect::<Vec<_>>();
    if refusals != NAMED_REFUSALS {
        return entries
            .iter()
            .copied()
            .filter(|entry| refusals.contains(entry) != NAMED_REFUSALS.contains(entry))
            .map(|entry| {
                (
                    entry,
                    format!(
                        "the sections \"Status\" and \"Header fields\" of the rustdoc of \
                         ResponseOptions name the refusals {NAMED_REFUSALS:?} among the entries, \
                         and the refusals after the context are {refusals:?}: revise them for \
                         this entry"
                    ),
                )
            })
            .collect();
    }
    refusals
        .into_iter()
        .filter(|&entry| !refuses_a_range(entry))
        .filter_map(|entry| match head_with(entry, Fields::Classes) {
            Ok(head) => {
                let mut found = Vec::new();
                if head.status != answer(entry) {
                    found.push(format!("status {}, not {}", head.status, answer(entry)));
                }
                for name in ["etag", "content-x-unknown", "content-language"] {
                    if lines(&head, name).contains(&MARKER.to_owned()) {
                        found.push(format!("{name} of the application"));
                    }
                }
                for name in ["cache-control", "x-application"] {
                    if !lines(&head, name).contains(&MARKER.to_owned()) {
                        found.push(format!("no {name} of the application"));
                    }
                }
                let cookies = lines(&head, "set-cookie");
                if !COOKIES
                    .iter()
                    .all(|cookie| cookies.contains(&(*cookie).to_owned()))
                {
                    found.push(format!("set-cookie {cookies:?}"));
                }
                (!found.is_empty()).then(|| (entry, found.join("; ")))
            }
            Err(failure) => Some((entry, failure)),
        })
        .collect()
}

/// The entries among `entries` whose handler runs [`context`] and whose
/// response to a request for [`Fields::Protocol`] lacks the
/// `x-application` that the context set, or carries a line of
/// [`PROTOCOL`] with the value that the context set; each with what was
/// observed.
fn entries_sending_protocol_fields_of_the_application(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter(|&&entry| context_of(entry) == Context::Runs)
        .filter_map(|&entry| match head_with(entry, Fields::Protocol) {
            Ok(head) => {
                let mut found = Vec::new();
                if !lines(&head, "x-application").contains(&MARKER.to_owned()) {
                    found.push("no x-application of the application".to_owned());
                }
                let sent = PROTOCOL
                    .into_iter()
                    .filter(|name| lines(&head, name).contains(&MARKER.to_owned()))
                    .collect::<Vec<_>>();
                if !sent.is_empty() {
                    found.push(sent.join(", "));
                }
                (!found.is_empty()).then(|| (entry, found.join("; ")))
            }
            Err(failure) => Some((entry, failure)),
        })
        .collect()
}

/// The entries among `entries` whose author is [`Author::Adapter`] and for
/// which the application sets the fields of [`Fields::File`], and whose
/// response to a request for them carries a status other than [`answer`]
/// names, [`MEDIA_TYPE`] as `Content-Type`, a line of a field of
/// [`FILE_CONTENT`] or of [`FILE_SELECTION`] with the value [`MARKER`], or
/// lacks the `cache-control`, the `x-application` or a cookie that the
/// application set; each with what was observed.
fn refusals_with_file_fields_of_the_application(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .copied()
        .filter(|&entry| author(entry) == Author::Adapter && sets_the_file_fields(entry))
        .filter_map(|entry| match head_with(entry, Fields::File) {
            Ok(head) => {
                let mut found = Vec::new();
                if head.status != answer(entry) {
                    found.push(format!("status {}, not {}", head.status, answer(entry)));
                }
                if lines(&head, "content-type").contains(&MEDIA_TYPE.to_owned()) {
                    found.push("content-type of the application".to_owned());
                }
                for name in FILE_CONTENT.into_iter().chain(FILE_SELECTION) {
                    if lines(&head, name).contains(&MARKER.to_owned()) {
                        found.push(format!("{name} of the application"));
                    }
                }
                for name in ["cache-control", "x-application"] {
                    if !lines(&head, name).contains(&MARKER.to_owned()) {
                        found.push(format!("no {name} of the application"));
                    }
                }
                let cookies = lines(&head, "set-cookie");
                if !COOKIES
                    .iter()
                    .all(|cookie| cookies.contains(&(*cookie).to_owned()))
                {
                    found.push(format!("set-cookie {cookies:?}"));
                }
                (!found.is_empty()).then(|| (entry, found.join("; ")))
            }
            Err(failure) => Some((entry, failure)),
        })
        .collect()
}

/// Where the `Content-Type` of a response that a stored file writes comes
/// from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentTypeSource {
    /// A valid media type that the application set, and else the media type
    /// of the name of the file.
    Application,
    /// The media type of the name of the file, the value.
    File(&'static str),
}

/// Where the `Content-Type` of the response to the request of `entry`
/// comes from, when the author of that response is [`Author::File`];
/// `None` for an entry of another author.
fn content_type_source(entry: Entry) -> Option<ContentTypeSource> {
    match entry {
        Entry::PackageAsset => Some(ContentTypeSource::File("text/javascript")),
        Entry::FallbackFile
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticWithoutContent => Some(ContentTypeSource::Application),
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::UnsupportedMode
        | Entry::FallbackShell
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::PackageMiss
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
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
        | Entry::RefusedHandshake
        | Entry::WithoutRequestScope => None,
    }
}

table! {
    /// A request for a stored file, by what selects the response that the
    /// file writes.
    enum Form {
        /// GET.
        Get,
        /// HEAD.
        Head,
        /// GET of the bytes 1 and 2.
        Range,
        /// GET with `If-None-Match: *`, a copy of the client that is
        /// current.
        CurrentCopy,
    }
}

impl Form {
    /// `call` in this form.
    fn of(self, call: Call) -> Call {
        match self {
            Self::Get => call,
            Self::Head => Call {
                method: "HEAD",
                ..call
            },
            Self::Range => call.header("range", "bytes=1-2"),
            Self::CurrentCopy => call.header("if-none-match", "*"),
        }
    }

    /// The status of the response that a file writes to a request in this
    /// form.
    fn status(self) -> u16 {
        match self {
            Self::Get | Self::Head => 200,
            Self::Range => 206,
            Self::CurrentCopy => 304,
        }
    }
}

/// The entries among `entries` whose author is [`Author::File`] and for
/// which the application sets the fields of [`Fields::File`], each with a
/// [`Form`] of its request whose response carries another status than the
/// form names, a line of a field of [`FILE_CONTENT`] with the value
/// [`MARKER`], or a `Content-Type` other than the one of
/// [`content_type_source`]: [`MEDIA_TYPE`] for
/// [`ContentTypeSource::Application`]; each with what was observed. An
/// entry of that author without a [`content_type_source`] is named with a
/// message that the source is to be named for it.
fn stored_fields_not_of_the_file(entries: &[Entry]) -> Vec<(Entry, Form, String)> {
    let mut found = Vec::new();
    for &entry in entries {
        if author(entry) != Author::File || !sets_the_file_fields(entry) {
            continue;
        }
        let Some(source) = content_type_source(entry) else {
            found.push((
                entry,
                Form::Get,
                "content_type_source names no source of Content-Type for this entry of a file"
                    .to_owned(),
            ));
            continue;
        };
        let content_type = match source {
            ContentTypeSource::Application => MEDIA_TYPE,
            ContentTypeSource::File(media_type) => media_type,
        };
        for &form in Form::ALL {
            let call = form.of(request(entry).0).header(SET, Fields::File.value());
            let framing = request(entry).1;
            let observed = exchanged(entry, move |mut peer| async move {
                peer.send(&wire::request(&call, Version::Http11, framing));
                peer.response(&call).await.head
            });
            match observed {
                Ok(head) => {
                    let mut unlike = Vec::new();
                    if head.status != form.status() {
                        unlike.push(format!("status {}, not {}", head.status, form.status()));
                    }
                    if lines(&head, "content-type") != [content_type.to_owned()] {
                        unlike.push(format!(
                            "content-type {:?}, not {content_type:?}",
                            lines(&head, "content-type")
                        ));
                    }
                    for name in FILE_CONTENT {
                        if lines(&head, name).contains(&MARKER.to_owned()) {
                            unlike.push(format!("{name} of the application"));
                        }
                    }
                    if !unlike.is_empty() {
                        found.push((entry, form, unlike.join("; ")));
                    }
                }
                Err(failure) => found.push((entry, form, failure)),
            }
        }
    }
    found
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
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackMalformedRange
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticMalformedRange
        | Entry::StaticError
        | Entry::StaticWithoutContent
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

/// How a request of an entry is made to get a response whose status leaves
/// it without content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Silenced {
    /// The request of each entry whose author is [`Author::Application`]
    /// or [`Author::File`] and whose handler runs [`context`], with the
    /// header [`SET`] that names these fields, each of which sets a status.
    ByTheContext(Fields),
    /// The request of each entry whose author is [`Author::File`], in
    /// [`Form::CurrentCopy`].
    CurrentCopy,
    /// The request of each entry whose [`answer`] is `204`, `205` or `304`.
    ByItsAnswer,
}

/// The status and the framing lines of a response.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    status: u16,
    /// The values of its `content-length` lines.
    content_length: Vec<String>,
    /// The values of its `transfer-encoding` lines.
    transfer_encoding: Vec<String>,
}

/// The entries that `silenced` names, each with what was observed, whose
/// response to the request that `silenced` makes is not `sent`, or after
/// which the request of the entry, sent next on the connection, is not
/// answered with the status that [`answer`] names. Bytes that the server
/// writes after the head of the first response make the read of the second
/// fail.
fn silenced_unlike(silenced: Silenced, sent: Sent) -> Vec<(Entry, String)> {
    let entries = Entry::ALL.iter().copied().filter(|&entry| match silenced {
        Silenced::ByTheContext(_) => {
            matches!(author(entry), Author::Application | Author::File)
                && context_of(entry) == Context::Runs
        }
        Silenced::CurrentCopy => author(entry) == Author::File,
        Silenced::ByItsAnswer => matches!(answer(entry), 204 | 205 | 304),
    });
    entries
        .filter_map(|entry| {
            let (next, framing) = request(entry);
            let first = match silenced {
                Silenced::ByTheContext(fields) => next.clone().header(SET, fields.value()),
                Silenced::CurrentCopy => Form::CurrentCopy.of(next.clone()),
                Silenced::ByItsAnswer => next.clone(),
            };
            let observed = exchanged(entry, move |mut peer| async move {
                let mut bytes = wire::request(&first, Version::Http11, framing);
                bytes.extend(wire::request(&next, Version::Http11, framing));
                peer.send(&bytes);
                let first = peer.response(&first).await.head;
                let next = peer.response(&next).await.head;
                (
                    Sent {
                        status: first.status,
                        content_length: lines(&first, "content-length"),
                        transfer_encoding: lines(&first, "transfer-encoding"),
                    },
                    next.status,
                )
            });
            match observed {
                Ok((of_first, of_next)) if of_first == sent && of_next == answer(entry) => None,
                Ok((of_first, of_next)) => Some((
                    entry,
                    format!(
                        "{of_first:?}, then {of_next}; expected {sent:?}, then {}",
                        answer(entry)
                    ),
                )),
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

/// Where the specifications of this file provoke a refusal of the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provocation {
    /// The request of the entry.
    Wire(Entry),
    /// No entry, for the reason given.
    UnitOnly(&'static str),
}

/// Where the specifications of this file provoke a refusal of `kind`.
fn provoked_by(kind: RefusalKind) -> Provocation {
    match kind {
        RefusalKind::MissingOptions => {
            Provocation::UnitOnly("the applications of the entries register `LeptosOptions`")
        }
        RefusalKind::MissingScope => Provocation::Wire(Entry::WithoutRequestScope),
        RefusalKind::ApplicationPanic => {
            Provocation::UnitOnly("no application code of the entries panics")
        }
        RefusalKind::UnsupportedSsrMode => Provocation::Wire(Entry::UnsupportedMode),
        RefusalKind::InformationalStatus => Provocation::UnitOnly(
            "the contexts of the entries set an informational status only for a request \
             that names it in the header x-set-fields",
        ),
        RefusalKind::NotFound => Provocation::Wire(Entry::PackageMiss),
        RefusalKind::NotAcceptable => Provocation::Wire(Entry::FallbackRefusedCoding),
        RefusalKind::PreconditionFailed => Provocation::Wire(Entry::FallbackFailedPrecondition),
        RefusalKind::RangeNotSatisfiable => Provocation::Wire(Entry::FallbackUnsatisfiableRange),
        RefusalKind::MalformedRequest => Provocation::Wire(Entry::FallbackMalformedRange),
        RefusalKind::Unreadable => Provocation::UnitOnly(
            "the metadata of the files of the entries and second handles to them read",
        ),
        RefusalKind::UnknownServerFn => Provocation::Wire(Entry::CatchAllWithoutFunction),
        RefusalKind::MethodNotAllowed => Provocation::Wire(Entry::CatchAllWrongMethod),
        RefusalKind::PayloadTooLarge => Provocation::Wire(Entry::DeclaredTooLarge),
        RefusalKind::Handshake => Provocation::Wire(Entry::RefusedHandshake),
        RefusalKind::Capacity => Provocation::UnitOnly(
            "the static routes of the entries generate under no limit of static generation",
        ),
        RefusalKind::StaticUnavailable => Provocation::UnitOnly(
            "the static pages of the entries render and their stored pages read",
        ),
    }
}

/// The refusals whose entry in [`provoked_by`] is not one whose author is
/// [`Author::Adapter`] and whose [`answer`] is the status of the sample of
/// the refusal, each with that entry.
fn provocations_answered_otherwise() -> Vec<(RefusalKind, Entry)> {
    let request = ntex::web::test::TestRequest::default().to_http_request();
    RefusalKind::ALL
        .iter()
        .filter_map(|&kind| match provoked_by(kind) {
            Provocation::Wire(entry) => {
                let status = kind.sample().response(&request).status().as_u16();
                (author(entry) != Author::Adapter || answer(entry) != status)
                    .then_some((kind, entry))
            }
            Provocation::UnitOnly(_) => None,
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
    expect(refusals_with_fields_of_the_application(Entry::ALL)) as the_refusals_after_the_context_of_the_application {
        to keep_their_status_and_leave_out_its_content_and_selection_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(entries_sending_protocol_fields_of_the_application(Entry::ALL)) as the_entries_running_the_context_of_the_application {
        to send_its_application_field_and_none_of_its_protocol_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(refusals_with_file_fields_of_the_application(Entry::ALL)) as the_refusals_after_the_file_fields_of_the_application {
        to keep_their_status_and_leave_out_its_content_and_selection_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(stored_fields_not_of_the_file(Entry::ALL)) as the_responses_of_a_stored_file_after_the_file_fields_of_the_application {
        to stored_fields_come_from_the_file { equal(Vec::<(Entry, Form, String)>::new()) }
    }
    expect(head_with(Entry::FallbackShell, fields).map(|head| head.status)) as the_shell_of_the_file_fallback {
        when its_context_sets_200 {
            let fields = Fields::Success;
            to answers_404 { equal(Ok(404)) }
        }
        when its_context_leaves_no_status {
            let fields = Fields::NoStatus;
            to answers_404 { equal(Ok(404)) }
        }
        when its_context_sets_another_status {
            let fields = Fields::Classes;
            to answers_with_that_status { equal(Ok(202)) }
        }
    }
    expect(silenced_unlike(silenced, sent)) as the_responses_whose_status_leaves_them_without_content {
        let sent = Sent { status: 204, content_length: vec![], transfer_encoding: vec![] };

        when the_application_sets_204 {
            let silenced = Silenced::ByTheContext(Fields::NoContent);
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, String)>::new()) }
        }
        when the_application_sets_304 {
            let silenced = Silenced::ByTheContext(Fields::NotModified);
            let sent = Sent { status: 304, content_length: vec![], transfer_encoding: vec![] };
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, String)>::new()) }
        }
        when the_application_sets_205 {
            let silenced = Silenced::ByTheContext(Fields::ResetContent);
            let sent = Sent { status: 205, content_length: vec!["0".to_owned()], transfer_encoding: vec![] };
            to carry_empty_content { equal(Vec::<(Entry, String)>::new()) }
        }
        when the_application_sets_an_informational_status {
            let silenced = Silenced::ByTheContext(Fields::EarlyHints);
            let sent = Sent { status: 500, content_length: vec!["0".to_owned()], transfer_encoding: vec![] };
            to are_answered_with_an_empty_500 { equal(Vec::<(Entry, String)>::new()) }
        }
        when the_copy_of_the_client_of_a_file_is_current {
            let silenced = Silenced::CurrentCopy;
            let sent = Sent { status: 304, content_length: vec![], transfer_encoding: vec![] };
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, String)>::new()) }
        }
        when the_render_of_a_static_page_set_204 {
            let silenced = Silenced::ByItsAnswer;
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, String)>::new()) }
        }
    }
    expect(provocations_answered_otherwise()) as the_entries_provoking_the_refusals {
        to are_answered_by_the_adapter_with_the_status_of_the_refusal { equal(Vec::<(RefusalKind, Entry)>::new()) }
    }
}
