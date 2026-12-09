//! HTTP response types and the [`redirect`] helper.
//!
//! Hosts the response side of the integration: the [`ResponseOptions`]
//! override used from inside components/server-fns, the boxed streaming
//! HTML body type, the pipeline that renders a page into a response, and
//! the public [`redirect`] helper.

use futures::{Stream, StreamExt, stream::once};
use ntex::http::{
    HeaderMap, StatusCode,
    header::{self, HeaderName, HeaderValue},
};
use ntex::util::Bytes as NBytes;
use ntex::web::HttpResponse;
use server_fn::redirect::REDIRECT_HEADER;
use std::{
    borrow::Cow,
    io,
    sync::{Arc, Mutex, PoisonError},
};

use leptos::context::{provide_context, use_context};
use leptos::prelude::ReadValue;
use leptos::{IntoView, PrefetchLazyFn, WasmSplitManifest};
use leptos_meta::{Link, ServerMetaContextOutput};

use crate::entry::{Refusal, Reply, Selector, vary};
use crate::environment::PageRender;
use crate::owner::{Life, StreamBuilder};
use crate::render::PageSelection;
use crate::request::Request;

/// A pinned, boxed `Send` stream of HTML chunks, each an `io::Result` of
/// bytes, for application code that names such a stream.
pub type PinnedHtmlStream = std::pin::Pin<Box<dyn Stream<Item = io::Result<NBytes>> + Send>>;

/// Describes overrides for the HTTP response headers and status code.
///
/// Typically held inside a [`ResponseOptions`]. Useful for setting cookies or
/// customising the status code from a server function or a component.
#[derive(Debug, Clone, Default)]
pub struct ResponseParts {
    /// The status set for the response; the section "Status" of the rustdoc
    /// of [`ResponseOptions`] gives the responses whose status it replaces.
    pub status: Option<StatusCode>,
    /// Header fields for the response; the section "Header fields" of the
    /// rustdoc of [`ResponseOptions`] gives which of them a response carries
    /// and with which values.
    pub headers: header::HeaderMap,
}

impl ResponseParts {
    /// Inserts a header, overwriting any previous value with the same key.
    pub fn insert_header(&mut self, key: header::HeaderName, value: header::HeaderValue) {
        self.headers.insert(key, value);
    }

    /// Appends a header, leaving any header with the same key intact.
    pub fn append_header(&mut self, key: header::HeaderName, value: header::HeaderValue) {
        self.headers.append(key, value);
    }
}

