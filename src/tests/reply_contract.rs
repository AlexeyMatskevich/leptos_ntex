//! What a client sees of the answers of the adapter, over the entries that
//! [`Entry`] lists.
//!
//! Each entry is served on a System of its own, on a thread of its own:
//! by the HTTP/1 service of ntex over `support::wire::MemoryPeer`, whose
//! responses are read with `MemoryPeer::response`, or by its HTTP/2 service
//! over `support::h2::H2Peer`.

use super::*;
use crate::entry::RefusalKind;
use leptos_router::Method;
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{App, HttpResponse, ServiceConfig},
};
use server_fn::{ServerFn, error::ServerFnError};
use std::{
    future::Future,
    panic::{self, AssertUnwindSafe},
};
use support::{
    gate::{Gate, gate},
    h2::{H2Peer, Streamed},
    http::{Call, Head},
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
        /// `file_and_error_handler` for a file and a `Range` with a
        /// character outside ASCII.
        FallbackRangeOutsideAscii,
        /// `site_pkg_dir_service` for a file of the package directory.
        PackageAsset,
        /// `site_pkg_dir_service` for a path without a file.
        PackageMiss,
        /// `site_pkg_dir_service` for a file of the package directory, by a
        /// method that its route does not take.
        PackageUnlistedMethod,
        /// A static route whose page was generated at startup.
        StaticHit,
        /// A static route whose page, generated at startup, sets the fields
        /// of [`Fields::File`].
        StaticHitWithFields,
        /// That route, for a request whose precondition its page fails.
        StaticFailedPrecondition,
        /// That route, for a range that its page cannot satisfy.
        StaticUnsatisfiableRange,
        /// That route, for a `Range` with a character outside ASCII.
        StaticRangeOutsideAscii,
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
        /// `render_app_to_stream` on GET, on a System built without
        /// `RequestRuntime`.
        RenderedWithoutRequestRuntime,
    }
}

/// The methods for which an entry is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Methods {
    /// The answer of the entry is defined for a request of GET and for a
    /// request of HEAD.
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
    /// The answer of the entry is a refusal of a resource of the adapter by
    /// the method of the request, so the entry is defined for each method
    /// that no route of the resource takes.
    NotTakenByTheResource,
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
        | Entry::RenderedWithoutRequestRuntime => Methods::GetAndHead,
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii => Methods::Only("GET"),
        Entry::CatchAllWithoutFunction | Entry::CatchAllWrongMethod => Methods::NotTakenByAFunction,
        Entry::PackageUnlistedMethod => Methods::NotTakenByTheResource,
    }
}

/// The runtime of the System that serves an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    /// `RequestRuntime` around the default runtime of ntex.
    Scoped,
    /// The default runtime of ntex alone, without `RequestRuntime`.
    Plain,
}

/// The runtime of the System that serves `entry`.
fn stand(entry: Entry) -> Stand {
    match entry {
        Entry::RenderedWithoutRequestRuntime => Stand::Plain,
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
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
        | Entry::RenderedWithoutRequestRuntime => (Call::get("/"), Framing::ContentLength),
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
        Entry::FallbackRangeOutsideAscii => (
            Call::get("/hello.txt").header("range", RANGE_OUTSIDE_ASCII),
            Framing::ContentLength,
        ),
        Entry::PackageAsset => (Call::get("/pkg/app.js"), Framing::ContentLength),
        Entry::PackageMiss => (Call::get("/pkg/missing.js"), Framing::ContentLength),
        Entry::PackageUnlistedMethod => (Call::post("/pkg/app.js"), Framing::ContentLength),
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
        Entry::StaticRangeOutsideAscii => (
            Call::get("/fields").header("range", RANGE_OUTSIDE_ASCII),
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

/// The bytes of `call` on the wire, by [`wire::request`]; a call without a
/// `host` line is given `host: example.test` in HTTP/1.1, which requires the
/// line, and stays without it in HTTP/1.0.
fn on_the_wire(call: &Call, version: Version, framing: Framing) -> Vec<u8> {
    let named = call
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"));
    if named || version == Version::Http10 {
        return wire::request(call, version, framing);
    }
    let call = call.clone().header("host", "example.test");
    wire::request(&call, version, framing)
}

/// A `Range` with a character outside ASCII: `bytes=1-2` and a no-break
/// space in UTF-8.
const RANGE_OUTSIDE_ASCII: &[u8] = b"bytes=1-2\xc2\xa0";

/// The status with which the handler of `entry` answers its request.
fn answer(entry: Entry) -> u16 {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::RenderedWithoutRequestRuntime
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
        Entry::CatchAllWithoutFunction | Entry::RefusedHandshake => 400,
        Entry::FallbackShell | Entry::PackageMiss | Entry::StaticSpelling => 404,
        Entry::CatchAllWrongMethod | Entry::PackageUnlistedMethod => 405,
        Entry::FallbackRefusedCoding => 406,
        Entry::StaticError => 410,
        Entry::FallbackFailedPrecondition | Entry::StaticFailedPrecondition => 412,
        Entry::FallbackUnsatisfiableRange
        | Entry::FallbackRangeOutsideAscii
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii => 416,
        Entry::DeclaredTooLarge | Entry::ReadTooLarge => 413,
        Entry::UnsupportedMode | Entry::FunctionError => 500,
    }
}

/// The `Content-Type` of the answer of the handler of `entry` to its
/// request.
fn answered_content_type(entry: Entry) -> Option<&'static str> {
    match entry {
        Entry::RenderedOutOfOrder
        | Entry::RenderedInOrder
        | Entry::RenderedAsync
        | Entry::RenderedForPost
        | Entry::FallbackShell
        | Entry::StaticHit
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
        | Entry::RenderedWithoutRequestRuntime => Some("text/html; charset=utf-8"),
        Entry::FallbackFile | Entry::FunctionError => Some("text/plain"),
        Entry::PackageAsset => Some("text/javascript"),
        Entry::StaticHitWithFields => Some("text/x-app"),
        Entry::FunctionResult | Entry::FunctionFormRedirect | Entry::FunctionAtItsPath => {
            Some("application/json")
        }
        Entry::FunctionStream => Some("application/octet-stream"),
        Entry::DeclaredTooLarge | Entry::ReadTooLarge => Some("text/plain; charset=utf-8"),
        Entry::UnsupportedMode
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
        | Entry::StaticSpelling
        | Entry::FunctionMiddleware
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::RefusedHandshake => None,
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

/// The chunks of the streamed body with which the middleware of
/// [`FramedByItsMiddleware`] answers.
const OWN_FRAMING_CHUNKS: [&str; 2] = ["framed ", "by its end"];

/// The answer of the middleware of [`FramedByItsMiddleware`]: a streamed
/// body of [`OWN_FRAMING_CHUNKS`], with the lines `transfer-encoding:
/// chunked` and `content-length: 3` of its own.
fn answer_with_own_framing() -> MwRes {
    MwRes::from(
        HttpResponse::Ok()
            .header("transfer-encoding", "chunked")
            .header("content-length", "3")
            .streaming(futures::stream::iter(OWN_FRAMING_CHUNKS.map(|chunk| {
                Ok::<_, std::convert::Infallible>(ntex::util::Bytes::from_static(chunk.as_bytes()))
            }))),
    )
}

/// The chunks of the streamed body with which the middleware of
/// [`UnchunkedByItsMiddleware`] answers.
const UNCHUNKED_CHUNKS: [&str; 2] = ["sized by ", "its middleware"];

/// The answer of the middleware of [`UnchunkedByItsMiddleware`]: a streamed
/// body of [`UNCHUNKED_CHUNKS`] on a head with chunked coding turned off and
/// a `content-length` line of the length of those chunks.
fn answer_without_chunks() -> MwRes {
    let length: usize = UNCHUNKED_CHUNKS.iter().map(|chunk| chunk.len()).sum();
    MwRes::from(
        HttpResponse::Ok()
            .no_chunking()
            .header("content-length", length.to_string())
            .streaming(futures::stream::iter(UNCHUNKED_CHUNKS.map(|chunk| {
                Ok::<_, std::convert::Infallible>(ntex::util::Bytes::from_static(chunk.as_bytes()))
            }))),
    )
}

#[server(
    name = UnchunkedByItsMiddleware,
    prefix = "/api",
    endpoint = "unchunked_by_its_middleware",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(answer_without_chunks))]
async fn unchunked_by_its_middleware() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

/// The chunks of the streamed body with which the middleware of
/// [`SwitchedByItsMiddleware`] answers.
const SWITCHED_CHUNKS: [&str; 2] = ["switched ", "by its middleware"];

/// The answer of the middleware of [`SwitchedByItsMiddleware`]: `101` with
/// a streamed body of [`SWITCHED_CHUNKS`] on a head with chunked coding
/// turned off.
fn answer_switching_without_chunks() -> MwRes {
    MwRes::from(
        HttpResponse::builder(ntex::http::StatusCode::SWITCHING_PROTOCOLS)
            .no_chunking()
            .streaming(futures::stream::iter(SWITCHED_CHUNKS.map(|chunk| {
                Ok::<_, std::convert::Infallible>(ntex::util::Bytes::from_static(chunk.as_bytes()))
            }))),
    )
}

#[server(
    name = SwitchedByItsMiddleware,
    prefix = "/api",
    endpoint = "switched_by_its_middleware",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(answer_switching_without_chunks))]
async fn switched_by_its_middleware() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

#[server(
    name = FramedByItsMiddleware,
    prefix = "/api",
    endpoint = "framed_by_its_middleware",
    server = crate::NtexServerFnBackend
)]
#[middleware(ShortCircuitLayer(answer_with_own_framing))]
async fn framed_by_its_middleware() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

/// What a [`BodyLayer`] of the application does with the body of each
/// response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    /// Wraps the body in [`Suffixed`] and turns chunked coding back on, as
    /// the `Compress` middleware of ntex 4.8 does with a body that it
    /// encodes.
    Reencoding,
    /// Wraps the body in [`Suffixed`].
    Appending,
    /// Reads the body to its end before it returns the response, and puts
    /// the bytes it read in its place.
    Buffering,
    /// Moves the body of `ResponseBody::Body` to `ResponseBody::Other` and
    /// the body of `ResponseBody::Other` to `ResponseBody::Body`.
    Swapping,
    /// Wraps the body in [`SizeKept`], as the `Logger` middleware of ntex
    /// 4.8 wraps it.
    Wrapping,
    /// Leaves the body as it is.
    Leaving,
}

/// A body that yields the chunks of `body` and has its size.
struct SizeKept {
    body: ntex::http::body::ResponseBody<ntex::http::body::Body>,
}

impl ntex::http::body::MessageBody for SizeKept {
    fn size(&self) -> ntex::http::body::BodySize {
        self.body.size()
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        self.body.poll_next_chunk(cx)
    }
}

/// The bytes that [`Suffixed`] writes after the end of the body it wraps.
const LAYER_SUFFIX: &str = " and the end of the layer";

/// A body that yields the chunks of `body` and then [`LAYER_SUFFIX`], and
/// does not poll `body` after its end.
struct Suffixed {
    body: ntex::http::body::ResponseBody<ntex::http::body::Body>,
    suffix: Option<ntex::util::Bytes>,
}

impl ntex::http::body::MessageBody for Suffixed {
    fn size(&self) -> ntex::http::body::BodySize {
        ntex::http::body::BodySize::Stream
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        if self.suffix.is_none() {
            return std::task::Poll::Ready(None);
        }
        match self.body.poll_next_chunk(cx) {
            std::task::Poll::Ready(None) => std::task::Poll::Ready(self.suffix.take().map(Ok)),
            polled => polled,
        }
    }
}

/// A middleware of the application that does what its [`Layer`] says with
/// the body of each response.
struct BodyLayer(Layer);

impl<S, St> ntex::service::Middleware<S, St> for BodyLayer {
    type Service = BodyLayerService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        BodyLayerService {
            service,
            layer: self.0,
        }
    }
}

/// The service of [`BodyLayer`].
struct BodyLayerService<S> {
    service: S,
    layer: Layer,
}

impl<S, St, In> ntex::service::Service<St, ntex::web::WebRequest<In>> for BodyLayerService<S>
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
        use ntex::http::body::{Body, MessageBody, ResponseBody};
        let mut response = ctx.call(&self.service, req).await?;
        let suffixed = |body| {
            ResponseBody::Other(Body::from_message(Suffixed {
                body,
                suffix: Some(ntex::util::Bytes::from_static(LAYER_SUFFIX.as_bytes())),
            }))
        };
        Ok(match self.layer {
            Layer::Reencoding => response.map_body(|head, body| {
                head.no_chunking(false);
                suffixed(body)
            }),
            Layer::Appending => response.map_body(|_, body| suffixed(body)),
            Layer::Buffering => {
                let mut body = response.take_body();
                let mut read = Vec::new();
                while let Some(Ok(chunk)) =
                    std::future::poll_fn(|cx| body.poll_next_chunk(cx)).await
                {
                    read.extend_from_slice(&chunk);
                }
                response
                    .map_body(|_, _| ResponseBody::Other(Body::from(ntex::util::Bytes::from(read))))
            }
            Layer::Swapping => response.map_body(|_, body| match body {
                ResponseBody::Body(body) => ResponseBody::Other(body),
                ResponseBody::Other(body) => ResponseBody::Body(body),
            }),
            Layer::Wrapping => response
                .map_body(|_, body| ResponseBody::Other(Body::from_message(SizeKept { body }))),
            Layer::Leaving => response,
        })
    }
}

table! {
    /// The middleware of the application in front of the routes of an
    /// entry, named by what a response meets on its way from the handler to
    /// the `Compress` middleware of ntex.
    enum Stack {
        /// No middleware.
        Bare,
        /// `Compress`, and nothing between it and the handler.
        Compressed,
        /// `Compress`, and a [`BodyLayer`] of [`Layer::Swapping`].
        CompressedSwapped,
        /// `Compress`, and a [`BodyLayer`] of [`Layer::Wrapping`].
        CompressedWrapped,
        /// `Compress`, a [`BodyLayer`] of [`Layer::Wrapping`] and, nearer the
        /// handler, one of [`Layer::Swapping`].
        CompressedWrappedSwapped,
        /// `Compress`, and the `Logger` middleware of ntex.
        CompressedLogged,
        /// `Compress`, `Logger` and, nearer the handler, a [`BodyLayer`] of
        /// [`Layer::Swapping`].
        CompressedLoggedSwapped,
    }
}

/// `call` as it is sent under `stack`: with `accept-encoding: gzip` when
/// `stack` holds `Compress` and `call` has no `accept-encoding` of its own,
/// so that `Compress` negotiates a coding for it.
fn negotiating(stack: Stack, call: Call) -> Call {
    let own = call
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("accept-encoding"));
    if stack == Stack::Bare || own {
        call
    } else {
        call.header("accept-encoding", "gzip")
    }
}

/// Static routes `/about`, whose page renders, `/fields`, whose page sets
/// the fields of [`Fields::File`], `/gone`, whose render sets `410 Gone`,
/// `/empty`, whose render sets `204 No Content`, and `/long`, whose page is
/// longer than [`PARTED_FILE_LENGTH`].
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
                <Route
                    path=path!("/long")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| view! { <p>{"long ".repeat(PARTED_FILE_LENGTH / 4)}</p> }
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
    root: crate::tests::support::root::TempRoot,
    options: LeptosOptions,
    pages: Vec<crate::NtexRouteListing>,
}

async fn site(entry: Entry) -> Site {
    let root = crate::tests::support::root::TempRoot::new("reply_contract");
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
            | Entry::StaticRangeOutsideAscii
            | Entry::StaticWithoutContent
    );
    let pages = if generated
        || matches!(
            entry,
            Entry::StaticMiss | Entry::StaticError | Entry::StaticSpelling
        ) {
        let (pages, generator) = crate::generate_route_list_with_ssg(StaticPages);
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
    Site {
        root,
        options,
        pages,
    }
}

/// Registers on `cfg` the routes through which the request of `entry`
/// reaches its handler. The routes whose builders take a context run
/// [`context`].
fn routes(entry: Entry, site: Site, cfg: &mut ServiceConfig) {
    match entry {
        Entry::RenderedOutOfOrder | Entry::RenderedWithoutRequestRuntime => {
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
                crate::render::unsupported_ssr_mode_route(Method::Get, &SsrMode::Async)
                    .into_route(),
            );
        }
        Entry::FallbackShell
        | Entry::FallbackFile
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackRangeOutsideAscii => {
            cfg.route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(context, |_: LeptosOptions| {
                    view! { <p>"Missing"</p> }
                }),
            );
        }
        Entry::PackageAsset | Entry::PackageMiss | Entry::PackageUnlistedMethod => {
            cfg.service(crate::site_pkg_dir_service(&site.options));
        }
        Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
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
    /// content; `content-language`, a field of selection; `cache-control` and
    /// `expires`, fields of freshness; `x-application` and the two [`COOKIES`], fields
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
/// fields of [`FILE_SELECTION`], fields of selection; `cache-control` and
/// `expires`, fields of freshness; `x-application` and the two [`COOKIES`], fields of
/// the application.
fn set_file_fields(options: &crate::ResponseOptions) {
    let marker = || ntex::http::header::HeaderValue::from_static(MARKER);
    let name = ntex::http::header::HeaderName::from_static;
    options.set_status(StatusCode::OK);
    options.insert_header(
        name("content-type"),
        ntex::http::header::HeaderValue::from_static(MEDIA_TYPE),
    );
    for field in FILE_CONTENT.into_iter().chain(FILE_SELECTION).chain([
        "cache-control",
        "expires",
        "x-application",
    ]) {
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
            options.insert_header(name("expires"), marker());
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::FunctionResult
        | Entry::FunctionStream
        | Entry::FunctionError
        | Entry::FunctionMiddleware
        | Entry::FunctionFormRedirect
        | Entry::FunctionAtItsPath
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake
        | Entry::RenderedWithoutRequestRuntime => Context::Runs,
        // `unsupported_ssr_mode_route`, `site_pkg_dir_service` and the
        // static routes of `register_leptos_routes` take no context; the
        // catch-all answers before it dispatches.
        Entry::UnsupportedMode
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
        | Entry::StaticMiss
        | Entry::StaticError
        | Entry::StaticWithoutContent
        | Entry::StaticSpelling
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge => Context::Skipped,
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
        | Entry::StaticRangeOutsideAscii => true,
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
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
        | Entry::RenderedWithoutRequestRuntime => context_of(entry) == Context::Runs,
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
        | Entry::FunctionAtItsPath
        | Entry::RenderedWithoutRequestRuntime => Author::Application,
        Entry::FallbackFile
        | Entry::PackageAsset
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticWithoutContent => Author::File,
        Entry::UnsupportedMode
        | Entry::FallbackRefusedCoding
        | Entry::FallbackFailedPrecondition
        | Entry::FallbackUnsatisfiableRange
        | Entry::FallbackRangeOutsideAscii
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticSpelling
        | Entry::CatchAllWithoutFunction
        | Entry::CatchAllWrongMethod
        | Entry::DeclaredTooLarge
        | Entry::ReadTooLarge
        | Entry::RefusedHandshake => Author::Adapter,
    }
}