/// Shared, mutable override for the outgoing HTTP response.
///
/// Injected as a context value during SSR and inside server functions so that
/// user code can change the status and headers of the response.
///
/// The section "Status" below gives the responses whose status the status
/// set here replaces, and the section "Header fields" which header fields
/// set here a response carries. Preflight rejection does not set up
/// context.
///
/// # Status
///
/// The status set here replaces the status of a page that the adapter renders
/// for the request, other than a static page that it serves from its published
/// file and other than the shell of
/// [`file_and_error_handler`](crate::file_and_error_handler) and of
/// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
/// when the status set here is `200`, which that shell answers with `404` in
/// its place, and of the response of the service of a server function that a
/// server-function handler sends, other than the answer to a panic that the
/// rustdoc of
/// [`handle_server_fns_with_context`](crate::handle_server_fns_with_context)
/// gives.
///
/// A stored file is a static page that the adapter serves from its
/// published file, or a file that
/// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
/// finds under the site root for a `GET` or `HEAD` request. The adapter
/// serves a stored file by
/// evaluating it against the conditional and range header fields of the
/// request from a base status: the status set for a static page when it
/// rendered, or the status set in the context of
/// `file_and_error_handler_with_context` for the file that it finds, and
/// `200` when none is set. The evaluation reads the `Range` of the request
/// only from the base status `200`, and its `If-Match`, `If-None-Match`,
/// `If-Modified-Since` and `If-Unmodified-Since` only from a base status of
/// success (`2xx`). From a redirection status (`3xx`), it answers a request
/// that has one of these five fields with that status and without content.
/// Otherwise it answers as it does from `200` to the fields that it reads,
/// with the base status in place of a `200`.
///
/// An informational status (`1xx`) that these rules make the status of a
/// response is not the status of a final response: the adapter answers
/// `500` in place of that response and reports the first such status in a
/// process once.
///
/// A response whose status is `204`, `205` or `304`, set here or given by
/// the evaluation of a stored file, carries no content: no byte of the body
/// of the page, of the server function or of the file follows its head, and
/// over HTTP/1.1 a `205` is sent with `Content-Length: 0` and a `204` or a
/// `304` without `Content-Length`.
///
/// In both cases the adapter drops the body of a page without polling it,
/// so a page that streams its HTML renders no more of it once its response
/// is built.
///
/// The `413` and the WebSocket handshake errors of the server-function
/// handlers, the `406` of `file_and_error_handler_with_context`, the `412`,
/// `416` and `500` that the adapter answers when the evaluation of a stored
/// file refuses the request, the `500` in place of an informational
/// status, and the `400` that the rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// gives for a request body that fails before the handler answered keep
/// their own status.
///
/// # Header fields
///
/// What becomes of a header field set here depends on its name.
///
/// The fields of the HTTP transport and of the WebSocket handshake set
/// here, `Connection`, `Keep-Alive`, `Proxy-Connection`, `TE`, `Trailer`,
/// `Transfer-Encoding`, `Upgrade`, `Content-Length` and each field whose
/// name begins with `Sec-WebSocket-`, join no response. The first such
/// field in a process is reported once. So setting `Connection: close`
/// here does not close an HTTP/1.1 connection after a page that
/// [`render_app_to_stream`](crate::render_app_to_stream) renders or after
/// the successful response of a server function: the next request on it is
/// answered.
///
/// Each other field is of one class:
///
/// | Class | Fields |
/// |---|---|
/// | content | `ETag`, `Last-Modified`, `Accept-Ranges`, `Digest`, and each field whose name begins with `Content-` and that neither the paragraph above nor another row of this table names |
/// | selection | `Content-Language`, `Content-Location`, `Content-Disposition`, `Repr-Digest` |
/// | freshness | `Cache-Control`, `Expires` |
/// | application | each other field, `Content-Security-Policy` and `Content-Security-Policy-Report-Only` among them |
///
/// Of the fields set here, a stored file, as the section "Status" defines
/// it, leaves out the content fields, and leaves out
/// `Content-Language` from a `304` and from a `206` to a request with
/// `If-Range`. When a static route serves the file of its page that has its
/// metadata, the last `Content-Type` set for the page when it rendered
/// selects the media type of that file if each byte of that value is ASCII
/// and it is a valid media type, and else the static route gives that file
/// the media type `text/html; charset=utf-8`. A static route gives the file
/// of its page that has no metadata the media type of its name. The last
/// `Content-Type` set in the context of `file_and_error_handler_with_context`
/// for the file that it finds selects the media type of that file, whatever
/// status that context set, if each byte of that value is ASCII and it is a
/// valid media type, and else that file has the media type of its name. For
/// a stored file, the answer from a redirection status to a request that has
/// one of the five fields that the section "Status" names carries no
/// `Content-Type`. The section "Status" gives the responses that the adapter
/// builds in place of the response of a stored file. The response of a render
/// of a static route that set an error status, `4xx` or `5xx`, has
/// `Content-Type: text/html; charset=utf-8` before the fields set here join
/// it. The `413`
/// and the WebSocket handshake errors of the server-function handlers, the
/// `406` of
/// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context),
/// the `412`, `416` and `500` that the adapter answers when the evaluation
/// of a stored file refuses the request, and the `500` in place
/// of an informational status leave out the content, the selection and the
/// freshness fields; the `400` for a request body that fails before the handler
/// answered carries none of the fields set here; and the `101` of a
/// WebSocket server function carries only the application fields.
///
/// A field set here that joins a response is sent in one of three ways,
/// whether or not the response has values of its own for that field:
///
/// - the last value set, in place of the values of the response:
///   `Content-Type`, `Content-Range`, `ETag`, `Last-Modified`,
///   `Content-Location`, `Content-Disposition`, `Expires`, `Location`,
///   `Retry-After`, `Age`, `Date`, `Server`, `Strict-Transport-Security`,
///   `X-Frame-Options`, `X-Content-Type-Options`,
///   `Access-Control-Allow-Origin`, `Access-Control-Allow-Credentials`,
///   `Access-Control-Max-Age`, `Cross-Origin-Opener-Policy`,
///   `Cross-Origin-Embedder-Policy` and `Cross-Origin-Resource-Policy`;
/// - each value set, in the order in which they were set, in place of the
///   values of the response: `Content-Language`, `Repr-Digest`,
///   `Accept-Ranges`, `Digest`, `Cache-Control`, `Referrer-Policy`, and the
///   other content fields whose names begin with `Content-`, `Content-Encoding`
///   and `Content-Digest` among them;
/// - each value set, in the order in which they were set, after the values
///   of the response: each other field, such as `Set-Cookie` and `Vary`.
///   The rustdoc of [`site_pkg_dir_service`](crate::site_pkg_dir_service)
///   gives where the `Accept-Encoding` that the adapter names in the `Vary`
///   of a file response goes.
///
/// In the handshake of a WebSocket server function, the status set here is an
/// input of the rule by which the service of the function decides whether it
/// switches the connection, and the headers set here are inputs of the header
/// fields of the `101`; the rustdoc of `try_into_websocket` of
/// [`NtexRequest`](crate::NtexRequest) gives both rules.
///
/// # Commit
///
/// The options are open until the adapter takes their parts, which commits
/// them. The handlers of this crate take them for the response of a page,
/// of the shell of the file fallback, of a file that
/// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
/// finds or refuses with `406`, and of a server function, and for the
/// published or inline page of a render of a static route; the service of a
/// WebSocket server function takes them for its `101`.
/// For a page other than the page of a render of a static route, the adapter
/// takes them once the first chunk of the HTML of the page is ready, or as it
/// answers in place of a page whose render stopped before that chunk was
/// ready. When the adapter drops the work of a handler other than the handler
/// of a static route before that work took them, for an error or a panic of
/// the body of the request before the handler answered, it does not take
/// them: they stay open. That chunk is ready only once each blocking resource
/// that the page created before the adapter first waited for a resource has
/// loaded. For a page that the adapter renders whole before it answers, a page
/// of a route of `SsrMode::Async`, of `render_app_async` or of
/// `render_app_async_with_context`, and for the shell of the file fallback,
/// that chunk holds the whole render of the page. A render of a static route
/// takes them for the page that it publishes or returns inline, once that
/// whole page is rendered. So a write that a page makes before that chunk is
/// ready, also with the data of such a blocking resource, is a write to open
/// options, and a write that it makes afterwards, such as in the content of
/// a `Suspense` whose resource loads once that chunk is ready, is a write to
/// committed options.
/// [`is_committed`](Self::is_committed) tells whether the options are
/// committed, and [`snapshot`](Self::snapshot) returns `None` once they are.
/// A write to committed options is not applied, and the first such write
/// in a process of each kind, a status ([`set_status`](Self::set_status)),
/// a header field ([`insert_header`](Self::insert_header) and
/// [`append_header`](Self::append_header)) or an
/// [`overwrite`](Self::overwrite), is reported once.
#[derive(Debug, Clone, Default)]
pub struct ResponseOptions(Arc<Mutex<Pending>>);