/// The head of the response to the request of `entry` with the header
/// [`SET`] that names `fields`, read on the wire.
fn head_with(entry: Entry, fields: Fields) -> Result<Head, String> {
    let (call, framing) = request(entry);
    let call = call.header(SET, fields.value());
    exchanged(entry, move |mut peer| async move {
        peer.send(&on_the_wire(&call, Version::Http11, framing));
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii => true,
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
        | Entry::PackageUnlistedMethod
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
        | Entry::RenderedWithoutRequestRuntime => false,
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
    Entry::FallbackRangeOutsideAscii,
    Entry::ReadTooLarge,
    Entry::RefusedHandshake,
];

/// The entries among `entries` whose author is [`Author::Adapter`] and
/// whose handler runs [`context`], other than those for which
/// [`refuses_a_range`] holds, and whose response to a request for
/// [`Fields::Classes`] carries a status other than [`answer`] names, a
/// field of content, of selection or of freshness that the context set, a
/// `cache-control` other than `no-store` alone, or lacks a field of the
/// application that the context set; each with what was observed. When those entries, with those for which
/// [`refuses_a_range`] holds, and [`NAMED_REFUSALS`] differ in an entry,
/// whatever their order, the entries in which they differ, each with a
/// message that the rustdoc is to be revised for it.
///
/// [`Fields::Classes`] sets the status `202`, from which the evaluation of a
/// file reads no range, so an entry whose handler runs [`context`] and for
/// which [`refuses_a_range`] holds is not a refusal under it;
/// [`refusals_with_file_fields_of_the_application`], whose fields set `200`,
/// holds the rule for those entries.
fn refusals_with_fields_of_the_application(entries: &[Entry]) -> Vec<(Entry, String)> {
    let refusals = entries
        .iter()
        .copied()
        .filter(|&entry| author(entry) == Author::Adapter && context_of(entry) == Context::Runs)
        .collect::<Vec<_>>();
    let unnamed = entries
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
        .collect::<Vec<_>>();
    if !unnamed.is_empty() {
        return unnamed;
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
                if lines(&head, "cache-control") != ["no-store"] {
                    found.push(format!(
                        "cache-control {:?}, not no-store",
                        lines(&head, "cache-control")
                    ));
                }
                if !lines(&head, "expires").is_empty() {
                    found.push("expires of the application".to_owned());
                }
                if !lines(&head, "x-application").contains(&MARKER.to_owned()) {
                    found.push("no x-application of the application".to_owned());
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
/// [`FILE_CONTENT`] or of [`FILE_SELECTION`] with the value [`MARKER`], an
/// `expires`, a `cache-control` other than `no-store` alone, or lacks the
/// `x-application` or a cookie that the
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
                if lines(&head, "cache-control") != ["no-store"] {
                    found.push(format!(
                        "cache-control {:?}, not no-store",
                        lines(&head, "cache-control")
                    ));
                }
                if !lines(&head, "expires").is_empty() {
                    found.push("expires of the application".to_owned());
                }
                if !lines(&head, "x-application").contains(&MARKER.to_owned()) {
                    found.push("no x-application of the application".to_owned());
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

/// The entries among `entries` whose response to a request without the
/// header [`SET`] carries lines of `cache-control` other than: `no-store`
/// alone, for an entry whose author is [`Author::Adapter`]; [`MARKER`]
/// alone, the value that [`set_file_fields`] sets, for an entry of another
/// author for which [`sets_the_file_fields`] holds and whose handler does
/// not run [`context`], so that its page sets the fields whatever the
/// request names; and none, for an entry of another author otherwise; each
/// with what was observed.
fn cache_control_unlike_its_author(entries: &[Entry]) -> Vec<(Entry, String)> {
    entries
        .iter()
        .copied()
        .filter_map(|entry| {
            let (call, framing) = request(entry);
            let observed = exchanged(entry, move |mut peer| async move {
                peer.send(&on_the_wire(&call, Version::Http11, framing));
                peer.response(&call).await.head
            });
            match observed {
                Ok(head) => {
                    let expected: &[&str] = match author(entry) {
                        Author::Adapter => &["no-store"],
                        Author::Application | Author::File
                            if sets_the_file_fields(entry)
                                && context_of(entry) == Context::Skipped =>
                        {
                            &[MARKER]
                        }
                        Author::Application | Author::File => &[],
                    };
                    let found = lines(&head, "cache-control");
                    (found != expected).then(|| (entry, format!("cache-control {found:?}")))
                }
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

/// Where the `Content-Type` of a response that a stored file writes comes
/// from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContentTypeSource {
    /// The valid media type that the application sets, [`MEDIA_TYPE`]. The
    /// section "Header fields" of the rustdoc of `ResponseOptions` gives the
    /// rule.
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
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
        | Entry::RenderedWithoutRequestRuntime => None,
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
                peer.send(&on_the_wire(&call, Version::Http11, framing));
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
/// no route takes; with a base `App`, a base configuration, routes
/// registered before those of the entry and a payload limit, those added
/// to that `App` in place of [`LIMIT`].
macro_rules! application {
    ($entry:expr, $site:expr) => {
        application!(
            App::new(),
            ntex::web::WebAppConfig::new(),
            |_: &mut ServiceConfig| {},
            $entry,
            $site,
            LIMIT
        )
    };
    ($app:expr, $config:expr, $before:expr, $entry:expr, $site:expr, $limit:expr) => {{
        let entry: Entry = $entry;
        let site: Site = $site;
        let before = $before;
        $app.with_config(
            $config
                .set_value(site.options.clone())
                .set_value(crate::LeptosServerFnConfig::new().with_payload_limit($limit)),
        )
        .configure(move |cfg| {
            before(cfg);
            routes(entry, site, cfg)
        })
        .default_service(ntex::web::to(|| async {
            HttpResponse::builder(StatusCode::MISDIRECTED_REQUEST).build()
        }))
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
    run_on(stand(entry), make)
}

/// [`on_stand`] with the runtime of `stand`.
fn run_on<T, F>(stand: Stand, make: impl FnOnce() -> F + Send + 'static) -> Result<T, String>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    panic::catch_unwind(AssertUnwindSafe(|| match stand {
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

/// A peer of the HTTP/1 service of ntex that serves the application of
/// `entry` over `site` with the middleware of `stack`.
///
/// ntex 4.8 passes a request through the middleware of an `App` in the
/// order in which they were added and a response in the reverse order, so
/// `Compress`, added first, sees the response last.
async fn served_in(stack: Stack, entry: Entry, site: Site) -> MemoryPeer {
    use ntex::web::middleware::{Compress, Logger};
    let layered = |outer, inner| {
        App::new()
            .middleware(Compress::default())
            .middleware(BodyLayer(outer))
            .middleware(BodyLayer(inner))
    };
    let logged = |inner| {
        App::new()
            .middleware(Compress::default())
            .middleware(Logger::default())
            .middleware(BodyLayer(inner))
    };
    let config = ntex::web::WebAppConfig::new;
    let before = |_: &mut ServiceConfig| {};
    match stack {
        Stack::Bare => MemoryPeer::serve(application!(entry, site)).await,
        Stack::Compressed => {
            let app = layered(Layer::Leaving, Layer::Leaving);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
        Stack::CompressedSwapped => {
            let app = layered(Layer::Leaving, Layer::Swapping);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
        Stack::CompressedWrapped => {
            let app = layered(Layer::Wrapping, Layer::Leaving);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
        Stack::CompressedWrappedSwapped => {
            let app = layered(Layer::Wrapping, Layer::Swapping);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
        Stack::CompressedLogged => {
            let app = logged(Layer::Leaving);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
        Stack::CompressedLoggedSwapped => {
            let app = logged(Layer::Swapping);
            MemoryPeer::serve(application!(app, config(), before, entry, site, LIMIT)).await
        }
    }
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
    exchanged_in(Stack::Bare, entry, exchange)
}

/// [`exchanged`] with the application of `entry` under the middleware of
/// `stack`, as [`served_in`] serves it.
fn exchanged_in<T, F>(
    stack: Stack,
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
        let peer = served_in(stack, entry, site).await;
        let outcome = exchange(peer).await;
        drop(root);
        outcome
    })
}

/// [`exchanged`] with the application of `entry` under [`BodyLayer`] of
/// `layer`.
fn exchanged_under<T, F>(
    entry: Entry,
    layer: Layer,
    exchange: impl FnOnce(MemoryPeer) -> F + Send + 'static,
) -> Result<T, String>
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let peer = MemoryPeer::serve(application!(
            App::new().middleware(BodyLayer(layer)),
            ntex::web::WebAppConfig::new(),
            |_: &mut ServiceConfig| {},
            entry,
            site,
            LIMIT
        ))
        .await;
        let outcome = exchange(peer).await;
        drop(root);
        outcome
    })
}

/// What tells the author of an answer from the others: its status, whether
/// it carries `Cache-Control: no-store`, and its `Content-Type`.
fn authored(head: &Head) -> (u16, bool, Option<String>) {
    (
        head.status,
        head.field("cache-control").as_deref() == Some("no-store"),
        head.field("content-type"),
    )
}

/// The entries among `entries` whose request, sent over `protocol`, is
/// answered with another status than [`answer`] names, whose answer carries
/// `Cache-Control: no-store` other than for [`Author::Adapter`], or whose
/// answer has another `Content-Type` than [`answered_content_type`] names,
/// each with what was observed. Over HTTP/2 an entry whose request has a `connection` line is
/// not sent, as HTTP/2 does not carry that field (RFC 9113 §8.2.2).
fn misanswered(entries: &[Entry], protocol: Protocol) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter_map(|&entry| {
            let (call, framing) = request(entry);
            let observed = match protocol {
                Protocol::Http11 => exchanged(entry, move |mut peer| async move {
                    peer.send(&on_the_wire(&call, Version::Http11, framing));
                    authored(&peer.response(&call).await.head)
                }),
                Protocol::Http2 => {
                    if call
                        .headers
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case("connection"))
                    {
                        return None;
                    }
                    let call = over_http_2(call, framing);
                    on_stand(entry, move || async move {
                        let site = site(entry).await;
                        let root = site.root.clone();
                        let peer = H2Peer::connector(application!(entry, site))();
                        let head = peer.response(&call).await.head;
                        drop(root);
                        authored(&head)
                    })
                }
            };
            let expected = (
                answer(entry),
                author(entry) == Author::Adapter,
                answered_content_type(entry).map(str::to_owned),
            );
            match observed {
                Ok(answered) if answered == expected => None,
                Ok(answered) => Some((entry, format!("answered {answered:?}, not {expected:?}"))),
                Err(failure) => Some((entry, failure)),
            }
        })
        .collect()
}

/// `call` as HTTP/2 carries a request of `framing`: with
/// [`Framing::ContentLength`] and a body, a `content-length` line of the
/// length of its chunks together; otherwise no line. Each chunk is a DATA
/// frame.
fn over_http_2(call: Call, framing: Framing) -> Call {
    let length: usize = call.body.iter().map(Vec::len).sum();
    match framing {
        Framing::ContentLength if !call.body.is_empty() => {
            call.header("content-length", length.to_string())
        }
        Framing::ContentLength | Framing::Chunked => call,
    }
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
/// the head of the response to GET of the same target: the name of each
/// part, with what differs as text.
///
/// HEAD repeats the status, the lines of [`REPEATED`] and the framing of
/// GET.
fn unrepeated(get: &Head, head: &Head) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    if head.status != get.status {
        found.push((
            "status",
            format!("status {} for HEAD, {} for GET", head.status, get.status),
        ));
    }
    for name in REPEATED {
        if head.values(name) != get.values(name) {
            found.push((
                name,
                format!(
                    "{name} {:?} for HEAD, {:?} for GET",
                    texts(&head.values(name)),
                    texts(&get.values(name)),
                ),
            ));
        }
    }
    match (delimited(get), delimited(head)) {
        (Ok(of_get), Ok(of_head)) => {
            if of_head != of_get {
                found.push((
                    "framing",
                    format!("framing {of_head:?} for HEAD, {of_get:?} for GET"),
                ));
            }
        }
        (Err(outside), _) | (_, Err(outside)) => found.push(("framing", outside)),
    }
    found
}

/// How [`paired`] sends HEAD and GET of an entry, so that the site answers
/// each in the state that the entry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pairing {
    /// HEAD and then GET on one connection: the answer to HEAD leaves the
    /// state of the site as it was.
    OneConnection,
    /// HEAD and GET on two connections, as two cache misses of a static
    /// page that one generation serves: the render of the work that one of
    /// them starts returns once the other joined that work. The answer to a
    /// cache miss publishes the page, so a second request on one connection
    /// would read a published page.
    MissesOfOneGeneration,
    /// HEAD and GET on two connections, as two cache misses of a static
    /// page that two generations serve: HEAD, which missed the page before
    /// GET published it, asks for its render once the response to GET was
    /// read.
    MissesOfTwoGenerations,
}

/// The [`Pairing`] of `entry`.
fn pairing(entry: Entry) -> Pairing {
    match entry {
        Entry::StaticMiss => Pairing::MissesOfOneGeneration,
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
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
        | Entry::RenderedWithoutRequestRuntime => Pairing::OneConnection,
    }
}

/// The protocol over which [`paired`] sends HEAD and GET, and over which
/// [`misanswered`] sends the request of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    /// HTTP/1.1, to the HTTP/1 service of ntex over [`MemoryPeer`].
    Http11,
    /// HTTP/2, to the HTTP/2 service of ntex over [`H2Peer`].
    Http2,
}

/// The middleware of the application in front of the routes of an entry
/// that [`paired`] serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Front {
    /// No middleware.
    Bare,
    /// A [`BodyLayer`] of the [`Layer`].
    Body(Layer),
    /// [`PollCounting`].
    CountingPolls,
}

/// For each response that [`PollCounting`] saw, in the order in which the
/// routes returned them, the method of its request and the polls of its
/// body so far.
type Polls =
    std::rc::Rc<std::cell::RefCell<Vec<(ntex::http::Method, std::rc::Rc<std::cell::Cell<usize>>)>>>;

/// A middleware of the application that wraps the body of each response in
/// [`Counted`] and records it in its [`Polls`].
struct PollCounting(Polls);

/// A body that yields the chunks of `body`, has its size, and counts the
/// calls of its `poll_next_chunk` in `polls`.
struct Counted {
    body: ntex::http::body::ResponseBody<ntex::http::body::Body>,
    polls: std::rc::Rc<std::cell::Cell<usize>>,
}

impl ntex::http::body::MessageBody for Counted {
    fn size(&self) -> ntex::http::body::BodySize {
        self.body.size()
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        self.polls.set(self.polls.get() + 1);
        self.body.poll_next_chunk(cx)
    }
}

impl<S, St> ntex::service::Middleware<S, St> for PollCounting {
    type Service = PollCountingService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        PollCountingService {
            service,
            polls: std::rc::Rc::clone(&self.0),
        }
    }
}

/// The service of [`PollCounting`].
struct PollCountingService<S> {
    service: S,
    polls: Polls,
}

impl<S, St, In> ntex::service::Service<St, ntex::web::WebRequest<In>> for PollCountingService<S>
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
        use ntex::http::body::{Body, ResponseBody};
        let method = req.method().clone();
        let response = ctx.call(&self.service, req).await?;
        let polls = std::rc::Rc::new(std::cell::Cell::new(0));
        self.polls
            .borrow_mut()
            .push((method, std::rc::Rc::clone(&polls)));
        Ok(response
            .map_body(|_, body| ResponseBody::Other(Body::from_message(Counted { body, polls }))))
    }
}

/// What [`paired`] observed of the responses to HEAD and to GET of the
/// target of an entry.
struct Paired {
    of_get: Head,
    /// The number of bytes of the body of the response to GET.
    get_body: usize,
    of_head: Head,
    /// What the response to HEAD carried after its head, as text.
    after_head: Vec<String>,
    /// The [`Polls`] of [`Front::CountingPolls`], with each method as
    /// text, once both responses were read; empty behind another front.
    polls: Vec<(String, usize)>,
}

/// What a client observes of the responses to HEAD and to GET of the target
/// of `entry`, sent over `protocol` as `pairing` says to the application of
/// `entry` behind `front`, as [`on_stand`] runs a future.
fn paired(
    entry: Entry,
    pairing: Pairing,
    protocol: Protocol,
    front: Front,
) -> Result<Paired, String> {
    let (get, framing) = request(entry);
    let head = Call {
        method: "HEAD",
        ..get.clone()
    };
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let site_root =
            crate::checkpoint::Key::path(std::path::Path::new(&*site.options.site_root));
        let polls = Polls::default();
        let pair = Pair {
            protocol,
            pairing,
            site_root,
            get: &get,
            head: &head,
            framing,
        };
        let mut observed = match front {
            Front::Bare => pair.exchange(application!(entry, site)).await,
            Front::Body(layer) => {
                let app = App::new().middleware(BodyLayer(layer));
                pair.exchange(application!(
                    app,
                    ntex::web::WebAppConfig::new(),
                    |_: &mut ServiceConfig| {},
                    entry,
                    site,
                    LIMIT
                ))
                .await
            }
            Front::CountingPolls => {
                let app = App::new().middleware(PollCounting(std::rc::Rc::clone(&polls)));
                pair.exchange(application!(
                    app,
                    ntex::web::WebAppConfig::new(),
                    |_: &mut ServiceConfig| {},
                    entry,
                    site,
                    LIMIT
                ))
                .await
            }
        };
        observed.polls = polls
            .borrow()
            .iter()
            .map(|(method, count)| (method.to_string(), count.get()))
            .collect();
        drop(root);
        observed
    })
}

/// HEAD and GET of one target, as [`paired`] sends them.
struct Pair<'a> {
    protocol: Protocol,
    pairing: Pairing,
    /// The key of the places of the library that order the cache misses of
    /// the site.
    site_root: crate::checkpoint::Key,
    get: &'a Call,
    head: &'a Call,
    /// The framing of the requests over HTTP/1.1.
    framing: Framing,
}

impl Pair<'_> {
    /// Arms the order of [`Pairing::MissesOfOneGeneration`]: the two cache
    /// misses meet, and the render of the work that the first admitted
    /// caller started returns once the second caller was admitted.
    fn one_generation(&self) -> [crate::checkpoint::Armed; 4] {
        use crate::checkpoint::{AsyncAction, AsyncStep, arm_async};
        let (joined, render) = gate();
        [
            arm_async(
                AsyncStep::CacheMissed,
                self.site_root.clone(),
                AsyncAction::Meet(2),
            ),
            arm_async(
                AsyncStep::RenderReturned,
                self.site_root.clone(),
                AsyncAction::Hold(render),
            ),
            arm_async(
                AsyncStep::Admitted,
                self.site_root.clone(),
                AsyncAction::Run(Box::new(|| {})),
            ),
            arm_async(
                AsyncStep::Admitted,
                self.site_root.clone(),
                AsyncAction::Run(Box::new(move || joined.open())),
            ),
        ]
    }

    /// Arms the order of [`Pairing::MissesOfTwoGenerations`]: the first and
    /// the second cache miss each wait at the gate that comes with it.
    fn two_generations(&self) -> ([crate::checkpoint::Armed; 2], Gate, Gate) {
        use crate::checkpoint::{AsyncAction, AsyncStep, arm_async};
        let (first, first_pass) = gate();
        let (second, second_pass) = gate();
        let armed = [first_pass, second_pass].map(|pass| {
            arm_async(
                AsyncStep::CacheMissed,
                self.site_root.clone(),
                AsyncAction::Hold(pass),
            )
        });
        (armed, first, second)
    }

    /// Serves `app` with the service of ntex for the protocol, sends HEAD and
    /// GET, and reads both responses.
    ///
    /// On one connection over HTTP/1.1 the response to GET is read from the
    /// bytes that follow the head of the response to HEAD, so bytes after
    /// that head make the read of the second response fail; on two
    /// connections the bytes that the server writes after that head while
    /// the runtime settles are what followed it. Over HTTP/2 what followed
    /// the head is the DATA of the stream of HEAD, and a stream that its
    /// head did not end.
    async fn exchange<U, S>(&self, app: U) -> Paired
    where
        U: ntex::service::IntoServiceFactory<S, (), ntex::http::Request>,
        S: ntex::service::ServiceFactory<(), ntex::http::Request> + 'static,
        S::Error: ntex::http::ResponseError + 'static,
        S::InitError: ntex::error::IntoFailure,
        S::Res: Into<ntex::http::Response>,
    {
        let length = |body: wire::Body| match body {
            wire::Body::Complete(bytes) => bytes.len(),
            wire::Body::Forbidden => 0,
        };
        let written = |bytes: Vec<u8>| {
            (!bytes.is_empty())
                .then(|| {
                    format!(
                        "bytes after the head of the response to HEAD: {:?}",
                        String::from_utf8_lossy(&bytes)
                    )
                })
                .into_iter()
                .collect()
        };
        let streamed = |of_head: &Streamed| {
            let mut found = Vec::new();
            if !of_head.ended_by_its_head {
                found.push("the head of the response to HEAD did not end its stream".to_owned());
            }
            if !of_head.data.is_empty() {
                found.push(format!(
                    "DATA after the head of the response to HEAD: {:?}",
                    String::from_utf8_lossy(&of_head.data)
                ));
            }
            found
        };
        let (of_get, get_body, of_head, after_head) = match (self.protocol, self.pairing) {
            (Protocol::Http11, Pairing::OneConnection) => {
                let mut peer = MemoryPeer::connector(ntex::SharedCfg::default(), app)();
                let mut bytes = on_the_wire(self.head, Version::Http11, self.framing);
                bytes.extend(on_the_wire(self.get, Version::Http11, self.framing));
                peer.send(&bytes);
                let of_head = peer.response(self.head).await.head;
                let of_get = peer.response(self.get).await;
                (of_get.head, length(of_get.body), of_head, Vec::new())
            }
            (Protocol::Http11, Pairing::MissesOfOneGeneration) => {
                let _order = self.one_generation();
                let connect = MemoryPeer::connector(ntex::SharedCfg::default(), app);
                let (mut for_head, mut for_get) = (connect(), connect());
                for_head.send(&on_the_wire(self.head, Version::Http11, self.framing));
                for_get.send(&on_the_wire(self.get, Version::Http11, self.framing));
                let of_head = for_head.response(self.head).await.head;
                let after_head = for_head.written_while_settling().await;
                let of_get = for_get.response(self.get).await;
                (
                    of_get.head,
                    length(of_get.body),
                    of_head,
                    written(after_head),
                )
            }
            (Protocol::Http11, Pairing::MissesOfTwoGenerations) => {
                let (_order, mut get_missed, mut head_missed) = self.two_generations();
                let connect = MemoryPeer::connector(ntex::SharedCfg::default(), app);
                let (mut for_head, mut for_get) = (connect(), connect());
                for_get.send(&on_the_wire(self.get, Version::Http11, self.framing));
                get_missed.reached("the cache miss of GET").await;
                for_head.send(&on_the_wire(self.head, Version::Http11, self.framing));
                head_missed.reached("the cache miss of HEAD").await;
                get_missed.open();
                let of_get = for_get.response(self.get).await;
                head_missed.open();
                let of_head = for_head.response(self.head).await.head;
                let after_head = for_head.written_while_settling().await;
                (
                    of_get.head,
                    length(of_get.body),
                    of_head,
                    written(after_head),
                )
            }
            (Protocol::Http2, Pairing::OneConnection) => {
                let peer = H2Peer::connector(app)();
                let of_head = peer.response(self.head).await;
                let of_get = peer.response(self.get).await;
                let after_head = streamed(&of_head);
                (of_get.head, of_get.data.len(), of_head.head, after_head)
            }
            (Protocol::Http2, Pairing::MissesOfOneGeneration) => {
                let _order = self.one_generation();
                let connect = H2Peer::connector(app);
                let (for_head, for_get) = (connect(), connect());
                let (of_head, of_get) =
                    futures::join!(for_head.response(self.head), for_get.response(self.get));
                let after_head = streamed(&of_head);
                (of_get.head, of_get.data.len(), of_head.head, after_head)
            }
            (Protocol::Http2, Pairing::MissesOfTwoGenerations) => {
                use futures::channel::oneshot;
                let (_order, mut get_missed, mut head_missed) = self.two_generations();
                let connect = H2Peer::connector(app);
                let (for_head, for_get) = (connect(), connect());
                let (send_head, head_due) = oneshot::channel::<()>();
                let (get_read, after_get) = oneshot::channel::<()>();
                let order = async move {
                    get_missed.reached("the cache miss of GET").await;
                    let _ = send_head.send(());
                    head_missed.reached("the cache miss of HEAD").await;
                    get_missed.open();
                    let _ = after_get.await;
                    head_missed.open();
                };
                let get = async {
                    let of_get = for_get.response(self.get).await;
                    let _ = get_read.send(());
                    of_get
                };
                let head = async {
                    let _ = head_due.await;
                    for_head.response(self.head).await
                };
                let ((), of_get, of_head) = futures::join!(order, get, head);
                let after_head = streamed(&of_head);
                (of_get.head, of_get.data.len(), of_head.head, after_head)
            }
        };
        Paired {
            of_get,
            get_body,
            of_head,
            after_head,
            polls: Vec::new(),
        }
    }
}

/// The entries among `entries` whose method is [`Methods::GetAndHead`] and
/// whose response to HEAD does not repeat the response to GET, sent over
/// `protocol` with the application behind a [`BodyLayer`] of `layer` when
/// there is one, each with what differs.
fn heads_unlike_get(
    entries: &[Entry],
    protocol: Protocol,
    layer: Option<Layer>,
) -> Vec<(Entry, String)> {
    let front = layer.map_or(Front::Bare, Front::Body);
    entries
        .iter()
        .filter(|&&entry| method(entry) == Methods::GetAndHead)
        .filter_map(
            |&entry| match paired(entry, pairing(entry), protocol, front) {
                Ok(paired) => {
                    let mut found = unrepeated(&paired.of_get, &paired.of_head)
                        .into_iter()
                        .map(|(_, text)| text)
                        .collect::<Vec<_>>();
                    found.extend(paired.after_head);
                    (!found.is_empty()).then(|| (entry, found.join("; ")))
                }
                Err(failure) => Some((entry, failure)),
            },
        )
        .collect()
}

/// The names of what the response to HEAD of [`Entry::StaticMiss`] does
/// not repeat of the response to GET, as [`unrepeated`] names them, and
/// `"after the head"` for what followed its head, when the two cache misses
/// are sent over `protocol` as [`Pairing::MissesOfTwoGenerations`] says,
/// with the application behind a [`BodyLayer`] of `layer` when there is one.
fn unrepeated_across_two_generations(
    protocol: Protocol,
    layer: Option<Layer>,
) -> Result<Vec<&'static str>, String> {
    let front = layer.map_or(Front::Bare, Front::Body);
    let paired = paired(
        Entry::StaticMiss,
        Pairing::MissesOfTwoGenerations,
        protocol,
        front,
    )?;
    let mut found = unrepeated(&paired.of_get, &paired.of_head)
        .into_iter()
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
    found.extend(paired.after_head.iter().map(|_| "after the head"));
    Ok(found)
}