/// The state of a [`ResponseOptions`]: the parts recorded so far, or
/// committed once [`ResponseOptions::commit`] took them.
#[derive(Debug)]
enum Pending {
    Open(ResponseParts),
    Committed,
}

impl Default for Pending {
    fn default() -> Self {
        Self::Open(ResponseParts::default())
    }
}

/// The kind of a write to a [`ResponseOptions`], by which a write to
/// committed options is reported.
#[derive(Clone, Copy)]
enum Write {
    Status,
    Header,
    Overwrite,
}

impl Write {
    /// Reports a write of this kind to committed options, the first one of
    /// each kind in a process.
    fn report_late(self) {
        static STATUS: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
        static HEADER: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
        static OVERWRITE: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
        let (once, write) = match self {
            Self::Status => (&STATUS, "a status was set through `ResponseOptions`"),
            Self::Header => (&HEADER, "a header field was set through `ResponseOptions`"),
            Self::Overwrite => (&OVERWRITE, "`ResponseOptions` was overwritten"),
        };
        once.report(crate::diag::Level::Warn, || {
            format!(
                "leptos_ntex_unofficial: {write} after the adapter took its parts; the adapter \
                 does not apply it"
            )
        });
    }
}

impl ResponseOptions {
    /// Replaces the inner [`ResponseParts`] wholesale; the section "Commit"
    /// of the rustdoc of [`ResponseOptions`] gives what it does once the
    /// options are committed.
    pub fn overwrite(&self, parts: ResponseParts) {
        self.write(Write::Overwrite, |writable| *writable = parts);
    }

    /// Sets the status; the section "Status" of the rustdoc of
    /// [`ResponseOptions`] gives the responses whose status it replaces, and
    /// the section "Commit" what it does once the options are committed.
    pub fn set_status(&self, status: StatusCode) {
        self.write(Write::Status, |writable| writable.status = Some(status));
    }

    /// Inserts a header, overwriting any previous value with the same key;
    /// the section "Commit" of the rustdoc of [`ResponseOptions`] gives what
    /// it does once the options are committed.
    pub fn insert_header(&self, key: header::HeaderName, value: header::HeaderValue) {
        self.write(Write::Header, |writable| {
            writable.headers.insert(key, value);
        });
    }

    /// Appends a header, leaving any header with the same key intact; the
    /// section "Commit" of the rustdoc of [`ResponseOptions`] gives what it
    /// does once the options are committed.
    pub fn append_header(&self, key: header::HeaderName, value: header::HeaderValue) {
        self.write(Write::Header, |writable| {
            writable.headers.append(key, value);
        });
    }

    /// A copy of the parts recorded so far while the options are open;
    /// `None` once they are committed.
    pub fn snapshot(&self) -> Option<ResponseParts> {
        match &*self.lock() {
            Pending::Open(parts) => Some(parts.clone()),
            Pending::Committed => None,
        }
    }

    /// Whether the options are committed: the section "Commit" of the
    /// rustdoc of [`ResponseOptions`] gives when the adapter commits them.
    pub fn is_committed(&self) -> bool {
        matches!(&*self.lock(), Pending::Committed)
    }

    /// Commits the options and returns the parts recorded while they were
    /// open; empty parts when they were committed already.
    pub(crate) fn commit(&self) -> ResponseParts {
        match std::mem::replace(&mut *self.lock(), Pending::Committed) {
            Pending::Open(parts) => parts,
            Pending::Committed => ResponseParts::default(),
        }
    }