/// The entries among `entries` whose method is [`Methods::GetAndHead`] and
/// for which [`PollCounting`] in front of their routes, over `protocol`,
/// saw other than one response to HEAD whose body was not polled and one
/// response to GET whose body was polled when it carried bytes, each with
/// what it saw.
fn head_bodies_polled(entries: &[Entry], protocol: Protocol) -> Vec<(Entry, String)> {
    entries
        .iter()
        .filter(|&&entry| method(entry) == Methods::GetAndHead)
        .filter_map(
            |&entry| match paired(entry, pairing(entry), protocol, Front::CountingPolls) {
                Ok(paired) => {
                    let of = |method: &str| -> Vec<usize> {
                        paired
                            .polls
                            .iter()
                            .filter(|(of, _)| of == method)
                            .map(|&(_, polls)| polls)
                            .collect()
                    };
                    let mut found = Vec::new();
                    let head = of("HEAD");
                    if head != [0] {
                        found.push(format!(
                            "polls of the bodies of the responses to HEAD: {head:?}"
                        ));
                    }
                    let get = of("GET");
                    match get.as_slice() {
                        [polls] if *polls > 0 || paired.get_body == 0 => {}
                        _ => found.push(format!(
                            "polls of the bodies of the responses to GET, of {} bytes: {get:?}",
                            paired.get_body
                        )),
                    }
                    (!found.is_empty()).then(|| (entry, found.join("; ")))
                }
                Err(failure) => Some((entry, failure)),
            },
        )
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

/// The status, the framing lines and the content coding of a response.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sent {
    status: u16,
    /// The values of its `content-length` lines.
    content_length: Vec<String>,
    /// The values of its `transfer-encoding` lines.
    transfer_encoding: Vec<String>,
    /// The values of its `content-encoding` lines.
    content_encoding: Vec<String>,
}

/// The [`Sent`] of `head`.
fn sent_of(head: &Head) -> Sent {
    Sent {
        status: head.status,
        content_length: lines(head, "content-length"),
        transfer_encoding: lines(head, "transfer-encoding"),
        content_encoding: lines(head, "content-encoding"),
    }
}

/// Each entry that `silenced` names, with the method and the version of the
/// request that `silenced` makes, the [`Stack`] that served it and what was
/// observed, whose response to that request is not `sent`, or after which
/// the request of the entry, sent next on the connection over HTTP/1.1, is
/// not answered with the status that [`answer`] names. Bytes that the server
/// writes after the head of the first response make the read of the second
/// fail.
///
/// The request that `silenced` makes is sent with each method for which the
/// entry is defined: its own, and HEAD when [`method`] gives
/// [`Methods::GetAndHead`]; over each version: HTTP/1.1, and HTTP/1.0 with
/// `connection: keep-alive` when [`http_10`] gives [`Http10::Sent`]; and to
/// the application under each [`Stack`], as [`negotiating`] sends it. Each
/// of these requests goes on a connection of its own.
fn silenced_unlike(
    silenced: Silenced,
    sent: Sent,
) -> Vec<(Entry, &'static str, Version, Stack, String)> {
    let entries = Entry::ALL.iter().copied().filter(|&entry| match silenced {
        Silenced::ByTheContext(_) => {
            matches!(author(entry), Author::Application | Author::File)
                && context_of(entry) == Context::Runs
        }
        Silenced::CurrentCopy => author(entry) == Author::File,
        Silenced::ByItsAnswer => matches!(answer(entry), 204 | 205 | 304),
    });
    let cells = entries.flat_map(|entry| {
        let own = request(entry).0.method;
        let head = (method(entry) == Methods::GetAndHead).then_some("HEAD");
        let http_10 = (http_10(entry) == Http10::Sent).then_some(Version::Http10);
        std::iter::once(own)
            .chain(head)
            .flat_map(move |first_method| {
                std::iter::once(Version::Http11)
                    .chain(http_10)
                    .flat_map(move |version| {
                        Stack::ALL
                            .iter()
                            .map(move |&stack| (entry, first_method, version, stack))
                    })
            })
    });
    cells
        .filter_map(|(entry, first_method, version, stack)| {
            let (next, framing) = request(entry);
            let base = match version {
                Version::Http11 => next.clone(),
                Version::Http10 => request_over_http_10(entry)
                    .0
                    .header("connection", "keep-alive"),
            };
            let first = negotiating(
                stack,
                Call {
                    method: first_method,
                    ..match silenced {
                        Silenced::ByTheContext(fields) => base.header(SET, fields.value()),
                        Silenced::CurrentCopy => Form::CurrentCopy.of(base),
                        Silenced::ByItsAnswer => base,
                    }
                },
            );
            let observed = exchanged_in(stack, entry, move |mut peer| async move {
                let mut bytes = on_the_wire(&first, version, framing);
                bytes.extend(on_the_wire(&next, Version::Http11, framing));
                peer.send(&bytes);
                let first = peer.response(&first).await.head;
                let next = peer.response(&next).await.head;
                (sent_of(&first), next.status)
            });
            let unlike = match observed {
                Ok((of_first, of_next)) if of_first == sent && of_next == answer(entry) => None,
                Ok((of_first, of_next)) => Some(format!(
                    "{of_first:?}, then {of_next}; expected {sent:?}, then {}",
                    answer(entry)
                )),
                Err(failure) => Some(failure),
            };
            unlike.map(|what| (entry, first_method, version, stack, what))
        })
        .collect()
}

/// The entries whose response to their request, sent over HTTP/1.1 to the
/// application without middleware, has `content-length: 0`; and each of
/// them with a [`Stack`] that holds `Compress` and what was observed, whose
/// response to that request, sent as [`negotiating`] sends it, is not the
/// [`Sent`] of the response without middleware. An entry whose response
/// cannot be read is named in the second part with [`Stack::Bare`].
fn empty_answers_unlike_under_compress() -> (Vec<Entry>, Vec<(Entry, Stack, String)>) {
    let sent_under = |stack: Stack, entry: Entry| {
        let (call, framing) = request(entry);
        let call = negotiating(stack, call);
        exchanged_in(stack, entry, move |mut peer| async move {
            peer.send(&on_the_wire(&call, Version::Http11, framing));
            sent_of(&peer.response(&call).await.head)
        })
    };
    let mut empty = Vec::new();
    let mut unlike = Vec::new();
    for &entry in Entry::ALL {
        let bare = match sent_under(Stack::Bare, entry) {
            Ok(bare) => bare,
            Err(failure) => {
                unlike.push((entry, Stack::Bare, failure));
                continue;
            }
        };
        if bare.content_length != ["0"] {
            continue;
        }
        empty.push(entry);
        for &stack in Stack::ALL {
            if stack == Stack::Bare {
                continue;
            }
            match sent_under(stack, entry) {
                Ok(sent) if sent == bare => {}
                Ok(sent) => unlike.push((entry, stack, format!("{sent:?}, not {bare:?}"))),
                Err(failure) => unlike.push((entry, stack, failure)),
            }
        }
    }
    (empty, unlike)
}

/// Each [`Stack`] that holds `Compress` under which the response to `GET /`
/// of [`Entry::RenderedOutOfOrder`], a streamed page, with
/// `accept-encoding: gzip` lacks `content-encoding: gzip` or a `vary` that
/// names `accept-encoding`, with what was observed.
fn stacks_not_encoding_a_page() -> Vec<(Stack, String)> {
    let entry = Entry::RenderedOutOfOrder;
    Stack::ALL
        .iter()
        .copied()
        .filter(|&stack| stack != Stack::Bare)
        .filter_map(|stack| {
            let (call, framing) = request(entry);
            let call = negotiating(stack, call);
            let observed = exchanged_in(stack, entry, move |mut peer| async move {
                peer.send(&on_the_wire(&call, Version::Http11, framing));
                let head = peer.response(&call).await.head;
                (lines(&head, "content-encoding"), lines(&head, "vary"))
            });
            match observed {
                Ok((coding, vary))
                    if coding == ["gzip"]
                        && vary.iter().any(|value| {
                            value
                                .split(',')
                                .any(|name| name.trim().eq_ignore_ascii_case("accept-encoding"))
                        }) =>
                {
                    None
                }
                Ok((coding, vary)) => {
                    Some((stack, format!("content-encoding {coding:?}, vary {vary:?}")))
                }
                Err(failure) => Some((stack, failure)),
            }
        })
        .collect()
}

table! {
    /// A file of which a request asks a part with `Range`, by the handler
    /// that serves it.
    enum PartOf {
        /// A file of the site, by `file_and_error_handler`.
        SiteFile,
        /// A file of the site with a precompressed `.br` sibling, by
        /// `file_and_error_handler`.
        SiteFileWithSibling,
        /// A file of the package directory, by `site_pkg_dir_service`.
        PackageFile,
        /// A file of the package directory with a precompressed `.br`
        /// sibling, by `site_pkg_dir_service`.
        PackageFileWithSibling,
        /// The page of the static route `/long`, generated at startup.
        StaticPage,
    }
}

/// The lengths of the parts that a request asks, from the second byte: one
/// below the 1 KiB from which the `Compress` middleware of ntex 4.8 encodes a
/// body of a known length, and that length itself.
const PART_LENGTHS: [usize; 2] = [2, 1024];

/// The length of each file that [`PartOf::files`] gives the site.
const PARTED_FILE_LENGTH: usize = 1100;

/// `PARTED_FILE_LENGTH` letters from `first` on, in a cycle of 26.
fn letters(first: u8) -> Vec<u8> {
    (0..PARTED_FILE_LENGTH)
        .map(|at| first + (at % 26) as u8)
        .collect()
}

impl PartOf {
    /// The entry whose application serves the file.
    fn entry(self) -> Entry {
        match self {
            Self::SiteFile | Self::SiteFileWithSibling => Entry::FallbackFile,
            Self::PackageFile | Self::PackageFileWithSibling => Entry::PackageAsset,
            Self::StaticPage => Entry::StaticHit,
        }
    }

    /// The target of the request for the file.
    fn path(self) -> &'static str {
        match self {
            Self::SiteFile => "/parted.txt",
            Self::SiteFileWithSibling => "/coded.txt",
            Self::PackageFile => "/pkg/parted.js",
            Self::PackageFileWithSibling => "/pkg/coded.js",
            Self::StaticPage => "/long",
        }
    }

    /// The files that the site is given for the file, by their names below
    /// the site root: the file in lower case letters, and its sibling in
    /// upper case letters.
    fn files(self) -> Vec<(&'static str, Vec<u8>)> {
        match self {
            Self::SiteFile => vec![("parted.txt", letters(b'a'))],
            Self::SiteFileWithSibling => vec![
                ("coded.txt", letters(b'a')),
                ("coded.txt.br", letters(b'A')),
            ],
            Self::PackageFile => vec![("pkg/parted.js", letters(b'a'))],
            Self::PackageFileWithSibling => vec![
                ("pkg/coded.js", letters(b'a')),
                ("pkg/coded.js.br", letters(b'A')),
            ],
            Self::StaticPage => Vec::new(),
        }
    }

    /// The `accept-encoding` of the request: one that takes the sibling where
    /// there is one, and `gzip`, which `Compress` would negotiate.
    fn accept_encoding(self) -> &'static str {
        match self {
            Self::SiteFileWithSibling | Self::PackageFileWithSibling => "br, gzip",
            Self::SiteFile | Self::PackageFile | Self::StaticPage => "gzip",
        }
    }

    /// The file whose bytes the response sends a part of, by its name below
    /// the site root; the `content-encoding` of the response; and bytes that
    /// this file holds: all of them for a file of [`PartOf::files`], and the
    /// text of the route for the page.
    fn stored(self) -> (&'static str, Option<&'static str>, Vec<u8>) {
        match self {
            Self::SiteFile => ("parted.txt", None, letters(b'a')),
            Self::SiteFileWithSibling => ("coded.txt.br", Some("br"), letters(b'A')),
            Self::PackageFile => ("pkg/parted.js", None, letters(b'a')),
            Self::PackageFileWithSibling => ("pkg/coded.js.br", Some("br"), letters(b'A')),
            Self::StaticPage => (
                "long.html",
                None,
                "long ".repeat(PARTED_FILE_LENGTH / 4).into_bytes(),
            ),
        }
    }
}

table! {
    /// How a client asks to keep or close the connection that carries a
    /// request, and what it sends after that request.
    enum Asked {
        /// HTTP/1.0 with `connection: keep-alive`, followed by the same
        /// request without it.
        Http10KeepAlive,
        /// HTTP/1.0 without a `connection` line, followed by nothing.
        Http10Plain,
        /// HTTP/1.1 without a `connection` line, followed by the same request
        /// with `connection: close`.
        Http11Plain,
        /// HTTP/1.1 with `connection: close`, followed by nothing.
        Http11Close,
    }
}

impl Asked {
    /// The bytes of `call` asked in this way and of what follows it.
    fn requests(self, call: Call) -> Vec<u8> {
        let (version, sent) = match self {
            Self::Http10KeepAlive => (
                Version::Http10,
                vec![call.clone().header("connection", "keep-alive"), call],
            ),
            Self::Http10Plain => (Version::Http10, vec![call]),
            Self::Http11Plain => (
                Version::Http11,
                vec![call.clone(), call.header("connection", "close")],
            ),
            Self::Http11Close => (Version::Http11, vec![call.header("connection", "close")]),
        };
        sent.iter()
            .flat_map(|call| on_the_wire(call, version, Framing::ContentLength))
            .collect()
    }

    /// The `connection` lines due on the response, as the HTTP/1 encoder of
    /// ntex 4.8 writes them, and whether the request after it is answered.
    fn due(self) -> (&'static [&'static str], bool) {
        match self {
            Self::Http10KeepAlive => (&["keep-alive"], true),
            Self::Http10Plain | Self::Http11Close => (&["close"], false),
            Self::Http11Plain => (&[], true),
        }
    }
}

/// A request for the part of a file that starts at its second byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    of: PartOf,
    length: usize,
    asked: Asked,
}

/// What a client reads of the response to a [`Part`], by [`read_of`], with
/// the fields that [`ReadOverHttp1`] does not hold, and the bytes of the file
/// of [`PartOf::stored`] on disk.
struct PartRead {
    read: ReadOverHttp1,
    content_range: Vec<String>,
    content_encoding: Vec<String>,
    whole: Vec<u8>,
}

/// What a client reads of the response to `part`, a GET with
/// `accept-encoding` of [`PartOf::accept_encoding`], asked as its [`Asked`]
/// says on a connection of its own to the application of its entry under the
/// middleware of `stack`; the file of [`PartOf::stored`] is read from disk
/// before the application starts.
fn read_of_a_part(stack: Stack, part: Part) -> Result<PartRead, String> {
    let entry = part.of.entry();
    on_stand(entry, move || async move {
        let site = site(entry).await;
        for (name, bytes) in part.of.files() {
            std::fs::write(site.root.join(name), bytes).expect("the site takes a file");
        }
        let (name, _, _) = part.of.stored();
        let whole = std::fs::read(site.root.join(name))
            .map_err(|error| format!("the site holds no {name}: {error}"))?;
        let root = site.root.clone();
        let mut peer = served_in(stack, entry, site).await;
        let call = Call::get(part.of.path())
            .header("accept-encoding", part.of.accept_encoding())
            .header("range", format!("bytes=1-{}", part.length));
        peer.send(&part.asked.requests(call));
        let ended = peer.read_to_end().await;
        let fields = |name: &str| {
            ended
                .head
                .as_ref()
                .map(|head| lines(head, name))
                .unwrap_or_default()
        };
        let content_range = fields("content-range");
        let content_encoding = fields("content-encoding");
        let read = read_of(ended, false);
        drop(root);
        read.map(|read| PartRead {
            read,
            content_range,
            content_encoding,
            whole,
        })
    })?
}

/// The parts of a file that [`parts_sent_otherwise`] asks for.
#[derive(Debug, PartialEq)]
struct PartsSent {
    /// The number of parts asked.
    asked: usize,
    /// The parts sent otherwise, each with what differs.
    sent_otherwise: Vec<(Part, String)>,
}

/// The number of [`Part`]s asked, each [`PartOf`] with each of
/// [`PART_LENGTHS`] in each way of [`Asked`], and those whose response under
/// the middleware of `stack`, read by [`read_of_a_part`], is not this, each
/// with what differs: `206`; one `content-length` line, the length of the
/// part; no `transfer-encoding` line; a `content-range` of the part and of
/// the length of the file on disk; the `content-encoding` of
/// [`PartOf::stored`]; the bytes of the part of the file on disk as its body;
/// and the `connection` lines and the answer to the next request of
/// [`Asked::due`]. The file on disk holds the bytes of [`PartOf::stored`].
fn parts_sent_otherwise(stack: Stack) -> PartsSent {
    let mut count = 0;
    let mut otherwise = Vec::new();
    for &of in PartOf::ALL {
        for length in PART_LENGTHS {
            for &asked in Asked::ALL {
                let part = Part { of, length, asked };
                count += 1;
                let sent = match read_of_a_part(stack, part) {
                    Ok(sent) => sent,
                    Err(failure) => {
                        otherwise.push((part, failure));
                        continue;
                    }
                };
                let read = &sent.read;
                let (name, coding, held) = of.stored();
                let mut found = Vec::new();
                if !sent.whole.windows(held.len()).any(|run| run == held) {
                    found.push(format!(
                        "{name} on disk {:?} without {:?}",
                        String::from_utf8_lossy(&sent.whole),
                        String::from_utf8_lossy(&held)
                    ));
                }
                if read.status != 206 {
                    found.push(format!("status {}", read.status));
                }
                if read.content_length != [length.to_string()] {
                    found.push(format!("content-length {:?}", read.content_length));
                }
                if !read.transfer_encoding.is_empty() {
                    found.push(format!("transfer-encoding {:?}", read.transfer_encoding));
                }
                let range = format!("bytes 1-{length}/{}", sent.whole.len());
                if sent.content_range != [range.clone()] {
                    found.push(format!(
                        "content-range {:?} where {range:?} is due",
                        sent.content_range
                    ));
                }
                if sent.content_encoding != Vec::from_iter(coding) {
                    found.push(format!("content-encoding {:?}", sent.content_encoding));
                }
                match sent.whole.get(1..=length) {
                    Some(due) if read.body.as_bytes() == due => {}
                    due => found.push(format!(
                        "a body {:?} where {:?} is due",
                        read.body,
                        due.map(String::from_utf8_lossy)
                    )),
                }
                let (connection, next_answered) = asked.due();
                if read.connection != connection {
                    found.push(format!(
                        "connection {:?} where {connection:?} is due",
                        read.connection
                    ));
                }
                if read.next_answered != next_answered {
                    found.push(format!(
                        "a status line after the body: {}",
                        read.next_answered
                    ));
                }
                if !found.is_empty() {
                    otherwise.push((part, found.join("; ")));
                }
            }
        }
    }
    PartsSent {
        asked: count,
        sent_otherwise: otherwise,
    }
}

/// Whether the request of an entry is sent over HTTP/1.0 to the leaves of
/// HTTP/1.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Http10 {
    /// It is, and its answer does not depend on the version.
    Sent,
    /// It is not, for the reason given.
    NotSent(&'static str),
}

/// Whether the request of `entry` is sent over HTTP/1.0 to the leaves of
/// HTTP/1.0.
fn http_10(entry: Entry) -> Http10 {
    match entry {
        Entry::ReadTooLarge => Http10::NotSent("its body is chunked, which HTTP/1.0 does not have"),
        Entry::RefusedHandshake => Http10::NotSent(
            "a WebSocket handshake requires HTTP/1.1 (RFC 6455, section 4.1), so its answer depends on the version",
        ),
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
        | Entry::FallbackRangeOutsideAscii
        | Entry::PackageAsset
        | Entry::PackageMiss
        | Entry::PackageUnlistedMethod
        | Entry::StaticHit
        | Entry::StaticHitWithFields
        | Entry::StaticFailedPrecondition
        | Entry::StaticUnsatisfiableRange
        | Entry::StaticRangeOutsideAscii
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
        | Entry::RenderedWithoutRequestRuntime => Http10::Sent,
    }
}

/// How a client of HTTP/1.0 sends a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Http10Form {
    /// As it is, without a `connection` line.
    Plain,
    /// With `connection: keep-alive`.
    KeepAlive,
    /// With the method HEAD.
    Head,
    /// With the method HEAD and `connection: keep-alive`.
    HeadKeepAlive,
}

impl Http10Form {
    /// `call` in this form.
    fn of(self, call: Call) -> Call {
        match self {
            Self::Plain => call,
            Self::KeepAlive => call.header("connection", "keep-alive"),
            Self::Head => Call {
                method: "HEAD",
                ..call
            },
            Self::HeadKeepAlive => Self::Head.of(call).header("connection", "keep-alive"),
        }
    }

    /// Whether the client sends a next request after the request in this form.
    fn keeps_the_connection(self) -> bool {
        matches!(self, Self::KeepAlive | Self::HeadKeepAlive)
    }

    /// Whether the request in this form has the method HEAD.
    fn is_head(self) -> bool {
        matches!(self, Self::Head | Self::HeadKeepAlive)
    }
}

/// What a client of HTTP/1.0 or HTTP/1.1 reads of the response to a
/// request, from the bytes that the connection carried to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadOverHttp1 {
    status: u16,
    /// The values of its `transfer-encoding` lines.
    transfer_encoding: Vec<String>,
    /// The values of its `content-length` lines.
    content_length: Vec<String>,
    /// The values of its `connection` lines.
    connection: Vec<String>,
    /// By the [`wire::Delimiter`] of the response: nothing for
    /// `ForbiddenByTheStatus`; every byte after the head for
    /// `ForbiddenByTheMethod` and `Close`; the bytes after the head up to the
    /// length for `Length`; the chunks joined for `Chunked`.
    body: String,
    /// Whether a status line follows the body: the request sent after it on
    /// the connection was answered.
    next_answered: bool,
}

/// What a client of HTTP/1.0 reads of the response to `call` in `form`, sent
/// with `framing` to the application of `entry` and, when `form` keeps the
/// connection, followed on the connection by `call` as it is, by [`read_of`].
/// A client that does not ask to keep the connection sends nothing after its
/// request.
fn read_over_http_10(
    entry: Entry,
    form: Http10Form,
    call: Call,
    framing: Framing,
) -> Result<ReadOverHttp1, String> {
    exchanged(entry, move |peer| read_from(peer, form, call, framing))?
}

/// Sends `call` in `form` with `framing` over HTTP/1.0 to `peer` and, when
/// `form` keeps the connection, `call` as it is after it, and reads the
/// connection to its end with [`read_of`].
async fn read_from(
    mut peer: MemoryPeer,
    form: Http10Form,
    call: Call,
    framing: Framing,
) -> Result<ReadOverHttp1, String> {
    let mut bytes = on_the_wire(&form.of(call.clone()), Version::Http10, framing);
    if form.keeps_the_connection() {
        bytes.extend(on_the_wire(&call, Version::Http10, framing));
    }
    peer.send(&bytes);
    read_of(peer.read_to_end().await, form.is_head())
}

/// What a client reads of the response that `ended` carried first, to a
/// request with the method HEAD when `head_only`, as [`ReadOverHttp1`]
/// says.
///
/// The area of this reading: a connection that carries a response head
/// whose body [`wire::delimiter`] reads, and whose chunked body ends; `Err`
/// names another connection, so that the leaf fails and the area is
/// revisited.
fn read_of(ended: wire::Ended, head_only: bool) -> Result<ReadOverHttp1, String> {
    let Some(head) = ended.head else {
        return Err("the reading over HTTP/1 reads connections that carry a response; revisit it for a connection that carried none".to_owned());
    };
    let after_head = ended.after_head.as_slice();
    // `wire::delimiter` reads a method other than HEAD as it reads GET.
    let method = if head_only { "HEAD" } else { "GET" };
    let delimiter = wire::delimiter(&head, method).map_err(|what| {
        format!(
            "the reading over HTTP/1 reads the bodies that wire::delimiter reads; revisit it for {what}: content-length {:?}, transfer-encoding {:?}",
            lines(&head, "content-length"),
            lines(&head, "transfer-encoding")
        )
    })?;
    let dechunked;
    let (body, rest) = match delimiter {
        wire::Delimiter::ForbiddenByTheStatus => (&[][..], after_head),
        wire::Delimiter::ForbiddenByTheMethod | wire::Delimiter::Close => (after_head, &[][..]),
        wire::Delimiter::Length(length) => after_head.split_at(length.min(after_head.len())),
        wire::Delimiter::Chunked => {
            let Some((body, taken)) = wire::dechunked(after_head, after_head) else {
                return Err(format!(
                    "the reading over HTTP/1 reads chunked bodies that end; revisit it for a connection that ended inside one: {:?}",
                    String::from_utf8_lossy(after_head)
                ));
            };
            dechunked = body;
            (dechunked.as_slice(), &after_head[taken..])
        }
    };
    Ok(ReadOverHttp1 {
        status: head.status,
        transfer_encoding: lines(&head, "transfer-encoding"),
        content_length: lines(&head, "content-length"),
        connection: lines(&head, "connection"),
        body: String::from_utf8_lossy(body).into_owned(),
        next_answered: wire::status_lines(rest) > 0,
    })
}

/// The request of `entry` as a client of HTTP/1.0 sends it: a POST
/// without a body carries `content-length: 0`, which HTTP/1.0 requires of
/// a POST (RFC 1945, section 8.3).
fn request_over_http_10(entry: Entry) -> (Call, Framing) {
    let (call, framing) = request(entry);
    if call.method == "POST" && call.body.is_empty() {
        (call.body([""]), framing)
    } else {
        (call, framing)
    }
}

/// The body of the response to `call`, sent with `framing` to the
/// application of `entry` over HTTP/1.1, as text: empty when the status
/// forbids a body.
fn body_over_http_11(entry: Entry, call: Call, framing: Framing) -> Result<String, String> {
    exchanged(entry, move |mut peer| async move {
        peer.send(&on_the_wire(&call, Version::Http11, framing));
        match peer.response(&call).await.body {
            wire::Body::Forbidden => String::new(),
            wire::Body::Complete(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        }
    })
}

/// The entries of the leaves of HTTP/1.0: each entry of [`Entry::ALL`] for
/// which [`http_10`] gives [`Http10::Sent`].
fn entries_over_http_10() -> Vec<Entry> {
    Entry::ALL
        .iter()
        .copied()
        .filter(|&entry| http_10(entry) == Http10::Sent)
        .collect()
}

/// The entries among `entries` that, for a form with the method HEAD, have
/// the method [`Methods::GetAndHead`], and whose response to their
/// [`request_over_http_10`] in `form` over HTTP/1.0 is read by
/// [`read_over_http_10`] otherwise than this; each with what differs:
///
/// - It has no `transfer-encoding` line.
/// - For a form other than HEAD, its body has as many bytes as the body of
///   the response to the request over HTTP/1.1. Two renders of a page differ
///   in their nonces, so the bytes themselves are not compared. Without a
///   `content-length` line, the body runs to the end of the connection, so
///   chunk lines or the bytes of another response make it longer.
/// - For HEAD, no byte follows its head, and with `connection: keep-alive`
///   a status line follows its head.
/// - Its `connection` lines are `close` alone when the form does not keep
///   the connection, or when its status allows a body, it has no
///   `content-length` line and the form is not HEAD. Otherwise, for a request
///   without a body, they are `keep-alive` alone, and for a form other than
///   HEAD a status line follows its body. After a request with a body,
///   whether the connection is kept depends on how much of that body was
///   read, which this leaf does not set.
fn misframed_over_http_10(entries: &[Entry], form: Http10Form) -> Vec<(Entry, String)> {
    entries
        .iter()
        .copied()
        .filter(|&entry| !form.is_head() || method(entry) == Methods::GetAndHead)
        .filter_map(|entry| {
            let (call, framing) = request_over_http_10(entry);
            let without_a_body = call.body.iter().all(Vec::is_empty);
            let reference = if form.is_head() {
                Ok(String::new())
            } else {
                body_over_http_11(entry, call.clone(), framing)
            };
            let observed = reference.and_then(|reference| {
                read_over_http_10(entry, form, call, framing).map(|read| (reference, read))
            });
            let (reference, read) = match observed {
                Ok(observed) => observed,
                Err(failure) => return Some((entry, failure)),
            };
            let mut found = Vec::new();
            if !read.transfer_encoding.is_empty() {
                found.push(format!("transfer-encoding {:?}", read.transfer_encoding));
            }
            let by_close = read.content_length.is_empty()
                && !wire::forbids_a_body(read.status)
                && !form.is_head();
            // `read_of` reads every byte after the head of HEAD as its body,
            // unless the status forbids a body.
            let answered_after_the_head = wire::is_status_line(read.body.as_bytes())
                || (read.body.is_empty() && read.next_answered);
            match form {
                Http10Form::Head if !read.body.is_empty() => {
                    found.push(format!("bytes after the head of HEAD, {:?}", read.body));
                }
                Http10Form::HeadKeepAlive if !answered_after_the_head => {
                    found.push(format!(
                        "no status line right after the head of HEAD, but {:?}",
                        read.body
                    ));
                }
                Http10Form::Head | Http10Form::HeadKeepAlive => {}
                Http10Form::Plain | Http10Form::KeepAlive => {
                    if read.body.len() != reference.len() {
                        found.push(format!(
                            "a body of {} bytes, {:?}, where the body over HTTP/1.1 has {}, {reference:?}",
                            read.body.len(),
                            read.body,
                            reference.len()
                        ));
                    }
                }
            }
            let kept = form.keeps_the_connection() && !by_close;
            let connection = if !kept {
                Some(["close".to_owned()])
            } else if without_a_body {
                Some(["keep-alive".to_owned()])
            } else {
                None
            };
            if let Some(connection) = connection
                && read.connection != connection
            {
                found.push(format!(
                    "connection {:?} where {connection:?} is due",
                    read.connection
                ));
            }
            if kept && without_a_body && !form.is_head() && !read.next_answered {
                found.push(format!(
                    "no status line follows the body of a {} with content-length {:?}",
                    read.status, read.content_length
                ));
            }
            (!found.is_empty()).then(|| (entry, found.join("; ")))
        })
        .collect()
}

/// Who returns the response of the middleware of a server function to ntex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReturnedBy {
    /// The handler of the adapter that the application of
    /// [`Entry::FunctionMiddleware`] routes the request to.
    TheAdapter,
    /// [`returns_the_service_response`], a handler of the application.
    AHandlerOfTheApplication,
}

/// A handler of the application that runs the service of the server
/// function of POST at the path of `req` from `get_server_fn_service`,
/// whatever the method of `req`, and returns the response of that service as
/// it is.
async fn returns_the_service_response(
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> HttpResponse {
    let mut service = crate::get_server_fn_service(req.path(), &ntex::http::Method::POST)
        .expect("the function is registered");
    service
        .run(crate::NtexRequest::from((req, payload.into_inner())))
        .await
        .take()
}

/// What a client of HTTP/1.0 reads of the response to the request of
/// [`FramedByItsMiddleware`] with `content-length: 0`, in `form`, when
/// `returned_by` returns it, by [`read_over_http_10`] for the application
/// of [`Entry::FunctionMiddleware`], and else by [`read_from`] for an
/// application whose one route, at the path of that function, is
/// [`returns_the_service_response`].
fn read_of_own_framing_over_http_10(
    form: Http10Form,
    returned_by: ReturnedBy,
) -> Result<ReadOverHttp1, String> {
    let call = Call::post(FramedByItsMiddleware::PATH)
        .header("host", "example.test")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body([""]);
    match returned_by {
        ReturnedBy::TheAdapter => read_over_http_10(
            Entry::FunctionMiddleware,
            form,
            call,
            Framing::ContentLength,
        ),
        ReturnedBy::AHandlerOfTheApplication => {
            on_stand(Entry::FunctionMiddleware, move || async move {
                let peer = MemoryPeer::serve(App::new().route(
                    FramedByItsMiddleware::PATH,
                    ntex::web::post().to(returns_the_service_response),
                ))
                .await;
                read_from(peer, form, call, Framing::ContentLength).await
            })?
        }
    }
}

/// What a client of HTTP/1.1 reads, by [`read_of`], of the response to the
/// request of [`UnchunkedByItsMiddleware`] with `content-length: 0`, which
/// it sends twice on one connection, the second time with `connection:
/// close`, when `returned_by` returns the responses: the application of
/// [`Entry::FunctionMiddleware`], or an application whose one route, at the
/// path of that function, is [`returns_the_service_response`].
fn read_of_unchunked_over_http_11(returned_by: ReturnedBy) -> Result<ReadOverHttp1, String> {
    let call = Call::post(UnchunkedByItsMiddleware::PATH)
        .header("host", "example.test")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body([""]);
    let mut bytes = on_the_wire(&call, Version::Http11, Framing::ContentLength);
    bytes.extend(on_the_wire(
        &call.header("connection", "close"),
        Version::Http11,
        Framing::ContentLength,
    ));
    let read = |mut peer: MemoryPeer| async move {
        peer.send(&bytes);
        read_of(peer.read_to_end().await, false)
    };
    match returned_by {
        ReturnedBy::TheAdapter => exchanged(Entry::FunctionMiddleware, read)?,
        ReturnedBy::AHandlerOfTheApplication => {
            on_stand(Entry::FunctionMiddleware, move || async move {
                let peer = MemoryPeer::serve(App::new().route(
                    UnchunkedByItsMiddleware::PATH,
                    ntex::web::post().to(returns_the_service_response),
                ))
                .await;
                read(peer).await
            })?
        }
    }
}

/// What a client of HTTP/1.1 reads of a response that switches protocols,
/// from the bytes that the connection carried to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SwitchedOverHttp11 {
    status: u16,
    /// The values of its `transfer-encoding` lines.
    transfer_encoding: Vec<String>,
    /// The values of its `content-length` lines.
    content_length: Vec<String>,
    /// Every byte after its head, as text.
    after_head: String,
}