    /// Applies `change` to the parts of open options; for committed options,
    /// applies nothing and reports the write of `kind`.
    fn write(&self, kind: Write, change: impl FnOnce(&mut ResponseParts)) {
        let applied = match &mut *self.lock() {
            Pending::Open(parts) => {
                change(parts);
                true
            }
            Pending::Committed => false,
        };
        if !applied {
            kind.report_late();
        }
    }

    /// The state of the options, also when a panic poisoned its lock: no
    /// application code runs while it is held.
    fn lock(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The media type of the HTML that the adapter renders from a view, which
/// it holds as UTF-8: `text/html; charset=utf-8`.
pub(crate) const HTML_UTF8: mime::Mime = mime::TEXT_HTML_UTF_8;

/// The HTML of a page that the application renders, as a stream, with the
/// selection of its request. Built only by [`render_page`].
pub(crate) struct PageBody {
    stream: std::pin::Pin<Box<dyn Stream<Item = io::Result<NBytes>>>>,
    selection: PageSelection,
}

#[cfg(test)]
impl PageBody {
    /// The page whose HTML `stream` yields, rendered with `selection`.
    pub(crate) fn of(
        stream: impl Stream<Item = io::Result<NBytes>> + 'static,
        selection: PageSelection,
    ) -> Self {
        Self {
            stream: Box::pin(stream),
            selection,
        }
    }
}

impl PageBody {
    /// The fields of the request by which the page was selected, those of
    /// [`PageSelection::selected_by`].
    pub(crate) fn selected_by(&self) -> &'static [Selector] {
        self.selection.selected_by()
    }

    /// The response that streams the page: `200`, with the `Content-Type`
    /// [`HTML_UTF8`].
    pub(crate) fn into_response(self) -> HttpResponse {
        HttpResponse::Ok()
            .content_type(HTML_UTF8.as_ref())
            .streaming(self.stream)
    }
}

/// Renders a page of `app_fn` for `selection` into a reply whose body
/// streams its HTML, with the parts of `res_options`, which it commits once
/// the first chunk of the page was rendered or the life of the page stopped,
/// and with the status that `status` makes of the status set there. When
/// the life stops before that chunk, the reply is the refusal that
/// [`Refusal::stopped`] gives for the cause of the stop, without those parts.
///
/// It takes the steps of `ExtendResponse::from_app` of
/// `leptos_integration_utils` 0.8.8 in a [`Life`] of `scope`. The
/// `crossorigin` attribute of each prefetch link that it registers is
/// `anonymous`, where `from_app` writes
/// `use_nonce().map(|n| n.to_string()).unwrap_or_default()`. The
/// `modulepreload` link also carries the nonce of the page, as `use_nonce()`
/// returns it, in its `nonce` attribute, which `from_app` does not write, so
/// that a policy whose `script-src` allows scripts by nonce allows the
/// preload. `Link` of `leptos_meta` 0.8.6 has no `nonce` property, so the
/// attribute is spread onto it, and a build with `--cfg erase_components`
/// drops it. The response
/// is built in [`Life::work`], and the reply holds a handle of the life;
/// [`Life`] says when the Owner of the page is cleaned up. `from_app` of
/// 0.8.8 cleans it up after the last item of the body stream.
#[allow(
    clippy::too_many_arguments,
    reason = "render::page passes each part of the page that it renders"
)]
pub(crate) async fn render_page<IV>(
    app_fn: impl FnOnce() -> IV + Send + 'static,
    meta_context: ServerMetaContextOutput,
    additional_context: impl FnOnce() + Send + 'static,
    res_options: ResponseOptions,
    stream_builder: StreamBuilder<IV>,
    selection: PageSelection,
    status: fn(Option<StatusCode>) -> Option<StatusCode>,
    scope: crate::request::ScopeOfLives,
) -> Reply
where
    IV: IntoView + 'static,
{
    let (life, stream, sc) = Life::rendering(
        app_fn,
        additional_context,
        stream_builder,
        !selection.islands_navigation(),
        Some(scope),
    );
    let built = life
        .work(async move {
            let prefetches = PrefetchLazyFn::default();
            #[allow(
                clippy::disallowed_methods,
                reason = "the lazy routes of the page register their prefetches in this context, which the page reads below"
            )]
            provide_context(prefetches.clone());

            let stream = stream.await.ready_chunks(32).map(|n| n.join(""));

            while let Some(pending) = sc.await_deferred() {
                pending.await;
            }

            if let Some(prefetches) = prefetches.0.try_read_value().filter(|p| !p.is_empty()) {
                use leptos::prelude::*;

                if let Some(manifest) =
                    use_context::<WasmSplitManifest>().and_then(|m| m.0.try_read_value())
                {
                    let (pkg_path, manifest, wasm_split_file) = &*manifest;

                    let all_prefetches = prefetches
                        .iter()
                        .flat_map(|key| manifest.get(*key).into_iter().flatten());

                    for module in all_prefetches {
                        // to_html() on leptos_meta components registers them with the meta
                        // context, rather than returning HTML directly
                        _ = view! {
                            <Link
                                rel="preload"
                                href=format!("{pkg_path}/{module}.wasm")
                                as_="fetch"
                                type_="application/wasm"
                                crossorigin="anonymous"
                            />
                        }
                        .to_html();
                    }
                    #[allow(
                        clippy::disallowed_methods,
                        reason = "the modulepreload link below carries the nonce of the page"
                    )]
                    let nonce = leptos::nonce::use_nonce();
                    _ = view! {
                        <Link rel="modulepreload" href=format!("{pkg_path}/{wasm_split_file}") crossorigin="anonymous" {..} nonce=nonce/>
                    }
                    .to_html();
                }
            }

            let mut stream = Box::pin(meta_context.inject_meta_context(stream).await.then({
                let sc = Arc::clone(&sc);
                move |chunk| {
                    let sc = Arc::clone(&sc);
                    async move {
                        while let Some(pending) = sc.await_deferred() {
                            pending.await;
                        }
                        chunk
                    }
                }
            }));

            // wait for the first chunk of the stream, then set the status and headers
            let first_chunk = stream.next().await.unwrap_or_default();

            PageBody {
                stream: Box::pin(
                    once(async move { first_chunk })
                        .chain(stream)
                        .map(|chunk| Ok::<NBytes, io::Error>(NBytes::from(chunk))),
                ),
                selection,
            }
        })
        .await;
    let mut parts = res_options.commit();
    match built {
        Ok(body) => {
            parts.status = status(parts.status);
            Reply::page(body, parts).owned_by(life)
        }
        Err(cause) => Reply::refused(Refusal::stopped(cause), None),
    }
}