/// What a client of HTTP/1.1 reads of the response to the request of
/// [`SwitchedByItsMiddleware`] that asks to upgrade the connection to
/// `websocket`, without a body, when an application whose one route, at the
/// path of that function, is [`returns_the_service_response`] returns that
/// response.
fn read_of_switched_over_http_11() -> Result<SwitchedOverHttp11, String> {
    let call = Call::post(SwitchedByItsMiddleware::PATH)
        .header("host", "example.test")
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("accept", "application/json");
    let bytes = on_the_wire(&call, Version::Http11, Framing::ContentLength);
    on_stand(Entry::FunctionMiddleware, move || async move {
        let mut peer = MemoryPeer::serve(App::new().route(
            SwitchedByItsMiddleware::PATH,
            ntex::web::post().to(returns_the_service_response),
        ))
        .await;
        peer.send(&bytes);
        let ended = peer.read_to_end().await;
        let Some(head) = ended.head else {
            return Err("the reading of a switch reads connections that carry a response; revisit it for a connection that carried none".to_owned());
        };
        Ok(SwitchedOverHttp11 {
            status: head.status,
            transfer_encoding: lines(&head, "transfer-encoding"),
            content_length: lines(&head, "content-length"),
            after_head: String::from_utf8_lossy(&ended.after_head).into_owned(),
        })
    })?
}

/// The body of the response with which the [`crate::PanicResponse`] of
/// [`read_of_a_finished_service_response`] answers a panic of
/// [`PanicsInItsBody`], which panics with `std::panic::resume_unwind`, so its
/// panic prints nothing.
const PANIC_BODY: &str = "answered a panic";

#[server(
    name = PanicsInItsBody,
    prefix = "/api",
    endpoint = "panics_in_its_body",
    server = crate::NtexServerFnBackend
)]
async fn panics_in_its_body() -> Result<String, ServerFnError> {
    std::panic::resume_unwind(Box::new(
        "the function panics for the leaves of the answer to a panic",
    ))
}

/// The function whose service a handler of the application runs in
/// [`read_of_a_finished_service_response`], by the body of its response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    /// The body of known length of [`EchoName`], called as the request of
    /// [`Entry::FunctionResult`] calls it: `"Hello, Alice"` in JSON, with
    /// the status `200`.
    Sized,
    /// The streamed body of [`StreamedReply`], whose chunks are `first `
    /// and `second`, with the status `200`.
    Streamed,
    /// The answer to the panic of [`PanicsInItsBody`] from a
    /// [`crate::PanicResponse`] that answers the status with the body of
    /// known length [`PANIC_BODY`].
    AnswerToAPanic(u16),
}

/// What a handler of the application does with the response of the service
/// of a server function before it returns that response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish {
    /// Leaves the response as the service returned it.
    AsReturned,
    /// Sets the status and keeps the body.
    KeepsTheBody(u16),
    /// Sets the status `205` and puts `ResponseBody::Other(Body::Empty)` in
    /// place of the body, as the example of the rustdoc of
    /// `get_server_fn_service` does.
    ResetsTheContent,
    /// Sets the status and puts, with `Response::set_body`, `Body::Empty`
    /// in place of the body for `205` and `Body::None` for another status.
    SetsTheBody(u16),
}

/// `response` as `finish` leaves it.
fn finished(finish: Finish, mut response: HttpResponse) -> HttpResponse {
    let status = |status: u16| StatusCode::from_u16(status).expect("a status of the leaves");
    let set_body = |mut response: HttpResponse, code: u16| {
        *response.status_mut() = status(code);
        response.set_body(if code == 205 {
            ntex::http::body::Body::Empty
        } else {
            ntex::http::body::Body::None
        })
    };
    match finish {
        Finish::AsReturned => response,
        Finish::KeepsTheBody(code) => {
            *response.status_mut() = status(code);
            response
        }
        Finish::ResetsTheContent => {
            *response.status_mut() = StatusCode::RESET_CONTENT;
            response.map_body(|_, _| {
                ntex::http::body::ResponseBody::Other(ntex::http::body::Body::Empty)
            })
        }
        Finish::SetsTheBody(code) => set_body(response, code),
    }
}

/// The response of the service of the server function of POST at the path
/// of `req` from `get_server_fn_service`, as `finish` leaves it.
async fn finished_service_response(
    finish: Finish,
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> HttpResponse {
    finished(finish, returns_the_service_response(req, payload).await)
}

/// The text of the response to the request that
/// [`read_up_to_the_next_response`] sends second on a connection.
const NEXT_BODY: &str = "next";

/// What a client reads of a response from the bytes that its connection
/// carried after the head of that response, to the end of the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadUpToTheNextResponse {
    status: u16,
    /// The values of its `content-length` lines.
    content_length: Vec<String>,
    /// The values of its `transfer-encoding` lines.
    transfer_encoding: Vec<String>,
    /// The values of its `cache-control` lines.
    cache_control: Vec<String>,
    /// The bytes after its head up to the first position at which
    /// [`wire::is_status_line`] holds, or to the end of the connection when
    /// it holds at none, as text: what a client that sent its next request on
    /// the connection reads where the status line of the response to that
    /// request is to begin, when the head of this response delimits no body.
    before_the_next_status_line: String,
    /// The status and the body of the response that begins at that status
    /// line; `None` when the connection carried no such line.
    next: Option<(u16, String)>,
}

/// The request of a function at `path` that takes no arguments: a POST with
/// `content-length: 0`.
fn posted_without_arguments(path: &str) -> Call {
    Call::post(path)
        .header("host", "example.test")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body([""])
}

/// What a client reads, by [`ReadUpToTheNextResponse`], of the response to
/// `call`, which it sends over `version` on the connection of `peer` before
/// `GET /next` with `connection: close`, to an application that answers
/// that request with `200` and [`NEXT_BODY`].
///
/// The area of this reading: a connection that carries a response head and,
/// from the first status line after that head, the whole response to `GET
/// /next`; `Err` names another connection, so that the leaf fails and the
/// area is revisited.
async fn read_up_to_the_next_response(
    mut peer: MemoryPeer,
    call: &Call,
    version: Version,
) -> Result<ReadUpToTheNextResponse, String> {
    let next = Call::get("/next")
        .header("host", "example.test")
        .header("connection", "close");
    let mut bytes = on_the_wire(call, version, Framing::ContentLength);
    bytes.extend(on_the_wire(&next, version, Framing::ContentLength));
    peer.send(&bytes);
    let ended = peer.read_to_end().await;
    let Some(head) = ended.head else {
        return Err("the reading up to the next response reads connections that carry a response; revisit it for a connection that carried none".to_owned());
    };
    let after_head = ended.after_head.as_slice();
    let at = (0..after_head.len())
        .find(|at| wire::is_status_line(&after_head[*at..]))
        .unwrap_or(after_head.len());
    let next = if at == after_head.len() {
        None
    } else {
        let Some((next_response, _)) = wire::framed(&after_head[at..], &next) else {
            return Err(format!(
                "the reading up to the next response reads connections that carry that response to its end; revisit it for: {:?}",
                String::from_utf8_lossy(&after_head[at..])
            ));
        };
        let next_body = match next_response.body {
            wire::Body::Complete(body) => String::from_utf8_lossy(&body).into_owned(),
            wire::Body::Forbidden => String::new(),
        };
        Some((next_response.head.status, next_body))
    };
    Ok(ReadUpToTheNextResponse {
        status: head.status,
        content_length: lines(&head, "content-length"),
        transfer_encoding: lines(&head, "transfer-encoding"),
        cache_control: lines(&head, "cache-control"),
        before_the_next_status_line: String::from_utf8_lossy(&after_head[..at]).into_owned(),
        next,
    })
}

/// What a client of HTTP/1.1 reads, by [`read_up_to_the_next_response`], of
/// the response to a request of the function of `output` when an application
/// whose route at the path of that function is [`finished_service_response`]
/// of `finish` returns that response.
fn read_of_a_finished_service_response(
    output: Output,
    finish: Finish,
) -> Result<ReadUpToTheNextResponse, String> {
    let entry = match output {
        Output::Sized => Entry::FunctionResult,
        Output::AnswerToAPanic(_) => Entry::FunctionMiddleware,
        Output::Streamed => Entry::FunctionStream,
    };
    let answer_to_a_panic = match output {
        Output::AnswerToAPanic(status) => Some(StatusCode::from_u16(status).map_err(|_| {
            format!("the answer to a panic answers a status; revisit it for {status}")
        })?),
        _ => None,
    };
    let call = match output {
        Output::Sized | Output::Streamed => request(entry).0,
        Output::AnswerToAPanic(_) => posted_without_arguments(PanicsInItsBody::PATH),
    };
    on_stand(entry, move || async move {
        let config = ntex::web::WebAppConfig::new();
        let config = match answer_to_a_panic {
            Some(status) => config.set_value(crate::PanicResponse::new(move |_| {
                HttpResponse::builder(status).body(PANIC_BODY)
            })),
            None => config,
        };
        let app = App::new()
            .with_config(config)
            .route(
                &call.target,
                ntex::web::post().to(
                    move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                        finished_service_response(finish, req, payload)
                    },
                ),
            )
            .route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            );
        let peer = MemoryPeer::serve(app).await;
        read_up_to_the_next_response(peer, &call, Version::Http11).await
    })?
}

/// The values of the `content-encoding` lines of the response to a request
/// of [`StreamedReply`] with `accept-encoding: gzip` when an application
/// under the `Compress` middleware of ntex, whose route at the path of that
/// function is [`finished_service_response`] of `finish`, returns that
/// response.
fn coding_of_a_finished_service_response_under_compress(
    finish: Finish,
) -> Result<Vec<String>, String> {
    let entry = Entry::FunctionStream;
    let call = negotiating(Stack::Compressed, request(entry).0);
    on_stand(entry, move || async move {
        let app = App::new()
            .middleware(ntex::web::middleware::Compress::default())
            .route(
                &call.target,
                ntex::web::post().to(
                    move |req: ntex::web::HttpRequest, payload: ntex::web::types::Payload| {
                        finished_service_response(finish, req, payload)
                    },
                ),
            );
        let mut peer = MemoryPeer::serve(app).await;
        peer.send(&on_the_wire(&call, Version::Http11, Framing::ContentLength));
        lines(&peer.response(&call).await.head, "content-encoding")
    })
}

/// The request header whose value, decimal digits, names the status of the
/// answer of the middleware of [`AnsweredAsAsked`].
const ASKED_STATUS: &str = "x-asked-status";

/// The request header whose value names, by [`Produced::name`], the body of
/// the answer of the middleware of [`AnsweredAsAsked`].
const ASKED_BODY: &str = "x-asked-body";

/// The chunks of the streamed body of [`Produced::Streamed`]; joined, they
/// are the body of [`Produced::Sized`].
const ASKED_CHUNKS: [&str; 2] = ["asked ", "content"];

table! {
    /// The body with which the middleware of [`AnsweredAsAsked`] answers.
    enum Produced {
        /// None given: `ResponseBuilder::build`, which gives `Body::Empty`.
        Unset,
        /// `Body::None`, of the size `BodySize::None`.
        WithoutASize,
        /// `Body::Empty`.
        Empty,
        /// The body of known length of [`ASKED_CHUNKS`] joined.
        Sized,
        /// The streamed body of [`ASKED_CHUNKS`], on a head whose chunked
        /// coding it leaves as `HttpResponse::builder` sets it.
        Streamed,
    }
}

impl Produced {
    /// The value of [`ASKED_BODY`] that names this body.
    fn name(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::WithoutASize => "without-a-size",
            Self::Empty => "empty",
            Self::Sized => "sized",
            Self::Streamed => "streamed",
        }
    }

    /// A response with `status` and this body.
    fn answer(self, status: StatusCode) -> HttpResponse {
        let mut builder = HttpResponse::builder(status);
        match self {
            Self::Unset => builder.build(),
            Self::WithoutASize => builder.body(ntex::http::body::Body::None),
            Self::Empty => builder.body(ntex::http::body::Body::Empty),
            Self::Sized => builder.body(ASKED_CHUNKS.concat()),
            Self::Streamed => builder.streaming(futures::stream::iter(ASKED_CHUNKS.map(|chunk| {
                Ok::<_, std::convert::Infallible>(ntex::util::Bytes::from_static(chunk.as_bytes()))
            }))),
        }
    }
}

/// The status and the body that the request `req` names by [`ASKED_STATUS`]
/// and [`ASKED_BODY`]; `None` when it names no status or no [`Produced`].
fn answer_asked_by(req: &ntex::web::HttpRequest) -> Option<(StatusCode, Produced)> {
    let value = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
            .map(str::to_owned)
    };
    let status = StatusCode::from_u16(value(ASKED_STATUS)?.parse().ok()?).ok()?;
    let body = value(ASKED_BODY)?;
    let produced = Produced::ALL
        .iter()
        .copied()
        .find(|produced| produced.name() == body)?;
    Some((status, produced))
}

/// The layer of the middleware of [`AnsweredAsAsked`].
struct AnswersAsAsked;

/// The service of [`AnswersAsAsked`]: without the function, it answers with
/// the status and the body that [`answer_asked_by`] gives for the request, and with
/// `400` when it gives none.
struct AnsweringAsAsked;

impl server_fn::middleware::Service<MwReq, MwRes> for AnsweringAsAsked {
    fn run(
        &mut self,
        req: MwReq,
        _ser: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn Future<Output = MwRes> + Send>> {
        let asked = req.head().ok().as_ref().and_then(answer_asked_by);
        drop(req);
        Box::pin(async move {
            MwRes::from(match asked {
                Some((status, produced)) => produced.answer(status),
                None => HttpResponse::BadRequest()
                    .body("the request names no status and no body of the middleware"),
            })
        })
    }
}

impl server_fn::middleware::Layer<MwReq, MwRes> for AnswersAsAsked {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<MwReq, MwRes>,
    ) -> server_fn::middleware::BoxedService<MwReq, MwRes> {
        server_fn::middleware::BoxedService::new(inner.ser, AnsweringAsAsked)
    }
}

#[server(
    name = AnsweredAsAsked,
    prefix = "/api",
    endpoint = "answered_as_asked",
    server = crate::NtexServerFnBackend
)]
#[middleware(AnswersAsAsked)]
async fn answered_as_asked() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

/// A cell of [`delivered_unlike`]: the status and the body of the answer of
/// the middleware of [`AnsweredAsAsked`], and the method and the version of
/// the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    status: u16,
    body: Produced,
    method: &'static str,
    version: Version,
}

/// The slices of [`delivered_unlike`]: who returns the answer, and the
/// statuses, the bodies, the methods and the versions whose product it
/// walks.
#[derive(Clone, Copy, Debug)]
struct Walk {
    returned_by: ReturnedBy,
    statuses: &'static [u16],
    bodies: &'static [Produced],
    methods: &'static [&'static str],
    versions: &'static [Version],
}

/// The request of [`AnsweredAsAsked`] in `cell`: [`posted_without_arguments`]
/// with the method of the cell, whose `content-length: 0` HTTP/1.0 requires
/// of a POST (RFC 1945, section 8.3), and, over HTTP/1.0, with `connection:
/// keep-alive`, so that the response decides whether the connection is kept.
fn asking(cell: Cell) -> Call {
    let call = Call {
        method: cell.method,
        ..posted_without_arguments(AnsweredAsAsked::PATH)
    }
    .header(ASKED_STATUS, cell.status.to_string())
    .header(ASKED_BODY, cell.body.name());
    match cell.version {
        Version::Http10 => call.header("connection", "keep-alive"),
        Version::Http11 => call,
    }
}

/// Each cell of the product of the slices of `walk`, in their order, whose
/// response to [`asking`] of it, read by [`read_up_to_the_next_response`]
/// on a connection of its own, is not `delivered`, with what was read.
///
/// All the connections of a walk go to one application, which answers `GET
/// /next` with `200` and [`NEXT_BODY`]. For [`ReturnedBy::TheAdapter`] it
/// routes `/api/{tail}*` to `handle_server_fns`; for
/// [`ReturnedBy::AHandlerOfTheApplication`] it routes every method at the
/// path of [`AnsweredAsAsked`] to [`returns_the_service_response`].
///
/// A cell of [`ReturnedBy::TheAdapter`] with HEAD is named with a message
/// and not sent: `handle_server_fns` finds a function by the method of the
/// request, and refuses HEAD to the path of a function of POST, so the
/// middleware does not answer it. HEAD to the entries of the adapter whose
/// status leaves them without content is sent by [`silenced_unlike`].
fn delivered_unlike(
    walk: Walk,
    delivered: ReadUpToTheNextResponse,
) -> Result<Vec<(Cell, String)>, String> {
    let cells: Vec<Cell> = walk
        .statuses
        .iter()
        .flat_map(|&status| {
            walk.bodies.iter().flat_map(move |&body| {
                walk.methods.iter().flat_map(move |&method| {
                    walk.versions.iter().map(move |&version| Cell {
                        status,
                        body,
                        method,
                        version,
                    })
                })
            })
        })
        .collect();
    on_stand(Entry::FunctionMiddleware, move || async move {
        let next = || ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY));
        let connect: Box<dyn Fn() -> MemoryPeer> = match walk.returned_by {
            ReturnedBy::TheAdapter => Box::new(MemoryPeer::connector(
                ntex::SharedCfg::default(),
                App::new()
                    .route("/api/{tail}*", crate::handle_server_fns())
                    .route("/next", next()),
            )),
            ReturnedBy::AHandlerOfTheApplication => Box::new(MemoryPeer::connector(
                ntex::SharedCfg::default(),
                App::new()
                    .route(
                        AnsweredAsAsked::PATH,
                        ntex::web::route().to(returns_the_service_response),
                    )
                    .route("/next", next()),
            )),
        };
        let mut unlike = Vec::new();
        for cell in cells {
            if walk.returned_by == ReturnedBy::TheAdapter && cell.method == "HEAD" {
                unlike.push((
                    cell,
                    "the handlers of the adapter refuse HEAD to the path of a function of POST; its middleware does not answer it".to_owned(),
                ));
                continue;
            }
            match read_up_to_the_next_response(connect(), &asking(cell), cell.version).await {
                Ok(read) if read == delivered => {}
                Ok(read) => unlike.push((cell, format!("{read:?}"))),
                Err(failure) => unlike.push((cell, failure)),
            }
        }
        unlike
    })
}

/// What a client of HTTP/1.0 reads of the response to the
/// [`request_over_http_10`] of [`Entry::FunctionStream`] in `form`, sent to
/// its application under [`BodyLayer`] of `layer`, by [`read_from`].
fn read_under_layer_over_http_10(layer: Layer, form: Http10Form) -> Result<ReadOverHttp1, String> {
    let (call, framing) = request_over_http_10(Entry::FunctionStream);
    exchanged_under(Entry::FunctionStream, layer, move |peer| {
        read_from(peer, form, call, framing)
    })?
}