/// The value of the `Accept` field of a request whose header fields are
/// `headers`: each of its field lines, in their order, decoded by
/// `String::from_utf8_lossy`, joined with `", "`; `None` when it has no line.
pub(crate) fn accept(headers: &HeaderMap) -> Option<Cow<'_, str>> {
    let mut lines = headers
        .get_all(header::ACCEPT)
        .map(|line| String::from_utf8_lossy(line.as_bytes()));
    let first = lines.next()?;
    Some(lines.fold(first, |joined, line| {
        Cow::Owned(format!("{joined}, {line}"))
    }))
}

/// Whether the field line `line` of `Accept` has a member that
/// [`names_html`].
pub(crate) fn accept_header_includes_html(line: &str) -> bool {
    let mut rest = Some(line);
    std::iter::from_fn(|| {
        let (html, after) = names_html(rest?);
        rest = after;
        Some(html)
    })
    .any(|html| html)
}

/// Whether the member of a field line of `Accept` at the start of `text` is
/// the media range `text/html` in any case, with parameters of the grammar
/// of RFC 9110 §5.6.6, whose first `q` parameter, if any, is not a weight of
/// zero; and the text after the comma that ends the member, if any: the
/// first comma outside the quoted strings of its parameters, or, where the
/// member leaves that grammar, the first comma from that place on.
fn names_html(text: &str) -> (bool, Option<&str>) {
    let bytes = text.as_bytes();
    let mut at = text.find([';', ',']).unwrap_or(text.len());
    let html = text[..at]
        .trim_matches([' ', '\t'])
        .eq_ignore_ascii_case("text/html");
    let mut weight = None;
    while bytes.get(at) == Some(&b';') {
        at = after_whitespace(text, at + 1);
        if matches!(bytes.get(at), None | Some(b';' | b',')) {
            continue;
        }
        match parameter(&text[at..]) {
            Ok((name, value, length)) => {
                if weight.is_none() && name.eq_ignore_ascii_case("q") {
                    weight = Some(value);
                }
                at += length;
            }
            Err(error) => return (false, after_comma(text, at + error)),
        }
    }
    // A `q` in which `Qvalue::parse` reads no weight counts as no `q`.
    let html = html
        && weight.is_none_or(|weight| {
            crate::config::Qvalue::parse(&weight).is_none_or(|q| !q.refuses())
        });
    (html, after_comma(text, at))
}

/// The name and the value of the parameter at the start of `text`, a token,
/// `=`, and a token or a quoted string, and the length of the parameter with
/// the whitespace after it up to the `;` or `,` or end of `text` that follows;
/// otherwise the place in `text` where it leaves that grammar.
fn parameter(text: &str) -> Result<(&str, Cow<'_, str>, usize), usize> {
    let name = token_length(text);
    if name == 0 || text.as_bytes().get(name) != Some(&b'=') {
        return Err(name);
    }
    let start = name + 1;
    let (value, end) = if text[start..].starts_with('"') {
        let (value, length) = quoted_string(&text[start..]).ok_or(start)?;
        (Cow::Owned(value), start + length)
    } else {
        match token_length(&text[start..]) {
            0 => return Err(start),
            length => (Cow::Borrowed(&text[start..start + length]), start + length),
        }
    };
    let end = after_whitespace(text, end);
    match text.as_bytes().get(end) {
        None | Some(b';' | b',') => Ok((&text[..name], value, end)),
        Some(_) => Err(end),
    }
}