/// The body of the response of [`StreamedReply`]: its chunks joined.
const STREAMED_REPLY_BODY: &str = "first second";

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
        RefusalKind::MissingScope => Provocation::UnitOnly(
            "the entries are served inside an ntex System, where the adapter opens the request \
             scope of the thread itself",
        ),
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
        RefusalKind::LookupFailed => {
            Provocation::UnitOnly("the lookups of the files of the entries do not fail")
        }
        RefusalKind::PreconditionFailed => Provocation::Wire(Entry::FallbackFailedPrecondition),
        RefusalKind::RangeNotSatisfiable => Provocation::Wire(Entry::FallbackUnsatisfiableRange),
        RefusalKind::Unreadable => {
            Provocation::UnitOnly("ntex-files streams the files of the entries")
        }
        RefusalKind::UnknownServerFn => Provocation::Wire(Entry::CatchAllWithoutFunction),
        RefusalKind::MethodNotAllowed => Provocation::Wire(Entry::CatchAllWrongMethod),
        RefusalKind::UnlistedMethod => Provocation::Wire(Entry::PackageUnlistedMethod),
        RefusalKind::PayloadTooLarge => Provocation::Wire(Entry::DeclaredTooLarge),
        RefusalKind::BodyFailed => Provocation::UnitOnly(
            "the bodies of the requests of the entries yield no error while their handlers work",
        ),
        RefusalKind::Handshake => Provocation::Wire(Entry::RefusedHandshake),
        RefusalKind::Capacity => Provocation::UnitOnly(
            "the static routes of the entries generate under no limit of static generation",
        ),
        RefusalKind::StaticUnavailable => Provocation::UnitOnly(
            "the static pages of the entries render and their stored pages read",
        ),
        RefusalKind::ValueUnavailable => Provocation::UnitOnly(
            "no middleware of the functions of the entries moves a response to another thread",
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

/// The payload limit of server functions in the applications of
/// [`responses_after`]: above [`GIVEN`], so that a body of [`GIVEN`] bytes
/// is within it.
const BODY_LIMIT: usize = 512 * 1024;

/// The length of a body within [`BODY_LIMIT`] that a request of
/// [`responses_after`] carries: far above what ntex 4.8.0 decodes of a body
/// ahead of a handler that does not read it. In one poll, the HTTP/1
/// dispatcher decodes every item that its read buffer holds, and it stops
/// reading once the stream of the body holds 32 768 bytes (`HIGH_WATERMARK`
/// of `ntex_util::channel::bstream` in ntex-util 4.11.0). Once it decoded the
/// end of the body, it drops its side of the stream, and neither the
/// `Connection: close` of `send_response` nor the `PayloadDropped` of
/// `poll_request_payload_inner` follows from a handler that dropped the body.
const GIVEN: usize = 256 * 1024;

/// The length of the body of [`GivenBody::Short`]: within what ntex decodes
/// ahead, as [`GIVEN`] gives. ntex 4.8.0 hands a body of that length whose
/// `content-length` the head declares, and which came whole with the head,
/// to the handler without a stream (`buffered_payload`), so a handler that
/// drops it does not end the connection.
const SHORT: usize = 1024;

/// The bytes of its input that [`TakesAPartOfItsInput`] takes at least.
const PART: usize = 128 * 1024;

/// The bytes of a body of [`GivenBody::Stalled`] that are sent: [`PART`]
/// and 1 KiB more.
const SENT_BEFORE_THE_STALL: usize = PART + 1024;

/// The length of the last chunk of a body of [`GivenBody::ReadBeyond`]:
/// above what ntex decodes ahead, as [`GIVEN`] gives, so that the end of the
/// body has not been decoded when the adapter stops at the limit.
const LAST_CHUNK: usize = 64 * 1024;

/// The wait of the adapter for the next piece of a body that nothing reads,
/// in the applications of [`responses_after`].
const IDLE: ntex::time::Millis = ntex::time::Millis(100);

/// A body that a request of [`responses_after`] carries. The classes
/// within [`BODY_LIMIT`] carry the framing of the request: a body whose
/// length `content-length` declares, or a body in chunked coding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GivenBody {
    /// [`SHORT`] bytes in one chunk of the framing, sent whole, then the
    /// request of [`next_request`] on the same connection.
    Short(Framing),
    /// [`GIVEN`] bytes in one chunk of the framing, sent whole, then the
    /// request of [`next_request`] on the same connection.
    Within(Framing),
    /// [`GIVEN`] bytes in one chunk of the framing, of which the first
    /// [`SENT_BEFORE_THE_STALL`] are sent, after the size line of the chunk
    /// in chunked coding, and nothing after them.
    Stalled(Framing),
    /// [`BODY_LIMIT`] + [`GIVEN`] bytes, which `content-length` declares,
    /// sent whole, then the request of [`next_request`]: far above what ntex
    /// decodes ahead, as [`GIVEN`] gives, so that the end of the body has not
    /// been decoded when the adapter drops the body unread.
    DeclaredBeyond,
    /// Two chunks of [`GIVEN`] bytes and one of [`LAST_CHUNK`] bytes in
    /// chunked coding, [`LAST_CHUNK`] bytes more than [`BODY_LIMIT`], sent
    /// whole, then the request of [`next_request`]. Without the first
    /// [`PART`] bytes, they are within [`BODY_LIMIT`].
    ReadBeyond,
}

/// The method of a request of [`responses_after`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AskedBy {
    /// The method of the request of the entry.
    ItsMethod,
    /// HEAD.
    Head,
    /// PUT.
    Put,
}

/// Whether the server function of `entry` reads the body of its request:
/// the functions whose arguments are read from the body, which read it also
/// when they have none.
fn reads_its_body(entry: Entry) -> bool {
    matches!(
        entry,
        Entry::FunctionResult
            | Entry::FunctionStream
            | Entry::FunctionError
            | Entry::FunctionFormRedirect
            | Entry::FunctionAtItsPath
    )
}

/// The requests of the table of `body`: each entry of [`Entry::ALL`] by its
/// method, by HEAD when [`method`] gives [`Methods::GetAndHead`] for it, and
/// by PUT when its route is the route of `file_and_error_handler`, except:
///
/// - [`Entry::DeclaredTooLarge`] and [`Entry::ReadTooLarge`]: with the body of
///   [`responses_after`] in place of theirs, under [`BODY_LIMIT`], their
///   requests are those of [`Entry::FunctionResult`]; the bodies beyond the
///   limit are [`GivenBody::DeclaredBeyond`] and [`GivenBody::ReadBeyond`];
/// - [`Entry::RefusedHandshake`]: the head of its request has the upgrade
///   flag, and the adapter does not read the body of such a request (the arm
///   of `Kind::Passthrough` in `RequestBody::new`, which the leaves of the
///   upgrade flag in `server_fn_http`, `method_ownership`, `file_fallback`
///   and `protocol_contract` hold); [`responses_after_a_refused_handshake`]
///   sends it also in HTTP/1.0, where ntex does not flag it;
/// - for [`GivenBody::Stalled`], the entries for which [`reads_its_body`]
///   holds: their function holds the reader of the body while it waits for
///   the rest, and a body whose reader is held is not read by the adapter.
fn asked(body: GivenBody) -> Vec<(Entry, AskedBy)> {
    let mut asked = Vec::new();
    for &entry in Entry::ALL {
        let excluded = matches!(
            entry,
            Entry::DeclaredTooLarge | Entry::ReadTooLarge | Entry::RefusedHandshake
        ) || (matches!(body, GivenBody::Stalled(_)) && reads_its_body(entry));
        if excluded {
            continue;
        }
        asked.push((entry, AskedBy::ItsMethod));
        if method(entry) == Methods::GetAndHead {
            asked.push((entry, AskedBy::Head));
        }
        if matches!(
            entry,
            Entry::FallbackShell
                | Entry::FallbackFile
                | Entry::FallbackRefusedCoding
                | Entry::FallbackFailedPrecondition
                | Entry::FallbackUnsatisfiableRange
                | Entry::FallbackRangeOutsideAscii
        ) {
            asked.push((entry, AskedBy::Put));
        }
    }
    asked
}

/// `GET /next` with `connection: close`, which the applications of
/// [`responses_after`] answer with `200` and [`NEXT_BODY`].
fn next_request() -> Call {
    Call::get("/next")
        .header("host", "example.test")
        .header("connection", "close")
}

/// The bytes on the wire of `call` in HTTP/1.1, whose body is replaced, with
/// `body`, and of the request of [`next_request`] after it, unless `body` is
/// [`GivenBody::Stalled`].
fn sent_with(call: Call, body: GivenBody) -> Vec<u8> {
    sent_in(Version::Http11, call, body)
}

/// [`sent_with`], with `call` in `version`.
fn sent_in(version: Version, call: Call, body: GivenBody) -> Vec<u8> {
    let given = vec![b'a'; GIVEN];
    let mut bytes = match body {
        GivenBody::Short(framing) => on_the_wire(&call.body([vec![b'a'; SHORT]]), version, framing),
        GivenBody::Within(framing) => on_the_wire(&call.body([given]), version, framing),
        GivenBody::Stalled(framing) => {
            let mut bytes = on_the_wire(&call.body([given]), version, framing);
            let head = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map_or(0, |at| at + 4);
            let size_line = match framing {
                Framing::ContentLength => 0,
                Framing::Chunked => format!("{GIVEN:x}\r\n").len(),
            };
            bytes.truncate(head + size_line + SENT_BEFORE_THE_STALL);
            return bytes;
        }
        GivenBody::DeclaredBeyond => on_the_wire(
            &call.body([vec![b'a'; BODY_LIMIT + GIVEN]]),
            version,
            Framing::ContentLength,
        ),
        GivenBody::ReadBeyond => on_the_wire(
            &call.body([given.clone(), given, vec![b'a'; LAST_CHUNK]]),
            version,
            Framing::Chunked,
        ),
    };
    bytes.extend(on_the_wire(
        &next_request(),
        Version::Http11,
        Framing::ContentLength,
    ));
    bytes
}

/// The number of responses that a client of HTTP/1.1 reads until the server
/// ends the connection, after it sent the bytes of [`sent_with`] for `call`
/// and `body` to the application of `entry` under [`BODY_LIMIT`], with
/// [`IDLE`] as the wait of the adapter for the next piece of a body, and
/// with a route at `/next` that answers [`next_request`].
fn responses_after(entry: Entry, call: Call, body: GivenBody) -> Result<usize, String> {
    responses_under(None, entry, call, body)
}

/// [`responses_after`], with the application under [`BodyLayer`] of `layer`
/// when there is one.
fn responses_under(
    layer: Option<Layer>,
    entry: Entry,
    call: Call,
    body: GivenBody,
) -> Result<usize, String> {
    responses_to(sent_with(call, body), layer, entry)
}

/// The number of responses that a client reads until the server ends the
/// connection, after it sent `bytes` to the application of
/// [`responses_under`] for `layer` and `entry`.
fn responses_to(bytes: Vec<u8>, layer: Option<Layer>, entry: Entry) -> Result<usize, String> {
    on_stand(entry, move || async move {
        let site = site(entry).await;
        let root = site.root.clone();
        let config = ntex::web::WebAppConfig::new().set_value(crate::entry::UnreadBodyIdle(IDLE));
        let next = |cfg: &mut ServiceConfig| {
            cfg.route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            );
        };
        let mut peer = match layer {
            None => {
                MemoryPeer::serve(application!(
                    App::new(),
                    config,
                    next,
                    entry,
                    site,
                    BODY_LIMIT
                ))
                .await
            }
            Some(layer) => {
                MemoryPeer::serve(application!(
                    App::new().middleware(BodyLayer(layer)),
                    config,
                    next,
                    entry,
                    site,
                    BODY_LIMIT
                ))
                .await
            }
        };
        peer.send(&bytes);
        let ended = peer.read_to_end().await;
        drop(root);
        ended.status_lines
    })
}

/// The requests of [`asked`] for each of `bodies` after which a client reads
/// another number of responses than `expected` by [`responses_after`], each
/// with its body and what it read.
fn answered_otherwise(
    bodies: &[GivenBody],
    expected: usize,
) -> Vec<(Entry, AskedBy, GivenBody, String)> {
    bodies
        .iter()
        .flat_map(|&body| asked(body).into_iter().map(move |asked| (body, asked)))
        .filter_map(|(body, (entry, asked))| {
            let (call, _) = request(entry);
            let call = match asked {
                AskedBy::ItsMethod => call,
                AskedBy::Head => Call {
                    method: "HEAD",
                    ..call
                },
                AskedBy::Put => Call {
                    method: "PUT",
                    ..call
                },
            };
            match responses_after(entry, call, body) {
                Ok(read) if read == expected => None,
                Ok(read) => Some((
                    entry,
                    asked,
                    body,
                    format!("{read} responses, not {expected}"),
                )),
                Err(failure) => Some((entry, asked, body, failure)),
            }
        })
        .collect()
}

/// Each of `bodies` with the number of responses that a client reads until
/// the server ends the connection, after it sent the request of
/// [`Entry::RefusedHandshake`] with `connection: keep-alive, Upgrade`, in
/// `version`, with that body, and the request of [`next_request`], to the
/// application of that entry as [`responses_after`] has it.
fn responses_after_a_refused_handshake(
    version: Version,
    bodies: &[GivenBody],
) -> Vec<(GivenBody, Result<usize, String>)> {
    bodies
        .iter()
        .map(|&body| {
            let (mut call, _) = request(Entry::RefusedHandshake);
            for (name, value) in &mut call.headers {
                if name == "connection" {
                    *value = b"keep-alive, Upgrade".to_vec();
                }
            }
            let bytes = sent_in(version, call, body);
            (body, responses_to(bytes, None, Entry::RefusedHandshake))
        })
        .collect()
}

#[server(
    name = TakesAPartOfItsInput,
    prefix = "/api",
    endpoint = "takes_a_part_of_its_input",
    input = server_fn::codec::StreamingText,
    output = server_fn::codec::StreamingText,
    server = crate::NtexServerFnBackend
)]
async fn takes_a_part_of_its_input(
    input: server_fn::codec::TextStream,
) -> Result<server_fn::codec::TextStream, ServerFnError> {
    use futures::StreamExt;
    let mut input = input.into_inner();
    let mut taken = 0;
    while taken < PART {
        match input.next().await.transpose()? {
            Some(piece) => taken += piece.len(),
            None => break,
        }
    }
    let taken = taken.to_string();
    Ok(server_fn::codec::TextStream::new(
        futures::stream::once(async move { Ok(taken) }).chain(futures::stream::poll_fn(
            move |_| {
                let _held = &input;
                std::task::Poll::Ready(None)
            },
        )),
    ))
}

/// Each of `bodies` with [`responses_under`] `layer` for a request of
/// [`TakesAPartOfItsInput`] with that body: the function takes the pieces
/// of its input until it took [`PART`] bytes or the input ended, and the
/// stream of its output, which holds that input until it is dropped, yields
/// the number of bytes taken and ends.
fn responses_after_a_function_that_took_a_part(
    bodies: &[GivenBody],
    layer: Option<Layer>,
) -> Vec<(GivenBody, Result<usize, String>)> {
    let call = Call::post(TakesAPartOfItsInput::PATH)
        .header("host", "example.test")
        .header("content-type", "text/plain")
        .header("accept", "text/plain");
    bodies
        .iter()
        .map(|&body| {
            let responses = responses_under(layer, Entry::FunctionStream, call.clone(), body);
            (body, responses)
        })
        .collect()
}

/// The number of responses that a client of HTTP/1.1 reads until the server
/// ends the connection, after it sent the bytes of [`sent_with`] for a
/// request of `method` of [`TakesAPartOfItsInput`] and `body`, to an
/// application under [`BODY_LIMIT`] and [`IDLE`] whose route at the path of
/// that function, for any method, is [`returns_the_service_response`], and
/// whose route at `/next` answers [`next_request`].
fn responses_after_the_service_of_a_function_that_took_a_part(
    method: &'static str,
    body: GivenBody,
) -> Result<usize, String> {
    let call = Call {
        method,
        ..Call::post(TakesAPartOfItsInput::PATH)
            .header("host", "example.test")
            .header("content-type", "text/plain")
            .header("accept", "text/plain")
    };
    let bytes = sent_with(call, body);
    run_on(Stand::Scoped, move || async move {
        let app = App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT))
                    .set_value(crate::entry::UnreadBodyIdle(IDLE)),
            )
            .route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            )
            .route(
                TakesAPartOfItsInput::PATH,
                ntex::web::route().to(returns_the_service_response),
            );
        let mut peer = MemoryPeer::serve(app).await;
        peer.send(&bytes);
        peer.read_to_end().await.status_lines
    })
}

/// The cells of POST and HEAD and of `bodies` after which a client reads
/// another number of responses than `expected` by
/// [`responses_after_the_service_of_a_function_that_took_a_part`], each with
/// what it read.
fn answered_otherwise_after_the_service_of_a_function_that_took_a_part(
    bodies: &[GivenBody],
    expected: usize,
) -> Vec<(&'static str, GivenBody, String)> {
    let mut otherwise = Vec::new();
    for method in ["POST", "HEAD"] {
        for &body in bodies {
            let read =
                match responses_after_the_service_of_a_function_that_took_a_part(method, body) {
                    Ok(read) if read == expected => continue,
                    Ok(read) => format!("{read} responses, not {expected}"),
                    Err(failure) => failure,
                };
            otherwise.push((method, body, read));
        }
    }
    otherwise
}

lets_expect! {
    expect(misanswered(Entry::ALL, protocol)) as the_entries_of_the_adapter {
        let protocol = Protocol::Http11;
        to are_each_answered_by_their_own_handler { equal(Vec::<(Entry, String)>::new()) }
        when over_http_2 {
            let protocol = Protocol::Http2;
            to are_each_answered_by_their_own_handler { equal(Vec::<(Entry, String)>::new()) }
        }
    }
    expect(heads_unlike_get(Entry::ALL, protocol, layer)) as the_entries_answering_get_and_head {
        let protocol = Protocol::Http11;
        let layer = None;
        to head_repeats_get { equal(Vec::<(Entry, String)>::new()) }
        when a_middleware_of_the_application_reads_the_body {
            let layer = Some(Layer::Buffering);
            to head_repeats_get { equal(Vec::<(Entry, String)>::new()) }
        }
        when over_http_2 {
            let protocol = Protocol::Http2;
            to head_repeats_get { equal(Vec::<(Entry, String)>::new()) }
            when a_middleware_of_the_application_reads_the_body {
                let layer = Some(Layer::Buffering);
                to head_repeats_get { equal(Vec::<(Entry, String)>::new()) }
            }
        }
    }
    // Each render provides a new nonce, which the page of the stand carries:
    // the second generation publishes other bytes, under another ETag.
    expect(unrepeated_across_two_generations(protocol, layer)) as the_cache_misses_of_a_static_page_that_two_generations_serve {
        let protocol = Protocol::Http11;
        let layer = None;
        to head_repeats_get_but_the_etag_of_the_nonce_of_its_generation { equal(Ok(vec!["etag"])) }
        when a_middleware_of_the_application_reads_the_body {
            let layer = Some(Layer::Buffering);
            to head_repeats_get_but_the_etag_of_the_nonce_of_its_generation { equal(Ok(vec!["etag"])) }
        }
        when over_http_2 {
            let protocol = Protocol::Http2;
            to head_repeats_get_but_the_etag_of_the_nonce_of_its_generation { equal(Ok(vec!["etag"])) }
            when a_middleware_of_the_application_reads_the_body {
                let layer = Some(Layer::Buffering);
                to head_repeats_get_but_the_etag_of_the_nonce_of_its_generation { equal(Ok(vec!["etag"])) }
            }
        }
    }
    expect(head_bodies_polled(Entry::ALL, protocol)) as the_bodies_of_the_responses_to_head_under_a_middleware_that_wraps_them {
        let protocol = Protocol::Http11;
        to are_dropped_unpolled { equal(Vec::<(Entry, String)>::new()) }
        when over_http_2 {
            let protocol = Protocol::Http2;
            to are_dropped_unpolled { equal(Vec::<(Entry, String)>::new()) }
        }
    }
    expect(refusals_with_fields_of_the_application(Entry::ALL)) as the_refusals_after_the_context_of_the_application {
        to keep_their_status_and_leave_out_its_content_selection_and_freshness_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(entries_sending_protocol_fields_of_the_application(Entry::ALL)) as the_entries_running_the_context_of_the_application {
        to send_its_application_field_and_none_of_its_protocol_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(refusals_with_file_fields_of_the_application(Entry::ALL)) as the_refusals_after_the_file_fields_of_the_application {
        to keep_their_status_and_leave_out_its_content_selection_and_freshness_fields { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(cache_control_unlike_its_author(Entry::ALL)) as the_entries_without_fields_of_the_application {
        to send_no_store_with_a_refusal_and_no_cache_control_otherwise { equal(Vec::<(Entry, String)>::new()) }
    }
    expect(stored_fields_not_of_the_file(Entry::ALL)) as the_responses_of_a_stored_file_after_the_file_fields_of_the_application {
        to stored_fields_come_from_the_file { equal(Vec::<(Entry, Form, String)>::new()) }
    }
    expect(head_with(Entry::FallbackShell, fields).map(|head| (head.status, head.field("content-type")))) as the_shell_of_the_file_fallback {
        when its_context_sets_200 {
            let fields = Fields::Success;
            to answers_404 { equal(Ok((404, Some("text/html; charset=utf-8".to_owned())))) }
        }
        when its_context_leaves_no_status {
            let fields = Fields::NoStatus;
            to answers_404 { equal(Ok((404, Some("text/html; charset=utf-8".to_owned())))) }
        }
        when its_context_sets_another_status {
            let fields = Fields::Classes;
            to answers_with_that_status { equal(Ok((202, Some("text/html; charset=utf-8".to_owned())))) }
        }
    }
    expect(silenced_unlike(silenced, sent)) as the_responses_whose_status_leaves_them_without_content {
        let sent = Sent { status: 204, content_length: vec![], transfer_encoding: vec![], content_encoding: vec![] };

        when the_application_sets_204 {
            let silenced = Silenced::ByTheContext(Fields::NoContent);
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
        when the_application_sets_304 {
            let silenced = Silenced::ByTheContext(Fields::NotModified);
            let sent = Sent { status: 304, content_length: vec![], transfer_encoding: vec![], content_encoding: vec![] };
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
        when the_application_sets_205 {
            let silenced = Silenced::ByTheContext(Fields::ResetContent);
            let sent = Sent { status: 205, content_length: vec!["0".to_owned()], transfer_encoding: vec![], content_encoding: vec![] };
            to carry_empty_content { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
        when the_application_sets_an_informational_status {
            let silenced = Silenced::ByTheContext(Fields::EarlyHints);
            let sent = Sent { status: 500, content_length: vec!["0".to_owned()], transfer_encoding: vec![], content_encoding: vec![] };
            to are_answered_with_an_empty_500 { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
        when the_copy_of_the_client_of_a_file_is_current {
            let silenced = Silenced::CurrentCopy;
            let sent = Sent { status: 304, content_length: vec![], transfer_encoding: vec![], content_encoding: vec![] };
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
        when the_render_of_a_static_page_set_204 {
            let silenced = Silenced::ByItsAnswer;
            to carry_neither_content_nor_its_framing { equal(Vec::<(Entry, &'static str, Version, Stack, String)>::new()) }
        }
    }
    expect(empty_answers_unlike_under_compress()) as the_entries_answering_with_an_empty_body {
        to are_sent_as_they_are_under_the_compress_middleware_of_ntex {
            equal((
                vec![
                    Entry::FallbackRefusedCoding,
                    Entry::FallbackFailedPrecondition,
                    Entry::FallbackUnsatisfiableRange,
                    Entry::FallbackRangeOutsideAscii,
                    Entry::PackageMiss,
                    Entry::PackageUnlistedMethod,
                    Entry::StaticFailedPrecondition,
                    Entry::StaticUnsatisfiableRange,
                    Entry::StaticRangeOutsideAscii,
                    Entry::StaticSpelling,
                    Entry::FunctionMiddleware,
                    Entry::RefusedHandshake,
                ],
                Vec::<(Entry, Stack, String)>::new(),
            ))
        }
    }
    expect(stacks_not_encoding_a_page()) as the_streamed_page_under_the_compress_middleware_of_ntex {
        to is_encoded_with_the_negotiated_coding_and_varies_by_accept_encoding {
            equal(Vec::<(Stack, String)>::new())
        }
    }
    expect(parts_sent_otherwise(Stack::Bare)) as a_partial_file {
        to is_sent_with_the_length_of_its_part_and_keeps_the_connection {
            equal(PartsSent { asked: 40, sent_otherwise: Vec::<(Part, String)>::new() })
        }
    }
    expect(parts_sent_otherwise(Stack::Compressed)) as a_partial_file_behind_a_compressing_middleware {
        to is_sent_uncompressed { equal(PartsSent { asked: 40, sent_otherwise: Vec::<(Part, String)>::new() }) }
    }
    expect(misframed_over_http_10(&entries_over_http_10(), form)) as the_entries_answering_http_10 {
        let form = Http10Form::Plain;
        to frame_no_body_in_chunks_and_end_a_body_without_a_length_with_the_connection {
            equal(Vec::<(Entry, String)>::new())
        }
        when the_client_asks_to_keep_the_connection {
            let form = Http10Form::KeepAlive;
            to keep_the_connection_after_each_body_but_one_that_its_end_delimits {
                equal(Vec::<(Entry, String)>::new())
            }
        }
        when the_request_is_head {
            let form = Http10Form::Head;
            to carry_no_transfer_coding_and_no_body { equal(Vec::<(Entry, String)>::new()) }
            when the_client_asks_to_keep_the_connection {
                let form = Http10Form::HeadKeepAlive;
                to keep_the_connection_after_the_head { equal(Vec::<(Entry, String)>::new()) }
            }
        }
    }
    expect(read_under_layer_over_http_10(layer, form)) as the_streamed_answer_of_a_handler_under_a_body_layer_of_the_application_over_http_10 {
        let layer = Layer::Reencoding;
        let form = Http10Form::Plain;
        let delimited_by_close = ReadOverHttp1 {
            status: 200,
            transfer_encoding: vec![],
            content_length: vec![],
            connection: vec!["close".to_owned()],
            body: format!("{STREAMED_REPLY_BODY}{LAYER_SUFFIX}"),
            next_answered: false,
        };
        to carries_the_body_and_what_the_layer_appends_to_the_end_of_the_connection {
            equal(Ok(delimited_by_close.clone()))
        }
        when the_client_asks_to_keep_the_connection {
            let form = Http10Form::KeepAlive;
            to carries_the_body_and_what_the_layer_appends_to_the_end_of_the_connection {
                equal(Ok(delimited_by_close.clone()))
            }
        }
        when the_layer_appends_without_chunks {
            let layer = Layer::Appending;
            to carries_the_body_and_what_the_layer_appends_to_the_end_of_the_connection {
                equal(Ok(delimited_by_close.clone()))
            }
            when the_client_asks_to_keep_the_connection {
                let form = Http10Form::KeepAlive;
                to carries_the_body_and_what_the_layer_appends_to_the_end_of_the_connection {
                    equal(Ok(delimited_by_close.clone()))
                }
            }
        }
        when the_layer_buffers_the_body {
            let layer = Layer::Buffering;
            to carries_the_body_with_its_length {
                equal(Ok(ReadOverHttp1 {
                    status: 200,
                    transfer_encoding: vec![],
                    content_length: vec![STREAMED_REPLY_BODY.len().to_string()],
                    connection: vec!["close".to_owned()],
                    body: STREAMED_REPLY_BODY.to_owned(),
                    next_answered: false,
                }))
            }
            when the_client_asks_to_keep_the_connection {
                let form = Http10Form::KeepAlive;
                to carries_the_body_with_its_length_and_answers_the_next_request {
                    equal(Ok(ReadOverHttp1 {
                        status: 200,
                        transfer_encoding: vec![],
                        content_length: vec![STREAMED_REPLY_BODY.len().to_string()],
                        connection: vec!["keep-alive".to_owned()],
                        body: STREAMED_REPLY_BODY.to_owned(),
                        next_answered: true,
                    }))
                }
            }
        }
    }
    expect(read_of_own_framing_over_http_10(form, returned_by)) as the_streamed_answer_of_a_middleware_with_framing_lines_of_its_own_over_http_10 {
        let form = Http10Form::Plain;
        let returned_by = ReturnedBy::TheAdapter;
        let delimited_by_close = ReadOverHttp1 {
            status: 200,
            transfer_encoding: vec![],
            content_length: vec![],
            connection: vec!["close".to_owned()],
            body: "framed by its end".to_owned(),
            next_answered: false,
        };
        to is_delimited_by_the_end_of_the_connection_alone { equal(Ok(delimited_by_close.clone())) }
        when the_client_asks_to_keep_the_connection {
            let form = Http10Form::KeepAlive;
            to is_delimited_by_the_end_of_the_connection_alone { equal(Ok(delimited_by_close.clone())) }
        }
        when a_handler_of_the_application_returns_it_from_the_service_of_the_function {
            let returned_by = ReturnedBy::AHandlerOfTheApplication;
            to is_delimited_by_the_end_of_the_connection_alone { equal(Ok(delimited_by_close.clone())) }
            when the_client_asks_to_keep_the_connection {
                let form = Http10Form::KeepAlive;
                to is_delimited_by_the_end_of_the_connection_alone { equal(Ok(delimited_by_close.clone())) }
            }
        }
    }
    expect(read_of_unchunked_over_http_11(returned_by)) as the_streamed_answer_of_a_middleware_with_chunks_turned_off_over_http_11 {
        let returned_by = ReturnedBy::TheAdapter;
        to is_sent_in_chunks_before_the_next_response {
            equal(Ok(ReadOverHttp1 {
                status: 200,
                transfer_encoding: vec!["chunked".to_owned()],
                content_length: vec![],
                connection: vec![],
                body: "sized by its middleware".to_owned(),
                next_answered: true,
            }))
        }
        when a_handler_of_the_application_returns_it_from_the_service_of_the_function {
            let returned_by = ReturnedBy::AHandlerOfTheApplication;
            to is_sent_in_chunks_before_the_next_response {
                equal(Ok(ReadOverHttp1 {
                    status: 200,
                    transfer_encoding: vec!["chunked".to_owned()],
                    content_length: vec![],
                    connection: vec![],
                    body: "sized by its middleware".to_owned(),
                    next_answered: true,
                }))
            }
        }
    }
    expect(read_of_switched_over_http_11()) as the_streamed_switch_of_a_middleware_with_chunks_turned_off_over_http_11 {
        to is_sent_without_chunks_to_the_end_of_the_connection {
            equal(Ok(SwitchedOverHttp11 {
                status: 101,
                transfer_encoding: vec![],
                content_length: vec![],
                after_head: "switched by its middleware".to_owned(),
            }))
        }
    }
    expect(coding_of_a_finished_service_response_under_compress(finish)) as the_streamed_response_of_the_service_of_a_function_returned_by_a_handler_under_the_compress_middleware_of_ntex {
        when the_handler_sets_304_and_keeps_the_body {
            let finish = Finish::KeepsTheBody(304);
            to carries_the_negotiated_coding { equal(Ok(vec!["gzip".to_owned()])) }
        }
        when the_handler_sets_304_and_puts_a_body_without_a_size_in_place_of_the_body_with_set_body {
            let finish = Finish::SetsTheBody(304);
            to carries_no_content_coding { equal(Ok(Vec::<String>::new())) }
        }
        when the_handler_sets_205_and_removes_the_body {
            let finish = Finish::ResetsTheContent;
            to carries_no_content_coding { equal(Ok(Vec::<String>::new())) }
        }
    }
    expect(read_of_a_finished_service_response(output, finish)) as the_response_of_the_service_of_a_function_returned_by_a_handler_of_the_application_over_http_11 {
        let output = Output::Sized;

        when the_handler_sets_204_and_keeps_the_body {
            let finish = Finish::KeepsTheBody(204);
            to is_sent_without_the_body_and_followed_by_the_next_response_right_after_its_head {
                equal(Ok(ReadUpToTheNextResponse {
                    status: 204,
                    content_length: vec![],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                }))
            }
        }
        when the_handler_sets_205_and_keeps_the_body {
            let finish = Finish::KeepsTheBody(205);
            to carries_the_body_as_its_content_after_a_head_with_its_length {
                equal(Ok(ReadUpToTheNextResponse {
                    status: 205,
                    content_length: vec!["14".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: "\"Hello, Alice\"".to_owned(),
                    next: Some((200, NEXT_BODY.to_owned())),
                }))
            }
        }
        when the_handler_sets_205_and_removes_the_body {
            let finish = Finish::ResetsTheContent;
            to carries_a_length_of_zero_and_is_followed_by_the_next_response_right_after_its_head {
                equal(Ok(ReadUpToTheNextResponse {
                    status: 205,
                    content_length: vec!["0".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                }))
            }
        }
        when the_handler_sets_304_and_keeps_the_body {
            let finish = Finish::KeepsTheBody(304);
            to is_sent_without_the_body_and_followed_by_the_next_response_right_after_its_head {
                equal(Ok(ReadUpToTheNextResponse {
                    status: 304,
                    content_length: vec![],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                }))
            }
        }
        when it_is_the_answer_to_a_panic_with_a_body_that_the_handler_returns_as_it_is {
            let finish = Finish::AsReturned;

            when its_status_is_204 {
                let output = Output::AnswerToAPanic(204);
                to is_sent_without_the_body_and_followed_by_the_next_response_right_after_its_head {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 204,
                        content_length: vec![],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: String::new(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    }))
                }
            }
            when its_status_is_205 {
                let output = Output::AnswerToAPanic(205);
                to carries_the_body_as_its_content_after_a_head_with_its_length {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 205,
                        content_length: vec![PANIC_BODY.len().to_string()],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: PANIC_BODY.to_owned(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    }))
                }
            }
            when its_status_is_304 {
                let output = Output::AnswerToAPanic(304);
                to is_sent_without_the_body_and_followed_by_the_next_response_right_after_its_head {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 304,
                        content_length: vec![],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: String::new(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    }))
                }
            }
        }
        when it_is_the_answer_to_a_panic_whose_body_the_handler_removes_at_its_status {
            when its_status_is_205 {
                let output = Output::AnswerToAPanic(205);
                let finish = Finish::ResetsTheContent;
                to is_followed_by_the_next_response_right_after_its_head {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 205,
                        content_length: vec!["0".to_owned()],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: String::new(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    }))
                }
            }
        }
        when the_body_is_streamed {
            let output = Output::Streamed;

            when the_handler_sets_103_and_keeps_the_body {
                let finish = Finish::KeepsTheBody(103);
                to is_answered_by_ntex_with_an_empty_500_before_the_next_response {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 500,
                        content_length: vec!["0".to_owned()],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: String::new(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    }))
                }
            }
            when the_handler_sets_101_and_keeps_the_body {
                let finish = Finish::KeepsTheBody(101);
                to carries_its_chunks_without_framing_lines_to_the_end_of_the_connection {
                    equal(Ok(ReadUpToTheNextResponse {
                        status: 101,
                        content_length: vec![],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: "first second".to_owned(),
                        next: None,
                    }))
                }
            }
        }
    }
    expect(delivered_unlike(walk, delivered)) as the_answer_of_the_middleware_of_a_function_by_its_status_and_its_body {
        let returned_by = ReturnedBy::TheAdapter;
        let statuses: &'static [u16] = &[204];
        let bodies: &'static [Produced] = Produced::ALL;
        let methods: &'static [&'static str] = &["POST"];
        let versions: &'static [Version] = &[Version::Http11, Version::Http10];
        let walk = Walk { returned_by, statuses, bodies, methods, versions };
        let delivered = ReadUpToTheNextResponse {
            status: 204,
            content_length: vec![],
            transfer_encoding: vec![],
            cache_control: vec![],
            before_the_next_status_line: String::new(),
            next: Some((200, NEXT_BODY.to_owned())),
        };

        to is_sent_without_content_and_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
        when its_status_is_304 {
            let statuses: &'static [u16] = &[304];
            let delivered = ReadUpToTheNextResponse {
                status: 304,
                content_length: vec![],
                transfer_encoding: vec![],
                cache_control: vec![],
                before_the_next_status_line: String::new(),
                next: Some((200, NEXT_BODY.to_owned())),
            };
            to is_sent_without_content_and_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
        }
        when its_status_is_205 {
            let statuses: &'static [u16] = &[205];
            let delivered = ReadUpToTheNextResponse {
                status: 205,
                content_length: vec!["0".to_owned()],
                transfer_encoding: vec![],
                cache_control: vec![],
                before_the_next_status_line: String::new(),
                next: Some((200, NEXT_BODY.to_owned())),
            };
            to is_sent_with_a_length_of_zero_and_without_content_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
        }
        when its_status_is_informational {
            let statuses: &'static [u16] = &[100, 101, 102, 103, 199];
            let delivered = ReadUpToTheNextResponse {
                status: 500,
                content_length: vec!["0".to_owned()],
                transfer_encoding: vec![],
                cache_control: vec!["no-store".to_owned()],
                before_the_next_status_line: String::new(),
                next: Some((200, NEXT_BODY.to_owned())),
            };
            to is_refused_with_the_empty_500_of_the_adapter_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
        }
        when its_status_is_200 {
            let statuses: &'static [u16] = &[200];
            let bodies: &'static [Produced] = &[Produced::Unset, Produced::WithoutASize, Produced::Empty];
            let delivered = ReadUpToTheNextResponse {
                status: 200,
                content_length: vec!["0".to_owned()],
                transfer_encoding: vec![],
                cache_control: vec![],
                before_the_next_status_line: String::new(),
                next: Some((200, NEXT_BODY.to_owned())),
            };
            to is_sent_with_a_length_of_zero_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
            when its_body_has_a_known_length {
                let bodies: &'static [Produced] = &[Produced::Sized];
                let delivered = ReadUpToTheNextResponse {
                    status: 200,
                    content_length: vec!["13".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: "asked content".to_owned(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to carries_the_body_after_its_length_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
            }
            when its_body_is_streamed {
                let bodies: &'static [Produced] = &[Produced::Streamed];
                let versions: &'static [Version] = &[Version::Http11];
                let delivered = ReadUpToTheNextResponse {
                    status: 200,
                    content_length: vec![],
                    transfer_encoding: vec!["chunked".to_owned()],
                    cache_control: vec![],
                    before_the_next_status_line: "6\r\nasked \r\n7\r\ncontent\r\n0\r\n\r\n".to_owned(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to carries_the_body_in_chunks_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                when the_request_is_http_10 {
                    let versions: &'static [Version] = &[Version::Http10];
                    let delivered = ReadUpToTheNextResponse {
                        status: 200,
                        content_length: vec![],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: "asked content".to_owned(),
                        next: None,
                    };
                    to carries_the_body_to_the_end_of_the_connection { equal(Ok(Vec::<(Cell, String)>::new())) }
                }
            }
        }
        when a_handler_of_the_application_returns_it_from_the_service_of_the_function {
            let returned_by = ReturnedBy::AHandlerOfTheApplication;
            let methods: &'static [&'static str] = &["POST", "HEAD"];

            to is_sent_without_content_and_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
            when its_status_is_304 {
                let statuses: &'static [u16] = &[304];
                let delivered = ReadUpToTheNextResponse {
                    status: 304,
                    content_length: vec![],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to is_sent_without_content_and_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
            }
            when its_status_is_informational_but_not_101 {
                let statuses: &'static [u16] = &[100, 102, 103, 199];
                let delivered = ReadUpToTheNextResponse {
                    status: 500,
                    content_length: vec!["0".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to is_answered_by_ntex_with_an_empty_500_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
            }
            when its_status_is_101 {
                let statuses: &'static [u16] = &[101];
                let bodies: &'static [Produced] = &[Produced::Unset, Produced::WithoutASize, Produced::Empty];
                let delivered = ReadUpToTheNextResponse {
                    status: 101,
                    content_length: vec![],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: None,
                };
                to switches_protocols_without_framing_lines_and_ends_the_connection { equal(Ok(Vec::<(Cell, String)>::new())) }
                when its_body_has_bytes {
                    let bodies: &'static [Produced] = &[Produced::Sized, Produced::Streamed];
                    let methods: &'static [&'static str] = &["POST"];
                    let delivered = ReadUpToTheNextResponse {
                        status: 101,
                        content_length: vec![],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: "asked content".to_owned(),
                        next: None,
                    };
                    to carries_the_body_to_the_end_of_the_connection_after_the_switch { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 101,
                            content_length: vec![],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: None,
                        };
                        to switches_protocols_without_framing_lines_and_ends_the_connection { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                }
            }
            when its_status_is_205 {
                let statuses: &'static [u16] = &[205];
                let bodies: &'static [Produced] = &[Produced::Unset, Produced::Empty];
                let delivered = ReadUpToTheNextResponse {
                    status: 205,
                    content_length: vec!["0".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to is_sent_with_a_length_of_zero_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                when its_body_has_no_size {
                    let bodies: &'static [Produced] = &[Produced::WithoutASize];
                    let methods: &'static [&'static str] = &["POST"];
                    to is_sent_with_a_length_of_zero_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 205,
                            content_length: vec![],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_without_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                }
                when its_body_has_a_known_length {
                    let bodies: &'static [Produced] = &[Produced::Sized];
                    let methods: &'static [&'static str] = &["POST"];
                    let delivered = ReadUpToTheNextResponse {
                        status: 205,
                        content_length: vec!["13".to_owned()],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: "asked content".to_owned(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    };
                    to carries_the_body_after_its_length_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 205,
                            content_length: vec!["13".to_owned()],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_with_the_length_of_the_body_alone_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                }
                when its_body_is_streamed {
                    let bodies: &'static [Produced] = &[Produced::Streamed];
                    let methods: &'static [&'static str] = &["POST"];
                    let versions: &'static [Version] = &[Version::Http11];
                    let delivered = ReadUpToTheNextResponse {
                        status: 205,
                        content_length: vec![],
                        transfer_encoding: vec!["chunked".to_owned()],
                        cache_control: vec![],
                        before_the_next_status_line: "6\r\nasked \r\n7\r\ncontent\r\n0\r\n\r\n".to_owned(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    };
                    to carries_the_body_in_chunks_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_http_10 {
                        let versions: &'static [Version] = &[Version::Http10];
                        let delivered = ReadUpToTheNextResponse {
                            status: 205,
                            content_length: vec![],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: "asked content".to_owned(),
                            next: None,
                        };
                        to carries_the_body_to_the_end_of_the_connection { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 205,
                            content_length: vec![],
                            transfer_encoding: vec!["chunked".to_owned()],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_with_chunked_coding_alone_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                        when the_request_is_http_10 {
                            let versions: &'static [Version] = &[Version::Http10];
                            let delivered = ReadUpToTheNextResponse {
                                status: 205,
                                content_length: vec![],
                                transfer_encoding: vec![],
                                cache_control: vec![],
                                before_the_next_status_line: String::new(),
                                next: Some((200, NEXT_BODY.to_owned())),
                            };
                            to is_sent_without_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                        }
                    }
                }
            }
            when its_status_is_200 {
                let statuses: &'static [u16] = &[200];
                let bodies: &'static [Produced] = &[Produced::Unset, Produced::Empty];
                let delivered = ReadUpToTheNextResponse {
                    status: 200,
                    content_length: vec!["0".to_owned()],
                    transfer_encoding: vec![],
                    cache_control: vec![],
                    before_the_next_status_line: String::new(),
                    next: Some((200, NEXT_BODY.to_owned())),
                };
                to is_sent_with_a_length_of_zero_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                when its_body_has_no_size {
                    let bodies: &'static [Produced] = &[Produced::WithoutASize];
                    let methods: &'static [&'static str] = &["POST"];
                    to is_sent_with_a_length_of_zero_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 200,
                            content_length: vec![],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_without_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                }
                when its_body_has_a_known_length {
                    let bodies: &'static [Produced] = &[Produced::Sized];
                    let methods: &'static [&'static str] = &["POST"];
                    let delivered = ReadUpToTheNextResponse {
                        status: 200,
                        content_length: vec!["13".to_owned()],
                        transfer_encoding: vec![],
                        cache_control: vec![],
                        before_the_next_status_line: "asked content".to_owned(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    };
                    to carries_the_body_after_its_length_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 200,
                            content_length: vec!["13".to_owned()],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_with_the_length_of_the_body_alone_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                }
                when its_body_is_streamed {
                    let bodies: &'static [Produced] = &[Produced::Streamed];
                    let methods: &'static [&'static str] = &["POST"];
                    let versions: &'static [Version] = &[Version::Http11];
                    let delivered = ReadUpToTheNextResponse {
                        status: 200,
                        content_length: vec![],
                        transfer_encoding: vec!["chunked".to_owned()],
                        cache_control: vec![],
                        before_the_next_status_line: "6\r\nasked \r\n7\r\ncontent\r\n0\r\n\r\n".to_owned(),
                        next: Some((200, NEXT_BODY.to_owned())),
                    };
                    to carries_the_body_in_chunks_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                    when the_request_is_http_10 {
                        let versions: &'static [Version] = &[Version::Http10];
                        let delivered = ReadUpToTheNextResponse {
                            status: 200,
                            content_length: vec![],
                            transfer_encoding: vec![],
                            cache_control: vec![],
                            before_the_next_status_line: "asked content".to_owned(),
                            next: None,
                        };
                        to carries_the_body_to_the_end_of_the_connection { equal(Ok(Vec::<(Cell, String)>::new())) }
                    }
                    when the_request_is_head {
                        let methods: &'static [&'static str] = &["HEAD"];
                        let delivered = ReadUpToTheNextResponse {
                            status: 200,
                            content_length: vec![],
                            transfer_encoding: vec!["chunked".to_owned()],
                            cache_control: vec![],
                            before_the_next_status_line: String::new(),
                            next: Some((200, NEXT_BODY.to_owned())),
                        };
                        to is_sent_with_chunked_coding_alone_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                        when the_request_is_http_10 {
                            let versions: &'static [Version] = &[Version::Http10];
                            let delivered = ReadUpToTheNextResponse {
                                status: 200,
                                content_length: vec![],
                                transfer_encoding: vec![],
                                cache_control: vec![],
                                before_the_next_status_line: String::new(),
                                next: Some((200, NEXT_BODY.to_owned())),
                            };
                            to is_sent_without_framing_lines_before_the_next_response { equal(Ok(Vec::<(Cell, String)>::new())) }
                        }
                    }
                }
            }
        }
    }
    expect(provocations_answered_otherwise()) as the_entries_provoking_the_refusals {
        to are_answered_by_the_adapter_with_the_status_of_the_refusal { equal(Vec::<(RefusalKind, Entry)>::new()) }
    }
}

/// `framing` with the number of responses that a client of HTTP/1.1 reads
/// until the server ends the connection, after it sent a POST to `/` with
/// a body of [`GIVEN`] bytes in one chunk of `framing` and then the request
/// of [`next_request`], to an
/// application under [`BODY_LIMIT`] whose route at `/` is a route of the
/// adapter whose handler unwinds, as a panic does, with
/// `std::panic::resume_unwind`, which does not call the panic hook, and
/// whose route at `/next` answers [`next_request`].
fn responses_after_a_handler_that_panicked(framing: Framing) -> (Framing, usize) {
    let bytes = sent_with(
        Call::post("/").header("host", "example.test"),
        GivenBody::Within(framing),
    );
    crate::tests::support::runtime::run(move || async move {
        let app = App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT)),
            )
            .route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            )
            .route(
                "/",
                crate::entry::plain_route::<(), (), _, _, _>(
                    crate::entry::Methods::Any,
                    |_, ()| async {
                        std::panic::resume_unwind(Box::new("the handler of the route unwinds"))
                    },
                )
                .into_route(),
            );
        let mut peer = MemoryPeer::serve(app).await;
        peer.send(&bytes);
        (framing, peer.read_to_end().await.status_lines)
    })
}

/// The answer of the handler of [`responses_after_the_reader_was_taken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Status `200` with a body of [`HeldReader`] of the size `Stream`.
    Streamed,
    /// Status `200` with a body of [`HeldReader`] of its length.
    Sized,
    /// Status `204` with a body of [`HeldReader`] of the size `Stream`.
    WithoutContent,
    /// The refusal [`crate::entry::Refusal::NotFound`], after the handler
    /// dropped the reader.
    Refused,
}

/// What the handler of [`responses_after_the_reader_was_taken`] takes of
/// the body through the reader before it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Taken {
    Nothing,
    /// The pieces of the body until it took [`PART`] bytes or the body
    /// ended.
    APart,
}

/// The chunk of a body of [`HeldReader`].
const HELD_CHUNK: &[u8] = b"held";

/// A body of a response that yields [`HELD_CHUNK`] and ends, and holds the
/// reader of the body of the request until it is dropped.
struct HeldReader {
    _reader: ntex::http::Payload,
    chunk: Option<ntex::util::Bytes>,
    size: ntex::http::body::BodySize,
}

impl ntex::http::body::MessageBody for HeldReader {
    fn size(&self) -> ntex::http::body::BodySize {
        self.size
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        std::task::Poll::Ready(self.chunk.take().map(Ok))
    }
}

/// The number of responses that a client of HTTP/1.1 reads until the server
/// ends the connection, after it sent the bytes of [`sent_with`] for a
/// request of `method` to `/` and `body`, to an application under
/// [`BODY_LIMIT`] and [`IDLE`] whose route at `/` is a route of the adapter
/// whose handler takes the reader of the body, takes `taken` of it, and
/// gives `answer`, and whose route at `/next` answers [`next_request`].
fn responses_after_the_reader_was_taken(
    answer: Answer,
    method: &'static str,
    taken: Taken,
    body: GivenBody,
) -> Result<usize, String> {
    let call = Call {
        method,
        ..Call::post("/").header("host", "example.test")
    };
    let bytes = sent_with(call, body);
    run_on(Stand::Scoped, move || async move {
        use ntex::http::body::{Body, BodySize};
        let route = crate::entry::plain_route::<(), (), ntex::http::Payload, _, _>(
            crate::entry::Methods::Any,
            move |_, mut reader: ntex::http::Payload| async move {
                let mut took = 0;
                while taken == Taken::APart && took < PART {
                    match reader.recv().await {
                        Some(Ok(piece)) => took += piece.len(),
                        Some(Err(_)) | None => break,
                    }
                }
                let held = |size| {
                    Body::from_message(HeldReader {
                        _reader: reader,
                        chunk: Some(ntex::util::Bytes::from_static(HELD_CHUNK)),
                        size,
                    })
                };
                let response = match answer {
                    Answer::Streamed => HttpResponse::Ok().body(held(BodySize::Stream)),
                    Answer::Sized => {
                        HttpResponse::Ok().body(held(BodySize::Sized(HELD_CHUNK.len() as u64)))
                    }
                    Answer::WithoutContent => {
                        HttpResponse::NoContent().body(held(BodySize::Stream))
                    }
                    Answer::Refused => {
                        drop(held);
                        return crate::entry::Reply::refused(crate::entry::Refusal::NotFound, None);
                    }
                };
                crate::entry::Reply::server_fn(
                    crate::server_fn::handlers::ChainOutput::of(response, None),
                    None,
                )
            },
        );
        let app = App::new()
            .with_config(
                ntex::web::WebAppConfig::new()
                    .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(BODY_LIMIT))
                    .set_value(crate::entry::UnreadBodyIdle(IDLE)),
            )
            .route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            )
            .route("/", route.into_route());
        let mut peer = MemoryPeer::serve(app).await;
        peer.send(&bytes);
        peer.read_to_end().await.status_lines
    })
}

/// The cells of `bodies` and of each [`Answer`], of POST and HEAD and of
/// each [`Taken`] after which a client reads another number of responses
/// than `expected` by [`responses_after_the_reader_was_taken`], each with
/// what it read.
fn answered_otherwise_after_the_reader_was_taken(
    bodies: &[GivenBody],
    expected: usize,
) -> Vec<(Answer, &'static str, Taken, GivenBody, String)> {
    let mut otherwise = Vec::new();
    for answer in [
        Answer::Streamed,
        Answer::Sized,
        Answer::WithoutContent,
        Answer::Refused,
    ] {
        for method in ["POST", "HEAD"] {
            for taken in [Taken::Nothing, Taken::APart] {
                for &body in bodies {
                    let read =
                        match responses_after_the_reader_was_taken(answer, method, taken, body) {
                            Ok(read) if read == expected => continue,
                            Ok(read) => format!("{read} responses, not {expected}"),
                            Err(failure) => failure,
                        };
                    otherwise.push((answer, method, taken, body, read));
                }
            }
        }
    }
    otherwise
}

/// The number of responses that a client of HTTP/1.1 reads until the server
/// ends the connection, after it sent the bytes of [`sent_with`] for a POST
/// to `path` and `body`, to an application whose route at `/` is a handler of
/// ntex that answers `200` without reading the body, whose route at `/next`
/// answers [`next_request`], and whose default service, that of ntex, answers
/// any other path.
fn responses_after_a_route_of_ntex_that_reads_no_body(
    path: &'static str,
    body: GivenBody,
) -> Result<usize, String> {
    let bytes = sent_with(Call::post(path).header("host", "example.test"), body);
    run_on(Stand::Scoped, move || async move {
        let app = App::new()
            .route(
                "/next",
                ntex::web::get().to(async || HttpResponse::Ok().body(NEXT_BODY)),
            )
            .route(
                "/",
                ntex::web::post().to(async || HttpResponse::Ok().build()),
            );
        let mut peer = MemoryPeer::serve(app).await;
        peer.send(&bytes);
        peer.read_to_end().await.status_lines
    })
}

lets_expect! {
    expect(answered_otherwise(&bodies, responses)) as the_entries_given_a_request_body {
        let bodies = [
            GivenBody::Short(Framing::ContentLength),
            GivenBody::Short(Framing::Chunked),
            GivenBody::Within(Framing::ContentLength),
            GivenBody::Within(Framing::Chunked),
        ];
        let responses = 2;

        to answer_the_next_request_on_the_connection {
            equal(Vec::<(Entry, AskedBy, GivenBody, String)>::new())
        }
        when it_stalls_after_its_first_piece {
            let bodies = [GivenBody::Stalled(Framing::ContentLength), GivenBody::Stalled(Framing::Chunked)];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(Entry, AskedBy, GivenBody, String)>::new())
            }
        }
        when its_declared_length_exceeds_the_limit_and_it_runs_beyond_what_ntex_decodes_ahead {
            let bodies = [GivenBody::DeclaredBeyond];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(Entry, AskedBy, GivenBody, String)>::new())
            }
        }
        when it_exceeds_the_limit_once_read_by_more_than_ntex_decodes_ahead {
            let bodies = [GivenBody::ReadBeyond];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(Entry, AskedBy, GivenBody, String)>::new())
            }
        }
    }
    expect(responses_after_a_refused_handshake(version, &bodies)) as a_refused_handshake_with_keep_alive_and_upgrade_in_its_connection_line_given_a_request_body {
        let bodies = [GivenBody::Short(Framing::ContentLength), GivenBody::Within(Framing::ContentLength)];
        when the_request_is_http_1_0 {
            let version = Version::Http10;
            to answers_the_next_request_on_the_connection {
                equal(vec![
                    (GivenBody::Short(Framing::ContentLength), Ok(2)),
                    (GivenBody::Within(Framing::ContentLength), Ok(2)),
                ])
            }
        }
        when the_request_is_http_1_1 {
            let version = Version::Http11;
            to ends_the_connection_after_its_answer {
                equal(vec![
                    (GivenBody::Short(Framing::ContentLength), Ok(1)),
                    (GivenBody::Within(Framing::ContentLength), Ok(1)),
                ])
            }
        }
    }
    expect(responses_after_a_function_that_took_a_part(&bodies, layer)) as the_streamed_answer_of_a_function_that_took_a_part_of_its_input {
        let bodies = [GivenBody::Within(Framing::ContentLength), GivenBody::Within(Framing::Chunked)];
        let layer = None;

        to leaves_the_connection_to_the_next_request {
            equal(vec![
                (GivenBody::Within(Framing::ContentLength), Ok(2)),
                (GivenBody::Within(Framing::Chunked), Ok(2)),
            ])
        }
        when a_layer_of_the_application_reencodes_the_body_of_the_answer {
            let bodies = [GivenBody::Within(Framing::ContentLength)];
            let layer = Some(Layer::Reencoding);
            to leaves_the_connection_to_the_next_request {
                equal(vec![(GivenBody::Within(Framing::ContentLength), Ok(2))])
            }
        }
        when a_layer_of_the_application_appends_to_the_body_of_the_answer {
            let bodies = [GivenBody::Within(Framing::ContentLength)];
            let layer = Some(Layer::Appending);
            to leaves_the_connection_to_the_next_request {
                equal(vec![(GivenBody::Within(Framing::ContentLength), Ok(2))])
            }
        }
        when a_layer_of_the_application_reads_the_body_of_the_answer_before_its_head {
            let bodies = [GivenBody::Within(Framing::ContentLength)];
            let layer = Some(Layer::Buffering);
            to leaves_the_connection_to_the_next_request {
                equal(vec![(GivenBody::Within(Framing::ContentLength), Ok(2))])
            }
        }
        when the_rest_stalls {
            let bodies = [GivenBody::Stalled(Framing::ContentLength), GivenBody::Stalled(Framing::Chunked)];
            to ends_the_connection_after_the_answer {
                equal(vec![
                    (GivenBody::Stalled(Framing::ContentLength), Ok(1)),
                    (GivenBody::Stalled(Framing::Chunked), Ok(1)),
                ])
            }
        }
        when the_rest_exceeds_the_limit_only_with_that_part_by_more_than_ntex_decodes_ahead {
            let bodies = [GivenBody::ReadBeyond];
            to ends_the_connection_after_the_answer { equal(vec![(GivenBody::ReadBeyond, Ok(1))]) }
        }
    }
    expect([Framing::ContentLength, Framing::Chunked].map(responses_after_a_handler_that_panicked)) as the_answer_to_a_panic_of_a_handler_given_a_request_body {
        to leaves_the_connection_to_the_next_request {
            equal([(Framing::ContentLength, 2), (Framing::Chunked, 2)])
        }
    }
    // Each answer, method and take: what becomes of the connection follows
    // from the body of the request alone.
    expect(answered_otherwise_after_the_reader_was_taken(&bodies, responses)) as the_answers_of_a_handler_that_took_the_reader_of_the_body {
        let bodies = [
            GivenBody::Short(Framing::ContentLength),
            GivenBody::Short(Framing::Chunked),
            GivenBody::Within(Framing::ContentLength),
            GivenBody::Within(Framing::Chunked),
        ];
        let responses = 2;

        to answer_the_next_request_on_the_connection {
            equal(Vec::<(Answer, &'static str, Taken, GivenBody, String)>::new())
        }
        when it_stalls_after_its_first_piece {
            let bodies = [GivenBody::Stalled(Framing::ContentLength), GivenBody::Stalled(Framing::Chunked)];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(Answer, &'static str, Taken, GivenBody, String)>::new())
            }
        }
        when it_exceeds_the_limit_by_its_declared_length_or_once_read {
            let bodies = [GivenBody::DeclaredBeyond, GivenBody::ReadBeyond];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(Answer, &'static str, Taken, GivenBody, String)>::new())
            }
        }
    }
    // The HTTP/1 service of ntex 4.8, for a body that no route of the
    // adapter holds.
    expect(responses_after_a_route_of_ntex_that_reads_no_body(path, body)) as a_route_of_ntex_that_leaves_the_body_of_its_request_unread {
        let path = "/";
        let body = GivenBody::Within(Framing::ContentLength);

        to ends_the_connection_after_its_answer { equal(Ok(1)) }
        when the_body_came_whole_with_the_head {
            let body = GivenBody::Short(Framing::ContentLength);
            to answers_the_next_request_on_the_connection { equal(Ok(2)) }
        }
        when no_route_takes_the_request {
            let path = "/absent";
            to ends_the_connection_after_its_answer { equal(Ok(1)) }
            when the_body_came_whole_with_the_head {
                let body = GivenBody::Short(Framing::ContentLength);
                to answers_the_next_request_on_the_connection { equal(Ok(2)) }
            }
        }
    }
    // No route of the adapter holds the body at this exit: what becomes of
    // the connection is what the HTTP/1 service of ntex 4.8 does.
    expect(answered_otherwise_after_the_service_of_a_function_that_took_a_part(&bodies, responses)) as the_service_of_a_function_run_by_a_handler_of_the_application_given_a_request_body {
        let bodies = [GivenBody::Short(Framing::ContentLength), GivenBody::Short(Framing::Chunked)];
        let responses = 2;

        to answer_the_next_request_on_the_connection {
            equal(Vec::<(&'static str, GivenBody, String)>::new())
        }
        when the_function_leaves_a_rest_that_the_adapter_does_not_read {
            let bodies = [
                GivenBody::Within(Framing::ContentLength),
                GivenBody::Within(Framing::Chunked),
                GivenBody::Stalled(Framing::ContentLength),
                GivenBody::Stalled(Framing::Chunked),
                GivenBody::DeclaredBeyond,
                GivenBody::ReadBeyond,
            ];
            let responses = 1;
            to end_the_connection_after_their_answer {
                equal(Vec::<(&'static str, GivenBody, String)>::new())
            }
        }
    }
}