/// The text of the quoted string of RFC 9110 §5.6.4 at the start of `text`,
/// with each quoted pair replaced by the character that it escapes, and its
/// length; `None` when `text` does not close it.
fn quoted_string(text: &str) -> Option<(String, usize)> {
    let mut value = String::new();
    let mut characters = text.char_indices().skip(1);
    while let Some((at, character)) = characters.next() {
        match character {
            '\\' => value.push(characters.next()?.1),
            '"' => return Some((value, at + 1)),
            character => value.push(character),
        }
    }
    None
}

/// The length of the longest prefix of `text` that is a token of RFC 9110
/// §5.6.2.
fn token_length(text: &str) -> usize {
    text.char_indices()
        .find(|&(at, character)| !crate::field::is_token(&text[at..at + character.len_utf8()]))
        .map_or(text.len(), |(at, _)| at)
}

/// The place of the first character of `text` at or after `at` that is not
/// a space or a horizontal tab.
fn after_whitespace(text: &str, at: usize) -> usize {
    text[at..]
        .find(|character| character != ' ' && character != '\t')
        .map_or(text.len(), |offset| at + offset)
}

/// The text after the first comma of `text` at or after `at`, if any.
fn after_comma(text: &str, at: usize) -> Option<&str> {
    text[at..].find(',').map(|offset| &text[at + offset + 1..])
}

/// What a call of [`redirect`] writes besides the `Location`, by its context
/// and the request.
#[derive(Clone, Copy)]
enum Redirection {
    /// The status `302 Found`, in the contexts of a page.
    Page,
    /// `Accept` in the `Vary` and the status `302 Found`, for a request that
    /// accepts HTML.
    Html,
    /// `Accept` in the `Vary` and [`REDIRECT_HEADER`], for another request.
    NotHtml,
}

/// Asks for a redirect to `path` through the [`ResponseOptions`] of the
/// current reactive context.
///
/// A call needs a [`Request`] and a [`ResponseOptions`] in that context.
///
/// In the contexts of a page that the adapter renders, a call writes to the
/// options `path` as their `Location`, in place of a `Location` set there,
/// and the status `302 Found`, whatever the `Accept` of the request is; it
/// writes no `Vary` and no [`REDIRECT_HEADER`]. The adapter provides this
/// function to each such page as the server redirect of `leptos_router`, the
/// function of its
/// [`provide_server_redirect`](leptos_router::components::provide_server_redirect).
///
/// In any other context, as in a server function that a server-function
/// handler of the adapter runs, a call writes to the options:
///
/// - `path` as their `Location`, in place of a `Location` set there;
/// - `Accept` in their `Vary`, unless an ASCII line of `Vary` set there
///   already has `Accept`, in any case, or `*` among its comma-separated
///   members;
/// - the status `302 Found`, when the `Accept` of the request, read over
///   each of its field lines, has a member whose media range is
///   `text/html`, in any case, and that a weight of zero does not refuse;
///   otherwise no status, and the field [`REDIRECT_HEADER`],
///   `serverfnredirect`, with an empty value.
///
/// On each field line, a member whose parameters keep to the grammar of
/// RFC 9110 §5.6.6 ends at the first comma outside the quoted strings that
/// are their values, or at the end of the line; a member that leaves that
/// grammar, as at a quote that its line does not close, has no media range
/// and ends at the first comma from the place where it leaves the grammar,
/// or at the end of the line.
/// `text/html+json`, `text/*` and `*/*` are not `text/html`, and a request
/// without `Accept` has no member.
///
/// The sections "Status" and "Header fields" of the rustdoc of
/// [`ResponseOptions`] give the responses that carry what a call wrote, and
/// its section "Commit" what becomes of a call once the adapter took the
/// options.
///
/// A call does not check where `path` leads. The `Location` that it writes is
/// `path` as given, which can name another origin than that of the request,
/// as `https://other.test/` and `//other.test/` do, and the rule of the
/// section "Form redirect" of the rustdoc of
/// [`get_server_fn_service`](crate::get_server_fn_service) does not apply to
/// it. An application that takes `path` from a request, such as from a
/// `?next=` parameter, checks it before the call.
///
/// A call reports a warning and writes nothing when the context lacks the
/// [`Request`] or the [`ResponseOptions`], when `path` is not a valid value
/// of a header field, as with a line break in it, or when
/// [`Request::with`] returns an error for the request, as the section
/// "Errors" of its rustdoc gives.
pub fn redirect(path: &str) {
    if let (Some(req), Some(res)) = (use_context::<Request>(), use_context::<ResponseOptions>()) {
        // The path is app-controlled (e.g. `<Redirect>` or a `?next=`
        // parameter) and may contain bytes that are not valid in an HTTP
        // header value (CR, LF, NUL, other control bytes). `from_str`
        // rejecting those is what prevents header injection — but turning
        // that rejection into a panic would let a crafted redirect target
        // abort the request handler. Degrade gracefully instead, matching
        // the conservative `NtexServerResponse::redirect` sibling.
        let Ok(location) = HeaderValue::from_str(path) else {
            crate::diag::report(crate::diag::Level::Warn, || {
                "redirect() called with a path that is not a valid header value; Location not set."
                    .to_owned()
            });
            return;
        };
        let redirection = match use_context::<PageRender>() {
            Some(_) => req.with(|_| Redirection::Page),
            None => req.with(|http| {
                if http.headers().get_all(header::ACCEPT).any(|line| {
                    accept_header_includes_html(&String::from_utf8_lossy(line.as_bytes()))
                }) {
                    Redirection::Html
                } else {
                    Redirection::NotHtml
                }
            }),
        };
        let Ok(redirection) = redirection else {
            crate::diag::report(crate::diag::Level::Warn, || {
                "redirect() could not access the current request scope".to_owned()
            });
            return;
        };
        match redirection {
            Redirection::Page => {}
            Redirection::Html | Redirection::NotHtml => {
                res.write(Write::Header, |parts| {
                    vary(&mut parts.headers, Selector::Accept)
                });
            }
        }
        res.insert_header(header::LOCATION, location);
        match redirection {
            Redirection::Page | Redirection::Html => res.set_status(StatusCode::FOUND),
            Redirection::NotHtml => res.insert_header(
                HeaderName::from_static(REDIRECT_HEADER),
                HeaderValue::from_static(""),
            ),
        }
    } else {
        crate::diag::report(crate::diag::Level::Warn, || {
            "Couldn't retrieve either Parts or ResponseOptions while trying to redirect()."
                .to_owned()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos::prelude::Owner;
    use lets_expect::lets_expect;

    // Whether a field line of `Accept` names `text/html`; the leaves of the
    // grammar of its members are in `response_specs.rs`.
    lets_expect! {
        expect(accept_header_includes_html(accept)) as html_acceptance {
            let accept = "text/html";

            to accepts_a_plain_html_range { be_true }

            when the_html_range_carries_a_charset {
                let accept = "text/html; charset=utf-8";
                to accepts_html { be_true }
            }

            when html_appears_among_several_ranges {
                let accept = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
                to accepts_html { be_true }
            }

            when html_is_refused_and_only_non_html_remains {
                let accept = "text/html;q=0, application/json";
                to does_not_accept_html { be_false }
            }

            when the_range_is_a_different_media_type {
                let accept = "application/json";
                to does_not_accept_html { be_false }
            }

            // type == text, subtype != html: only the SUBTYPE guard fires.
            // The `application/json` case above has BOTH type and subtype
            // differ, so it cannot tell `type != text || subtype != html`
            // apart from `&&` — this text/non-html range is the one that can.
            when the_range_is_text_but_not_html {
                let accept = "text/plain";
                to does_not_accept_html { be_false }
            }

            when the_value_only_contains_an_html_substring {
                let accept = "application/x-text/html-fake";
                to does_not_accept_html { be_false }
            }

            when the_range_is_a_wildcard {
                let accept = "*/*";
                to does_not_accept_html { be_false }
            }

            when the_html_range_uses_uppercase_letters {
                let accept = "TEXT/HTML";
                to accepts_html_case_insensitively { be_true }
            }

            when html_is_not_the_first_range {
                let accept = "application/json, text/html";
                to scans_every_range_and_accepts_html { be_true }
            }

            when a_refused_html_range_precedes_an_accepted_one {
                let accept = "text/html;q=0, text/html";
                to keeps_scanning_past_the_refused_range { be_true }
            }

            when a_trailing_comma_leaves_an_empty_range {
                let accept = "text/html,";
                to ignores_the_empty_range_and_accepts_html { be_true }
            }

            when the_accept_header_is_empty {
                let accept = "";
                to does_not_accept_html { be_false }
            }

            when the_accept_header_is_only_whitespace {
                let accept = "   ";
                to does_not_accept_html { be_false }
            }
        }
    }

    // ----- redirect(): reactive-context presence and Accept-header specs ---
    // `redirect()` has three characteristics of its own, independent of
    // `accept_header_includes_html`'s parser spec above (which covers
    // the STRING PARSING of an Accept value once one is in hand):
    //   1. reactive-context presence: both Request and ResponseOptions
    //      present (the only state that can do anything) vs. either/both
    //      missing (the `else` branch: warn and no-op);
    //   2. Accept-header presence: present-and-parseable vs. ABSENT
    //      (`accept` is `None`) vs. present-but-NOT-valid-UTF-8 (decoded
    //      with U+FFFD, which names no media range) — both of the latter
    //      are "does not accept html", so a client redirect header is
    //      emitted rather than a raw 302;
    //   3. within "context present", whether the resolved accepts-html verdict
    //      is true or false, driving 302-vs-REDIRECT_HEADER.
    // The oracle is the full observable outcome (Location + status +
    // REDIRECT_HEADER presence), not just one field, so a wrong `Location`
    // that happens to pick the same status can't slip through.

    /// Which of the two reactive-context values (`Request`, `ResponseOptions`)
    /// are provided to the `Owner` running `redirect()`.
    enum ContextSetup {
        Both,
        OnlyResponseOptions,
    }

    /// The observable outcome of one `redirect()` call: the `Location` header
    /// value (if any), the overridden status (if any), and whether the
    /// client-redirect header was set. `None`/`false` for all three is the
    /// "no-op" outcome of the missing-context branch.
    #[derive(Debug, PartialEq)]
    struct RedirectOutcome {
        location: Option<String>,
        status: Option<StatusCode>,
        redirect_header_present: bool,
    }

    /// Executes redirect against the actual ResponseOptions supplied to context.
    /// Missing-ResponseOptions behavior is a separate completion contract below.
    fn redirect_outcome(ctx: ContextSetup, accept: Option<&HeaderValue>) -> RedirectOutcome {
        let _scope = crate::RequestScope::new();
        let mut req_builder = ntex::web::test::TestRequest::with_uri("/");
        if let Some(accept) = accept {
            req_builder = req_builder.header(header::ACCEPT, accept.clone());
        }
        let http_req = req_builder.to_http_request();

        let owner = Owner::new();
        let res_options = ResponseOptions::default();
        owner.with(|| {
            match ctx {
                ContextSetup::Both => {
                    provide_context(crate::request::Request::new(&http_req));
                    provide_context(res_options.clone());
                }
                ContextSetup::OnlyResponseOptions => {
                    provide_context(res_options.clone());
                }
            }

            redirect("/target");
        });

        let parts = res_options
            .snapshot()
            .expect("redirect leaves the options open");
        RedirectOutcome {
            location: crate::tests::support::http::field(&parts.headers, header::LOCATION),
            status: parts.status,
            redirect_header_present: parts
                .headers
                .contains_key(HeaderName::from_static(REDIRECT_HEADER)),
        }
    }

    lets_expect! {
        expect(redirect_outcome(ctx, accept.as_ref())) as contextual_redirect {
            // Default: both contexts present, Accept accepts html -> 302 + Location.
            let ctx = ContextSetup::Both;
            let accept: Option<HeaderValue> = Some(HeaderValue::from_static("text/html"));

            to sets_location_and_a_302_for_an_html_accepting_client {
                equal(RedirectOutcome {
                    location: Some("/target".to_string()),
                    status: Some(StatusCode::FOUND),
                    redirect_header_present: false,
                })
            }

            when the_client_does_not_accept_html {
                let accept: Option<HeaderValue> = Some(HeaderValue::from_static("application/json"));
                to sets_location_and_the_client_redirect_header_instead_of_a_302 {
                    equal(RedirectOutcome {
                        location: Some("/target".to_string()),
                        status: None,
                        redirect_header_present: true,
                    })
                }
            }

            // `accept` is `None` — the absent state, distinct from a
            // present-but-unparseable value below. It does not accept html,
            // like an Accept header that refuses it.
            when the_accept_header_is_absent {
                let accept: Option<HeaderValue> = None;
                to treats_a_missing_accept_header_as_not_accepting_html {
                    equal(RedirectOutcome {
                        location: Some("/target".to_string()),
                        status: None,
                        redirect_header_present: true,
                    })
                }
            }

            // Present, but its bytes are not valid UTF-8, so `accept` gives
            // U+FFFD in their place, which parses as no media range — the
            // same outcome as "absent" above. A byte `>= 0x80` is a VALID
            // header-value byte (only control bytes are rejected) but is
            // never valid UTF-8 on its own, so `HeaderValue::from_bytes`
            // accepts it.
            when the_accept_header_is_present_but_not_valid_utf8 {
                let accept: Option<HeaderValue> =
                    Some(HeaderValue::from_bytes(&[0xFF, 0xFE]).unwrap());
                to treats_a_non_utf8_accept_header_as_not_accepting_html {
                    equal(RedirectOutcome {
                        location: Some("/target".to_string()),
                        status: None,
                        redirect_header_present: true,
                    })
                }
            }

            // Reactive-context-presence axis: `redirect()` requires BOTH a
            // `Request` and a `ResponseOptions` in context; any state short of
            // "both" takes the `else` (warn-and-no-op) branch. Each state
            // below observes the actual supplied ResponseOptions.


            when the_reactive_context_is_missing_the_request {
                let ctx = ContextSetup::OnlyResponseOptions;
                to performs_no_side_effect {
                    equal(RedirectOutcome {
                        location: None,
                        status: None,
                        redirect_header_present: false,
                    })
                }
            }


        }
    }
    // A panic of `redirect` prints nothing, so that the leaf reports it as
    // its assertion alone.
    fn redirect_without_response_context(request_present: bool) {
        let _scope = crate::RequestScope::new();
        let owner = Owner::new();
        owner.with(|| {
            if request_present {
                let request = ntex::web::test::TestRequest::get().to_http_request();
                provide_context(crate::request::Request::new(&request));
            }
            crate::tests::support::panics::quiet(|| redirect("/target"));
        });
    }
    lets_expect! {
        expect(redirect_without_response_context(request_present)) as redirect_without_response_options {
            let request_present = true;
            to not_panic
            when the_request_is_also_absent {
                let request_present = false;
                to not_panic
            }
        }
    }
}

#[cfg(test)]
#[path = "response_specs.rs"]
mod specs;
