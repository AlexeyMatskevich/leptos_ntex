//! Static file serving: the `site_pkg_dir` service, the
//! [`file_and_error_handler`] fallback route, and `serve`, through which
//! they and the static routes serve a stored file.

use leptos::{IntoView, config::LeptosOptions, context::provide_context};
use leptos_meta::ServerMetaContext;
use ntex::http::{
    Method, StatusCode,
    header::{self, ContentEncoding, HeaderValue},
};
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::entry::{Admission, Refusal, Reply};
use crate::fs_boundary::{OpenFault, RootCell, SiteRoot};
use crate::render::{async_stream_builder, provide_contexts};
use crate::response::{ResponseOptions, ResponseParts};
use or_poisoned::OrPoisoned;

/// Creates a file-serving ntex scope for the
/// `options.site_pkg_dir` directory under `options.site_root`, which it
/// opens as the section "Static routes and deployment" of
/// [the crate documentation](crate) says.
///
/// Handy for registering the JS/WASM/CSS assets produced by `cargo-leptos`:
///
/// ```no_run
/// use ntex::web::App as NtexApp;
/// use leptos::config::LeptosOptions;
/// use leptos_ntex_unofficial::site_pkg_dir_service;
///
/// # fn example(options: LeptosOptions) {
/// let _app = NtexApp::new()
///     .state(options.clone())
///     .service(site_pkg_dir_service::<ntex::web::DefaultError>(&options));
/// # }
/// ```
///
/// For a `GET` or `HEAD` request whose `Accept-Encoding` gives `identity` no
/// explicit weight, the `.br` / `.gz` siblings of a file that it allows are
/// looked for. File responses are still
/// built with [`ntex_files::NamedFile`], so MIME, ETag, Last-Modified,
/// ranges, and streaming remain provided by `ntex-files`. For a `GET` or
/// `HEAD` request, the adapter evaluates request preconditions before
/// ranges, including HEAD and If-Range semantics.
///
/// The `Content-Encoding` of a sibling is sent with a response for the file
/// that carries the bytes of the sibling or a part of them, and with the
/// response to HEAD that stands for such a response. The other responses
/// for the file do not carry it: a response whose status is `204`, `205` or
/// `304`, a redirection without content, and the `400`, `412`, `416` and
/// `500` that the adapter answers when the evaluation of a stored file
/// refuses the request. The section "Status" of the rustdoc of
/// [`ResponseOptions`] gives the statuses of the responses for a file that
/// [`file_and_error_handler_with_context`] finds for a `GET` or `HEAD`
/// request. [`file_and_error_handler`] and
/// [`file_and_error_handler_with_context`] serve the files that they find
/// for such a request by the same rules.
///
/// The `Vary` of each of these responses, and of the `406` to a request
/// that accepts neither the file nor a sibling, names `Accept-Encoding`, in
/// any case, or `*`: the adapter names `Accept-Encoding` after the members
/// of `Vary` that the context of `file_and_error_handler_with_context` sets
/// for the response, unless one of those members is `Accept-Encoding`, in
/// any case, or `*`.
///
/// # Methods other than `GET` and `HEAD`
///
/// The routes of the scope take a request of every method whose path matched
/// a resource of the scope: a tail match of the path after the name of the
/// served directory, or the empty pattern after that name. The route of the
/// empty pattern answers `GET` and `HEAD` with `404 Not Found`. The handlers
/// of the routes answer a request whose method is neither `GET` nor `HEAD`
/// with `405 Method Not Allowed` and the field `Allow: GET, HEAD`. The
/// rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says what each route does with the body of an HTTP/1 request that nothing
/// reads, and what it answers when that body fails before its handler
/// answered, and the section "Runtime and context" of the documentation of
/// the crate what a panic of that body does.
pub fn site_pkg_dir_service<Err>(options: &LeptosOptions) -> ntex::web::Scope<Err>
where
    Err: ErrorRenderer,
{
    // The directory that `site_pkg_dir` names, without a `/` at either end.
    let pkg_segment = options.site_pkg_dir.trim_matches('/');
    let prefix = format!("/{pkg_segment}");
    // The number of path segments between the site root and the served
    // directory, where the names of a request start.
    let depth = prefix
        .split('/')
        .filter(|segment| !segment.is_empty())
        .count();
    let dir = PathBuf::from(&*options.site_root).join(pkg_segment);
    // The served directory, which the first request that resolves it keeps
    // for the requests after it.
    let canon_root: Arc<RootCell> = Arc::default();
    let scope = ntex::web::scope(prefix);
    let route = crate::entry::plain_route::<Err, _, _, _>(
        crate::entry::Methods::GetAndHead,
        move |req: HttpRequest, ()| {
            let dir = dir.clone();
            let canon_root = canon_root.clone();
            async move {
                let raw_path = package_tail(&req).to_owned();
                let encodings = accepted_encodings(&req);
                match look_up(canon_root, &dir, raw_path, depth, encodings).await {
                    Asset::Found(opened) => serve(opened.file, opened.coding, &req, None),
                    Asset::Missing => Reply::refused(Refusal::NotFound, None),
                    Asset::NotAcceptable => Reply::refused(Refusal::NotAcceptable, None),
                    Asset::Failed(error) => unserved(&req, &dir, &error),
                }
            }
        },
    );
    // The path of the directory itself names no file.
    let directory = crate::entry::plain_route::<Err, _, _, _>(
        crate::entry::Methods::GetAndHead,
        |_: HttpRequest, ()| async { Reply::refused(Refusal::NotFound, None) },
    );
    scope
        .service(crate::entry::resource(
            &format!("/{{{PACKAGE_TAIL}}}*"),
            vec![route],
            crate::entry::Unlisted::MethodNotAllowed,
        ))
        .service(crate::entry::resource(
            "",
            vec![directory],
            crate::entry::Unlisted::MethodNotAllowed,
        ))
}

/// The name of the tail match of a resource of [`site_pkg_dir_service`].
const PACKAGE_TAIL: &str = "tail";

/// The percent-encoded part of the path of `req` that the tail match of a
/// resource of [`site_pkg_dir_service`] took: the last parameter named
/// [`PACKAGE_TAIL`] in the match of `req`. ntex-router 1.1.0 appends the
/// parameters of each scope and resource of a match in the order in which
/// they match, so a scope around the package scope with a parameter of that
/// name puts its own before the one of the resource.
fn package_tail(req: &HttpRequest) -> &str {
    req.match_info()
        .iter()
        .filter(|(name, _)| *name == PACKAGE_TAIL)
        .last()
        .map_or("", |(_, value)| value)
}

/// A [`Route`] for requests of every method. The file that it answers for is
/// the one matching the request URI in the directory of `options.site_root`,
/// which it opens as the section "Static routes and deployment" of [the crate
/// documentation](crate) says, and the shell that it renders is `shell`, with
/// a `404 Not Found` status, other than to a request to which that section
/// gives the answer without the shell. That section also gives the path that
/// the Leptos router of the shell reads. The section "Methods" of the
/// documentation of [`file_and_error_handler_with_context`] gives to which
/// request it answers for the file, to which with the shell and to which
/// otherwise. It is the route of [`file_and_error_handler_with_context`] with
/// an `additional_context` that does nothing.
///
/// Useful as a catch-all after route registration:
///
/// ```no_run
/// use ntex::web::App as NtexApp;
/// use leptos_ntex_unofficial::file_and_error_handler;
/// use leptos::config::LeptosOptions;
/// # use leptos::prelude::*;
/// # fn shell(_: LeptosOptions) -> impl IntoView { "" }
///
/// # fn example(options: LeptosOptions) {
/// let _app = NtexApp::new()
///     .state(options)
///     .route("/{tail}*", file_and_error_handler::<_, ntex::web::DefaultError>(shell));
/// # }
/// ```
///
/// # Routing pattern
///
/// Register with the ntex tail pattern **`/{tail}*`**, not actix-web's
/// `/{tail:.*}`. In ntex, `{name:.*}` matches only a *single* path segment, so
/// `/{tail:.*}` would return `404` for every nested request — `/assets/app.css`,
/// `/.well-known/acme-challenge/<token>`, a client-side-routed deep link —
/// before this handler ever runs. `{tail}*` is ntex's cross-segment tail match
/// and is required for this catch-all to see nested paths.
///
/// # Application state
///
/// The route reads `LeptosOptions` from the state that the application
/// registers with [`App::state`](ntex::web::App::state). When they are not
/// there, it answers `500` with an empty body, and an error about the
/// missing options is written to stderr once per process.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn file_and_error_handler<IV, Err>(
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Route<Err>
where
    IV: IntoView + 'static,
    Err: ErrorRenderer,
{
    file_and_error_handler_with_context(|| {}, shell)
}

pub(crate) struct OpenedStaticFile {
    file: ntex_files::NamedFile,
    coding: Coding,
}

/// How the file that a response serves was chosen among the files stored
/// for its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Coding {
    /// The path has one file; `Accept-Encoding` was not read.
    NotNegotiated,
    /// `Accept-Encoding` selected the file itself.
    Identity,
    /// `Accept-Encoding` selected the precompressed sibling of the file.
    Precompressed(Precompressed),
}

impl Coding {
    /// Whether `Accept-Encoding` selected the file.
    pub(crate) fn negotiated(self) -> bool {
        match self {
            Self::NotNegotiated => false,
            Self::Identity | Self::Precompressed(_) => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct AcceptedEncodings {
    /// Effective q-weight the client gave `br` — `Some` only when accepted
    /// (an explicit token or the `*` wildcard, with q > 0).
    br: Option<f32>,
    /// Effective q-weight the client gave `gzip` (same rules as `br`).
    gzip: Option<f32>,
    identity: bool,
    /// Adapter policy: an explicit identity weight competes with compressed
    /// codings. An unspecified weight leaves identity as a fallback, unless
    /// the wildcard excludes it with `*;q=0`.
    identity_q: Option<f32>,
}

/// A precompressed sibling variant of a static file (`<file>.br` /
/// `<file>.gz`) and the response metadata serving it implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Precompressed {
    Br,
    Gzip,
}

impl Precompressed {
    /// The on-disk sibling extension probed next to the plain file.
    fn extension(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gz",
        }
    }

    fn content_encoding(self) -> ContentEncoding {
        match self {
            Self::Br => ContentEncoding::Br,
            Self::Gzip => ContentEncoding::Gzip,
        }
    }

    /// The `Content-Encoding` header value sent with the variant.
    fn header_value(self) -> &'static str {
        match self {
            Self::Br => "br",
            Self::Gzip => "gzip",
        }
    }
}

/// The accepted precompressed variants, most preferred first: ordered by the
/// client's q-weight (RFC 9110 §12.4.2), descending — a client sending
/// `gzip;q=1, br;q=0.1` gets gzip even though a brotli sibling exists. An
/// equal weight tie-breaks to `br` before `gzip` (the smaller transfer).
/// Refused (`q=0`) and unmentioned encodings are absent.
fn precompressed_preference(encodings: AcceptedEncodings) -> Vec<Precompressed> {
    let mut weighted: Vec<(f32, Precompressed)> = Vec::with_capacity(2);
    if let Some(q) = encodings.br {
        weighted.push((q, Precompressed::Br));
    }
    if let Some(q) = encodings.gzip {
        weighted.push((q, Precompressed::Gzip));
    }
    // Stable sort: on an equal q the push order above (br first) is the
    // tie-break. Accepted weights are > 0.0 and never NaN (the parser only
    // stores a finite q within 0..=1, and acceptance requires q > 0), so the
    // `partial_cmp` fallback cannot fire.
    weighted.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    weighted.into_iter().map(|(_, variant)| variant).collect()
}

fn accepted_encodings(req: &HttpRequest) -> AcceptedEncodings {
    let mut br_q = None;
    let mut gzip_q = None;
    let mut wildcard_q = None;
    let mut identity_q = None;

    for value in req.headers().get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for item in value.split(',') {
            let mut parts = item.split(';').map(str::trim);
            let token = parts.next().unwrap_or_default();
            let mut q = 1.0;
            for part in parts {
                let Some((name, value)) = part.split_once('=') else {
                    continue;
                };
                // Accept only a valid qvalue (RFC 9110 §12.4.2: 0 to 1).
                // Out-of-range (`q=2`), non-finite, and unparseable (`q=abc`)
                // weights are all malformed alike and keep the default 1.0 —
                // an invalid declaration must not outrank a valid one. The
                // finite/range policy lives in the shared `parse_qvalue` so the
                // `Accept` (HTML) parser cannot drift from this one.
                if name.trim().eq_ignore_ascii_case("q")
                    && let Some(parsed) = crate::config::parse_qvalue(value)
                {
                    q = parsed;
                }
            }

            if token.eq_ignore_ascii_case("br") {
                br_q = Some(q);
            } else if token.eq_ignore_ascii_case("gzip") {
                gzip_q = Some(q);
            } else if token.eq_ignore_ascii_case("identity") {
                identity_q = Some(q);
            } else if token == "*" {
                wildcard_q = Some(q);
            }
        }
    }

    AcceptedEncodings {
        br: br_q.or(wildcard_q).filter(|q| *q > 0.0),
        gzip: gzip_q.or(wildcard_q).filter(|q| *q > 0.0),
        identity: identity_q.map_or(wildcard_q != Some(0.0), |q| q > 0.0),
        identity_q,
    }
}

/// What the lookup of the file at the path of a request found.
pub(crate) enum Asset {
    /// The file, opened in a coding that the request accepts.
    Found(Box<OpenedStaticFile>),
    /// The lookup finds no file to serve at the path: [`look_up`] and
    /// [`open_asset`] say when.
    Missing,
    /// A file is at the path, and the request refuses each coding in which
    /// it is stored.
    NotAcceptable,
    /// The lookup failed with this error.
    Failed(io::Error),
}

impl Asset {
    /// [`Asset::Failed`] with the error of `fault` when it is
    /// [`OpenFault::Failed`]; otherwise [`Asset::Missing`].
    fn of_fault(fault: OpenFault) -> Self {
        match fault {
            OpenFault::Absent(_) | OpenFault::Refused(_) => Self::Missing,
            OpenFault::Failed(error) => Self::Failed(error),
        }
    }
}

/// The lookup of `raw_path`, the percent-encoded part of the path of a
/// request below `dir`, a directory `depth` components below the site root,
/// for `encodings`, in a blocking task that [`blocking`] runs:
/// [`Asset::Missing`] when [`AssetPath::parse`] refuses `raw_path`;
/// [`Asset::of_fault`] of the error of [`SiteRoot::held`] for `cell` and
/// `dir`, which [`OpenFault::of`] classifies; otherwise [`open_asset`] in
/// the root that it gives. When [`blocking`] gives its error, an
/// [`Incomplete`], the lookup is [`Asset::Failed`] with it.
///
/// [`AssetPath::parse`]: crate::path::AssetPath::parse
/// [`blocking`]: crate::static_routes::blocking
/// [`Incomplete`]: crate::static_routes::Incomplete
async fn look_up(
    cell: Arc<RootCell>,
    dir: &Path,
    raw_path: String,
    depth: usize,
    encodings: AcceptedEncodings,
) -> Asset {
    let dir = dir.to_path_buf();
    crate::static_routes::blocking("file lookup", move || {
        let Ok(asset) = crate::path::AssetPath::parse(&raw_path, depth) else {
            return Asset::Missing;
        };
        match SiteRoot::held(&cell, &dir) {
            Ok(root) => open_asset(&root, &asset, encodings),
            Err(error) => Asset::of_fault(OpenFault::of(error)),
        }
    })
    .await
    .unwrap_or_else(|incomplete| Asset::Failed(io::Error::other(incomplete)))
}

/// The answer of a route of [`site_pkg_dir_service`] or
/// [`file_and_error_handler_with_context`] to `req`, whose lookup in `dir`,
/// the directory that the route serves, failed with `error`:
/// [`Refusal::LookupFailed`], after a report of the path of `req`, `dir` and
/// `error` through [`crate::diag::report`].
fn unserved(req: &HttpRequest, dir: &Path, error: &io::Error) -> Reply {
    let report = || {
        format!(
            "file {} could not be served from {}: {error}",
            req.uri().path(),
            dir.display()
        )
    };
    #[cfg(test)]
    crate::checkpoint::noted(
        crate::checkpoint::Observed::FileUnserved,
        crate::checkpoint::Key::path(dir),
        report,
    );
    crate::diag::report(crate::diag::Level::Error, report);
    Reply::refused(Refusal::LookupFailed, None)
}

/// The file of `asset` under `root` for `accepted_encodings`.
///
/// The precompressed siblings of the file come first, in the order of
/// [`precompressed_preference`], other than a sibling whose weight is below
/// an explicit weight of `identity`: the first sibling that opens ends the
/// search. A sibling for which [`SiteRoot::sibling`] or
/// [`Located::open`](crate::fs_boundary::Located::open) gives
/// [`OpenFault::Absent`] or [`OpenFault::Refused`] is passed over. When each
/// of these siblings is passed over, the lookup is [`Asset::NotAcceptable`]
/// if the request refuses `identity`, and otherwise the file itself.
///
/// [`Asset::of_fault`] gives the lookup for an [`OpenFault`] of
/// [`SiteRoot::locate`] of the file and of the open of the file, and for an
/// [`OpenFault::Failed`] of a sibling. An error of
/// [`ntex_files::NamedFile::from_file`] is [`Asset::Failed`].
fn open_asset(
    root: &SiteRoot,
    asset: &crate::path::AssetPath,
    accepted_encodings: AcceptedEncodings,
) -> Asset {
    #[cfg(test)]
    if let Err(error) = crate::checkpoint::blocking(
        crate::checkpoint::BlockingStep::AssetOpening,
        crate::checkpoint::Key::path(root.canonical()),
    ) {
        return Asset::Failed(error);
    }
    let located = match root.locate(asset.relative()) {
        Ok(located) => located,
        Err(fault) => return Asset::of_fault(fault),
    };
    let safe = located.path();
    let mime = safe
        .extension()
        .and_then(|ext| ext.to_str())
        .map(ntex_files::file_extension_to_mime);

    for variant in precompressed_preference(accepted_encodings) {
        let weight = match variant {
            Precompressed::Br => accepted_encodings.br,
            Precompressed::Gzip => accepted_encodings.gzip,
        }
        .unwrap_or_default();
        if accepted_encodings
            .identity_q
            .is_some_and(|identity| identity > weight)
        {
            continue;
        }
        let file = match root
            .sibling(&located, variant.extension())
            .and_then(|sibling| sibling.open())
        {
            Ok(file) => file,
            Err(OpenFault::Absent(_) | OpenFault::Refused(_)) => continue,
            Err(OpenFault::Failed(error)) => return Asset::Failed(error),
        };
        let mut file = match ntex_files::NamedFile::from_file(file, safe) {
            Ok(file) => file,
            Err(error) => return Asset::Failed(error),
        };
        file = file.set_content_encoding(variant.content_encoding());
        if let Some(mime) = mime.clone() {
            file = file.set_content_type(mime);
        }
        return Asset::Found(Box::new(OpenedStaticFile {
            file,
            coding: Coding::Precompressed(variant),
        }));
    }

    if !accepted_encodings.identity {
        return Asset::NotAcceptable;
    }
    let file = match located.open() {
        Ok(file) => file,
        Err(fault) => return Asset::of_fault(fault),
    };
    match ntex_files::NamedFile::from_file(file, safe) {
        Ok(file) => Asset::Found(Box::new(OpenedStaticFile {
            file,
            coding: Coding::Identity,
        })),
        Err(error) => Asset::Failed(error),
    }
}

/// Why a stored file is not served to a request: what [`file_response`]
/// returns in place of a [`Served`]. The response of each variant is the
/// one of [`Refusal::File`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileRefusal {
    /// A precondition of the request fails.
    PreconditionFailed,
    /// The range of the request is not satisfied: [`evaluate`] selected no
    /// range of the request in the file, of `size` bytes, or ntex-files
    /// answered `416` to the range that it selected there.
    RangeNotSatisfiable { size: u64 },
    /// A conditional or range header field of the request cannot be
    /// evaluated.
    MalformedRequest,
    /// The metadata of the file, or a second handle to it, could not be
    /// read, or ntex-files answered with a status that [`evaluated`] maps
    /// to no other outcome.
    Unreadable,
}

/// A stored file evaluated against a request: a response that carries the
/// representation of the file or a part of it, a `304`, or a redirection
/// without content. Built only by [`file_response`].
pub(crate) struct Served {
    response: HttpResponse,
    revalidates: bool,
    coding: Coding,
}

impl Served {
    /// Whether the response is a `304`, or a `206` to a request with
    /// `If-Range`, whichever evaluation gave its status (RFC 9110, sections
    /// 15.4.5 and 15.3.7).
    pub(crate) fn revalidates(&self) -> bool {
        self.revalidates
    }

    /// How the file was chosen among the files stored for its path.
    pub(crate) fn coding(&self) -> Coding {
        self.coding
    }

    /// The response.
    pub(crate) fn into_response(self) -> HttpResponse {
        self.response
    }
}

/// What the evaluation of a stored file against a request answers.
enum Evaluation {
    /// The representation of the file, or a part of it.
    Representation(HttpResponse),
    /// A `304`: the copy of the client is current.
    NotModified(HttpResponse),
    /// The base status, a redirection, without content: the request has a
    /// conditional or range header field, which a redirection does not
    /// evaluate.
    Redirection(StatusCode),
}

/// The evaluation that `response`, an answer of
/// [`NamedFile::into_response`](ntex_files::NamedFile::into_response) to a
/// request whose method is GET or HEAD when `head_or_get` holds, gives.
/// `selected_in` is the size of the file in which [`evaluate`] selected the
/// range of that request, when the request has one. By the status of
/// `response`:
///
/// - `200`: the representation, with `status` in place of `200`;
/// - `206`: the representation;
/// - `304`: [`Evaluation::NotModified`] when `head_or_get` holds, and else
///   [`FileRefusal::PreconditionFailed`];
/// - `412`: [`FileRefusal::PreconditionFailed`];
/// - `416` to a request with a range:
///   [`FileRefusal::RangeNotSatisfiable`] with the size `selected_in`;
/// - `400`: [`FileRefusal::MalformedRequest`];
/// - another status, and `416` to a request without a range:
///   [`FileRefusal::Unreadable`].
fn evaluated(
    mut response: HttpResponse,
    status: StatusCode,
    head_or_get: bool,
    selected_in: Option<u64>,
) -> Result<Evaluation, FileRefusal> {
    match (response.status(), selected_in) {
        (StatusCode::OK, _) => {
            *response.status_mut() = status;
            Ok(Evaluation::Representation(response))
        }
        (StatusCode::PARTIAL_CONTENT, _) => Ok(Evaluation::Representation(response)),
        (StatusCode::NOT_MODIFIED, _) if head_or_get => Ok(Evaluation::NotModified(response)),
        (StatusCode::NOT_MODIFIED | StatusCode::PRECONDITION_FAILED, _) => {
            Err(FileRefusal::PreconditionFailed)
        }
        (StatusCode::RANGE_NOT_SATISFIABLE, Some(size)) => {
            Err(FileRefusal::RangeNotSatisfiable { size })
        }
        (StatusCode::BAD_REQUEST, _) => Err(FileRefusal::MalformedRequest),
        _ => Err(FileRefusal::Unreadable),
    }
}

/// Evaluates `file`, chosen as `coding` says, against the conditions and the
/// range of `req`, with `base_status` as the status of its representation,
/// and sets the `Content-Encoding` of [`Coding::Precompressed`] as the
/// rustdoc of [`site_pkg_dir_service`] states.
pub(crate) fn file_response(
    file: ntex_files::NamedFile,
    req: &HttpRequest,
    base_status: StatusCode,
    coding: Coding,
) -> Result<Served, FileRefusal> {
    let response = match evaluate(file, req, base_status)? {
        Evaluation::Representation(mut response) => {
            if let Coding::Precompressed(variant) = coding
                && !crate::entry::forbids_content(response.status())
            {
                response.headers_mut().insert(
                    header::CONTENT_ENCODING,
                    HeaderValue::from_static(variant.header_value()),
                );
            }
            response
        }
        Evaluation::NotModified(response) => response,
        Evaluation::Redirection(status) => HttpResponse::build(status).finish(),
    };
    let revalidates = response.status() == StatusCode::NOT_MODIFIED
        || (response.status() == StatusCode::PARTIAL_CONTENT
            && req.headers().contains_key(header::IF_RANGE));
    Ok(Served {
        response,
        revalidates,
        coding,
    })
}

/// The reply that serves `file`, chosen as `coding` says, to `req`, with
/// `parts`, what the application set for it: the file evaluated by
/// [`file_response`], or the refusal of that evaluation. The evaluation
/// starts from
///
/// - for `Some(parts)`: the status of `parts`, and else `200`, and the last
///   `Content-Type` of `parts`, when that is a valid media type, and else
///   the media type of `file`;
/// - for `None`: the status `200` and the media type of `file`.
pub(crate) fn serve(
    mut file: ntex_files::NamedFile,
    coding: Coding,
    req: &HttpRequest,
    parts: Option<ResponseParts>,
) -> Reply {
    let base_status = match &parts {
        Some(parts) => {
            let media_type = parts
                .headers
                .get_all(header::CONTENT_TYPE)
                .last()
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok());
            if let Some(media_type) = media_type {
                file = file.set_content_type(media_type);
            }
            parts.status.unwrap_or(StatusCode::OK)
        }
        None => StatusCode::OK,
    };
    match file_response(file, req, base_status, coding) {
        Ok(served) => Reply::stored(served, parts),
        Err(refusal) => Reply::refused(Refusal::File { refusal, coding }, parts),
    }
}

/// Evaluates `file` against the conditions and the range of `req`, with
/// `base_status` as the status of its representation, applying
/// preconditions before ranges and containing ntex-files 3.2.0's
/// empty-range panic and its HEAD/If-Range/precondition-order defects. Keep
/// the request projection until a dependency update passes the regression
/// matrix.
#[allow(
    clippy::disallowed_types,
    reason = "NamedFile reads conditions and ranges from a request, so the projection is a request"
)]
fn evaluate(
    mut file: ntex_files::NamedFile,
    req: &HttpRequest,
    base_status: StatusCode,
) -> Result<Evaluation, FileRefusal> {
    use ntex::http::Method;
    let head_or_get = req.method() == Method::GET || req.method() == Method::HEAD;
    if base_status.is_redirection()
        && [
            header::RANGE,
            header::IF_NONE_MATCH,
            header::IF_MATCH,
            header::IF_MODIFIED_SINCE,
            header::IF_UNMODIFIED_SINCE,
        ]
        .iter()
        .any(|name| req.headers().contains_key(name))
    {
        return Ok(Evaluation::Redirection(base_status));
    }
    let unsupported_modified = file
        .file()
        .metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|time| {
            time.duration_since(std::time::UNIX_EPOCH)
                .map_or(true, |duration| duration.as_secs() >= 253_402_300_800)
        });
    if unsupported_modified {
        // ntex-files and httpdate cannot format dates outside 1970..9999.
        // Omit validators rather than panic or invent a modification time.
        file = file.use_etag(false).use_last_modified(false);
    }
    if [
        header::RANGE,
        header::IF_RANGE,
        header::IF_MATCH,
        header::IF_NONE_MATCH,
        header::IF_UNMODIFIED_SINCE,
        header::IF_MODIFIED_SINCE,
    ]
    .iter()
    .all(|name| !req.headers().contains_key(name))
    {
        return evaluated(file.into_response(req), base_status, head_or_get, None);
    }

    let mut request = ntex::web::test::TestRequest::default().method(req.method().clone());
    for (name, value) in req.headers().iter() {
        if !base_status.is_success()
            || (name != header::IF_MODIFIED_SINCE && name != header::IF_UNMODIFIED_SINCE)
            || (name == header::IF_UNMODIFIED_SINCE && req.headers().contains_key(header::IF_MATCH))
            || (name == header::IF_MODIFIED_SINCE && !head_or_get)
        {
            continue;
        }
        request = request.header(name.clone(), value.clone());
    }
    // Entity-tag fields have list semantics; NamedFile only reads one
    // field line, so preserve every member by presenting one combined value.
    if base_status.is_success() {
        for name in [header::IF_MATCH, header::IF_NONE_MATCH] {
            let mut combined = Vec::new();
            for value in req.headers().get_all(&name) {
                if !combined.is_empty() {
                    combined.extend_from_slice(b", ");
                }
                combined.extend_from_slice(value.as_bytes());
            }
            if !combined.is_empty() {
                let Ok(value) = HeaderValue::from_bytes(&combined) else {
                    return Err(FileRefusal::MalformedRequest);
                };
                request = request.header(name, value);
            }
        }
    }
    let projected = request.to_http_request();
    let range = req
        .headers()
        .get(header::RANGE)
        .filter(|_| req.method() == Method::GET && base_status == StatusCode::OK)
        .filter(|value| {
            value
                .to_str()
                .ok()
                .and_then(|text| text.split_once('='))
                .is_none_or(|(unit, _)| unit.eq_ignore_ascii_case("bytes"))
        });
    if let Some(range) = range {
        let clone = match file
            .file()
            .try_clone()
            .and_then(|clone| ntex_files::NamedFile::from_file(clone, file.path()))
        {
            Ok(clone) => clone
                .use_etag(!unsupported_modified)
                .use_last_modified(!unsupported_modified),
            Err(_) => return Err(FileRefusal::Unreadable),
        };
        let preview = clone.into_response(&projected);
        if matches!(
            preview.status(),
            StatusCode::NOT_MODIFIED | StatusCode::PRECONDITION_FAILED
        ) {
            return evaluated(
                file.into_response(&projected),
                base_status,
                head_or_get,
                None,
            );
        }
        let if_range_matches = req.headers().get(header::IF_RANGE).is_none_or(|condition| {
            let Ok(condition) = condition.to_str() else {
                return false;
            };
            if condition.starts_with('"') || condition.starts_with("W/") {
                !condition.starts_with("W/")
                    && preview
                        .headers()
                        .get(header::ETAG)
                        .is_some_and(|etag| etag.as_bytes() == condition.as_bytes())
            } else {
                use ntex_files::header::{self as file_header, Header};
                let parsed = condition.parse::<file_header::HttpDate>();
                match parsed {
                    Ok(since) => preview
                        .headers()
                        .get(header::LAST_MODIFIED)
                        .and_then(|value| {
                            file_header::LastModified::parse_header(&file_header::Raw::from(
                                value.as_bytes(),
                            ))
                            .ok()
                        })
                        // RFC 9110 section 13.1.5 requires an exact date match
                        // for If-Range, unlike If-Unmodified-Since.
                        .is_some_and(|file_header::LastModified(modified)| modified == since),
                    _ => false,
                }
            }
        });
        if if_range_matches {
            let size = match file.file().metadata() {
                Ok(meta) => meta.len(),
                Err(_) => return Err(FileRefusal::Unreadable),
            };
            let Ok(text) = range.to_str() else {
                return Err(FileRefusal::MalformedRequest);
            };
            let normalized = text
                .split_once('=')
                .map(|(_, ranges)| format!("bytes={ranges}"))
                .unwrap_or_else(|| text.to_owned());
            let parsed = if size == 0 {
                None
            } else {
                ntex_files::HttpRange::parse(&normalized, size).ok()
            };
            let selected = parsed
                .as_ref()
                .and_then(|ranges| ranges.first())
                .filter(|range| {
                    range.length > 0 && range.start < size && range.length <= size - range.start
                });
            let Some(selected) = selected else {
                return Err(FileRefusal::RangeNotSatisfiable { size });
            };
            let mut ranged = ntex::web::test::TestRequest::default().method(Method::GET);
            for (name, value) in projected.headers().iter() {
                ranged = ranged.header(name.clone(), value.clone());
            }
            // ntex-files supports a single range. Normalize the selected range
            // to avoid suffix underflow/empty vectors in its parser.
            ranged = ranged.header(
                header::RANGE,
                format!(
                    "bytes={}-{}",
                    selected.start,
                    selected.start + selected.length - 1
                ),
            );
            // A selected range that covers the whole file is still a part.
            return evaluated(
                file.into_response(&ranged.to_http_request()),
                StatusCode::PARTIAL_CONTENT,
                head_or_get,
                Some(size),
            );
        }
    }
    evaluated(
        file.into_response(&projected),
        base_status,
        head_or_get,
        None,
    )
}

/// Variant of [`file_and_error_handler`] that injects additional values
/// into the reactive context for a file response, a negotiation refusal, or
/// the rendered shell, to a request of `GET` or `HEAD`. The
/// callback runs once after context setup;
/// the sections "Status" and "Header fields" of the rustdoc of
/// [`ResponseOptions`] give which status and which header fields set there
/// each of these responses takes.
///
/// # Methods
///
/// The route takes a request of every method. The rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says what the route does with the body of an HTTP/1 request that nothing
/// reads, and what it answers when that body fails before its handler
/// answered.
/// Without `LeptosOptions` in the application state, it answers as the
/// section "Application state" of the documentation of
/// [`file_and_error_handler`] says. Otherwise, unless that body fails before
/// this answer, it gives the first of these answers that applies to the
/// request:
///
/// 1. `500 Internal Server Error`, to a request for which the section "Static
///    routes and deployment" of [the crate documentation](crate) gives it;
/// 2. to a `GET` or `HEAD` request, the answer for the file of the site that
///    it finds at the path of the request, as the documentation of
///    [`file_and_error_handler`] says;
/// 3. `405 Method Not Allowed` with an `Allow` field, when that field names
///    methods;
/// 4. to a `GET` or `HEAD` request, the shell, as the documentation of
///    [`file_and_error_handler`] says;
/// 5. `404 Not Found`.
///
/// The `500`, the `405` and the `404` of this list have an empty body, and
/// neither `shell` nor `additional_context` runs for them.
/// The field names `GET, HEAD`, first, when a `GET` request to the path would
/// find a file of the site, and the methods of each page registered by
/// [`LeptosRoutes`](crate::LeptosRoutes) or
/// [`register_leptos_routes`](crate::register_leptos_routes) that the router
/// of the `App` tried for the request, its path pattern matching the path of
/// the request, and that did not take the request by its method; it names
/// each method once.
///
/// A route that the application registers with `App::route` after this
/// route receives a request whose method is neither `GET` nor `HEAD`, at a
/// path that this route takes, only when the router of the `App` tries it
/// before this route, in the order in which `Tree::insert_path` of
/// ntex-router 1.1.0 places their patterns. With this route at `/{tail}*`,
/// a route that the application registers with `App::route` after it at
/// `/{tail}*` receives no such request.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn file_and_error_handler_with_context<IV, Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Route<Err>
where
    IV: IntoView + 'static,
    Err: ErrorRenderer,
{
    // The site root, which the first request that resolves it keeps for the
    // requests after it.
    let canon_root: Arc<RootCell> = Arc::default();
    let handler = move |admission: Admission, ()| {
        answer(
            admission,
            canon_root.clone(),
            additional_context.clone(),
            shell.clone(),
        )
    };
    crate::entry::route::<Err, _, _, _>(crate::entry::Methods::Any, move || handler).into_route()
}

/// The answer of the route of [`file_and_error_handler_with_context`] to the
/// request of `admission`, which the section "Methods" of its documentation
/// gives. `allow` is the `Allow` field of that section: `GET` and `HEAD`
/// when [`site_file`] finds a file at the path of the request, then the
/// methods of [`passed`](crate::entry::passed) for the request that it does
/// not hold yet, in their order.
async fn answer<IV>(
    admission: Admission,
    canon_root: Arc<RootCell>,
    additional_context: impl Fn() + 'static + Clone + Send,
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Reply
where
    IV: IntoView + 'static,
{
    let req = admission.http();
    let options = match crate::entry::options(req) {
        Ok(options) => options,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let get_or_head = matches!(*req.method(), Method::GET | Method::HEAD);
    let found = match site_file(req, &options, &canon_root).await {
        Asset::Found(opened) if get_or_head => {
            return serve_found(admission, Ok(*opened), additional_context);
        }
        Asset::NotAcceptable if get_or_head => {
            return serve_found(admission, Err(()), additional_context);
        }
        Asset::Found(_) | Asset::NotAcceptable => true,
        Asset::Missing => false,
        Asset::Failed(error) => {
            return unserved(req, Path::new(&*options.site_root), &error);
        }
    };
    let mut allow = if found {
        vec![Method::GET, Method::HEAD]
    } else {
        Vec::new()
    };
    for method in crate::entry::passed(req) {
        if !allow.contains(&method) {
            allow.push(method);
        }
    }
    if !allow.is_empty() {
        Reply::refused(Refusal::UnlistedMethod { allow }, None)
    } else if get_or_head {
        render_shell(admission, options, additional_context, shell).await
    } else {
        Reply::refused(Refusal::NotFound, None)
    }
}

/// The answer of the route of [`file_and_error_handler_with_context`] with
/// `opened`, the file of the site that [`site_file`] found at the path of
/// the request of `admission`.
fn serve_found(
    admission: Admission,
    opened: Result<OpenedStaticFile, ()>,
    additional_context: impl Fn() + 'static + Clone + Send,
) -> Reply {
    let entered = match admission.enter() {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let req = entered.http();
    let req_ctx = entered.request();
    let scope = req_ctx.scope();
    let res_options = ResponseOptions::default();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, Some(scope));
    let served = life.enter(|| {
        provide_context(req_ctx);
        provide_context(res_options.clone());
        additional_context();

        let parts = std::mem::take(&mut *res_options.0.write().or_poisoned());
        match opened {
            Ok(opened) => serve(opened.file, opened.coding, req, Some(parts)),
            Err(()) => Reply::refused(Refusal::NotAcceptable, Some(parts)),
        }
    });
    match served {
        Ok(reply) => reply,
        Err(cause) => Reply::refused(Refusal::stopped(cause), None),
    }
}

/// The answer of the route of [`file_and_error_handler_with_context`] with
/// the shell to the request of `admission`.
async fn render_shell<IV>(
    admission: Admission,
    options: LeptosOptions,
    additional_context: impl Fn() + 'static + Clone + Send,
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Reply
where
    IV: IntoView + 'static,
{
    let entered = match admission.enter() {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let req_ctx = entered.request();
    let scope = req_ctx.scope();
    let url = match entered.url() {
        Ok(url) => url,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let res_options = ResponseOptions::default();
    res_options.set_status(StatusCode::NOT_FOUND);
    let (meta_context, meta_output) = ServerMetaContext::new();

    let cx = {
        let meta_context = meta_context.clone();
        let res_options = res_options.clone();
        move || {
            provide_contexts(&url, req_ctx, &meta_context, &res_options);
            additional_context();
        }
    };

    let app_fn = move || shell(options);

    // The shell answers a path without a file: a status that the
    // application left unset or set to `200` is `404`.
    crate::response::render_page(
        app_fn,
        meta_output,
        cx,
        res_options,
        async_stream_builder,
        true,
        |status| match status {
            None | Some(StatusCode::OK) => Some(StatusCode::NOT_FOUND),
            Some(status) => Some(status),
        },
        scope,
    )
    .await
}

/// The lookup of the file of the site at the path of `req`, which
/// [`look_up`] makes for the `Accept-Encoding` of `req` under the site root
/// of `options`, which `canon_root` keeps as [`SiteRoot::held`] says.
async fn site_file(
    req: &HttpRequest,
    options: &LeptosOptions,
    canon_root: &Arc<RootCell>,
) -> Asset {
    look_up(
        canon_root.clone(),
        Path::new(&*options.site_root),
        req.uri().path().to_owned(),
        0,
        accepted_encodings(req),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;

    // ----- Accept-Encoding negotiation: ordered-preference spec ---------
    // `accepted_encodings` parses the request's `Accept-Encoding` into
    // per-encoding q-weights; `precompressed_preference` orders the accepted
    // ones, highest q first (RFC 9110 §12.4.2), tie-breaking br before gzip.
    // Axes (one context per non-default state): header presence; br token
    // absent/accepted/refused; gzip token likewise; relative q order (live
    // only when BOTH are accepted — implicit tie / explicit tie / either
    // direction); wildcard absent/accepted/refused/backfilling one missing
    // token; an unrelated token enabling neither (the case a `== "*"` →
    // `!= "*"` slip would wrongly route into the wildcard branch); token and
    // `q` case-insensitivity; a malformed, out-of-range, or non-finite q
    // falling back to 1.0; and the tokens spanning two header lines.
    fn preference(accept_encoding: &[&str]) -> Vec<&'static str> {
        let mut req = ntex::web::test::TestRequest::default();
        for value in accept_encoding {
            req = req.header(header::ACCEPT_ENCODING, *value);
        }
        precompressed_preference(accepted_encodings(&req.to_http_request()))
            .into_iter()
            .map(Precompressed::header_value)
            .collect()
    }

    lets_expect! {
        expect(preference(accept_encoding)) as the_offered_encoding_names {
            let accept_encoding: &[&str] = &["br, gzip"];
            to prefers_brotli_on_an_implicit_tie { equal(vec!["br", "gzip"]) }
            when no_accept_encoding_is_sent {
                let accept_encoding: &[&str] = &[];
                to accepts_neither { equal(Vec::<&str>::new()) }
            }
            when only_brotli_is_offered {
                let accept_encoding: &[&str] = &["br"];
                to accepts_brotli_alone { equal(vec!["br"]) }
            }
            when only_gzip_is_offered {
                let accept_encoding: &[&str] = &["gzip"];
                to accepts_gzip_alone { equal(vec!["gzip"]) }
            }
            when an_unrelated_encoding_is_offered {
                let accept_encoding: &[&str] = &["deflate"];
                to accepts_neither { equal(Vec::<&str>::new()) }
            }
        }
        expect(preference(accept_encoding)) as the_relative_encoding_weights {
            let accept_encoding: &[&str] = &["br, gzip"];
            to prefers_brotli_on_an_implicit_tie { equal(vec!["br", "gzip"]) }
            when gzip_outweighs_brotli {
                let accept_encoding: &[&str] = &["gzip;q=1, br;q=0.1"];
                to prefers_gzip { equal(vec!["gzip", "br"]) }
            }
            when brotli_outweighs_gzip {
                let accept_encoding: &[&str] = &["br;q=0.9, gzip;q=0.2"];
                to prefers_brotli { equal(vec!["br", "gzip"]) }
            }
            when both_share_an_explicit_q {
                let accept_encoding: &[&str] = &["gzip;q=0.5, br;q=0.5"];
                to ties_break_to_brotli { equal(vec!["br", "gzip"]) }
            }
            when brotli_is_explicitly_refused {
                let accept_encoding: &[&str] = &["br;q=0, gzip"];
                to accepts_gzip_only { equal(vec!["gzip"]) }
            }
            when gzip_is_explicitly_refused {
                let accept_encoding: &[&str] = &["br, gzip;q=0"];
                to accepts_brotli_only { equal(vec!["br"]) }
            }
        }
        expect(preference(accept_encoding)) as the_encoding_wildcard {
            let accept_encoding: &[&str] = &["*"];
            to accepts_both { equal(vec!["br", "gzip"]) }
            when a_wildcard_backfills_only_the_missing_token {
                let accept_encoding: &[&str] = &["br;q=0.2, *;q=0.9"];
                to ranks_the_explicit_q_below_the_wildcard {
                    equal(vec!["gzip", "br"])
                }
            }
            when the_wildcard_is_refused {
                let accept_encoding: &[&str] = &["*;q=0"];
                to accepts_neither { equal(Vec::<&str>::new()) }
            }
            when brotli_is_refused_but_a_wildcard_is_offered {
                let accept_encoding: &[&str] = &["br;q=0, *;q=1"];
                to keeps_brotli_refused_and_accepts_gzip { equal(vec!["gzip"]) }
            }
            when gzip_is_refused_but_a_wildcard_is_offered {
                let accept_encoding: &[&str] = &["gzip;q=0, *;q=1"];
                to keeps_gzip_refused_and_accepts_brotli { equal(vec!["br"]) }
            }
        }
        expect(preference(accept_encoding)) as the_encoding_header_spelling {
            let accept_encoding: &[&str] = &["br, gzip"];
            to recognizes_canonical_tokens { equal(vec!["br", "gzip"]) }
            when tokens_are_mixed_case {
                let accept_encoding: &[&str] = &["BR, GZip;Q=0.5"];
                to matches_case_insensitively { equal(vec!["br", "gzip"]) }
            }
            when the_encodings_span_two_header_lines {
                let accept_encoding: &[&str] = &["br", "gzip"];
                to merges_both_lines { equal(vec!["br", "gzip"]) }
            }
            when the_quality_param_name_is_uppercase {
                let accept_encoding: &[&str] = &["br;q=0.9, gzip;Q=0.1"];
                to honours_the_uppercase_q_name { equal(vec!["br", "gzip"]) }
            }
        }
        expect(preference(accept_encoding)) as the_malformed_encoding_quality {
            let accept_encoding: &[&str] = &["gzip;q=abc, br;q=0.5"];
            to treats_the_malformed_q_as_full_weight { equal(vec!["gzip", "br"]) }
            when the_q_value_is_out_of_range {
                let accept_encoding: &[&str] = &["gzip;q=2, br;q=1"];
                to treats_it_as_malformed_and_ties_at_full_weight {
                    equal(vec!["br", "gzip"])
                }
            }
            when the_q_value_is_not_finite {
                let accept_encoding: &[&str] = &["gzip;q=nan, br;q=0.5"];
                to treats_it_as_malformed_and_keeps_full_weight {
                    equal(vec!["gzip", "br"])
                }
            }
        }
        expect(preference(accept_encoding)) as the_repeated_encoding_token {
            let accept_encoding: &[&str] = &["br;q=0.9, br;q=0"];
            to takes_the_last_weight_and_refuses { equal(Vec::<&str>::new()) }
            when a_token_is_refused_then_re_offered {
                let accept_encoding: &[&str] = &["br;q=0, br;q=0.9"];
                to takes_the_last_weight_and_accepts { equal(vec!["br"]) }
            }
        }
        expect(preference(accept_encoding)) as the_empty_encoding_list_item {
            let accept_encoding: &[&str] = &[",gzip"];
            to ignores_the_leading_empty_item { equal(vec!["gzip"]) }
            when the_header_has_a_trailing_comma {
                let accept_encoding: &[&str] = &["gzip,"];
                to ignores_the_trailing_empty_item_and_does_not_backfill_brotli {
                    equal(vec!["gzip"])
                }
            }
            when the_header_has_a_whitespace_only_item {
                let accept_encoding: &[&str] = &["gzip,   "];
                to ignores_the_whitespace_only_item_and_does_not_backfill_brotli {
                    equal(vec!["gzip"])
                }
            }
        }
    }

    // A header line whose bytes fail `HeaderValue::to_str` (not valid
    // visible ASCII) must be SKIPPED — not treated as a reason to abandon
    // parsing the other, well-formed header lines. Constructed directly via
    // `HeaderValue::from_bytes`, since a `&str` literal can never carry
    // invalid bytes.
    fn preference_with_raw_headers(values: &[HeaderValue]) -> Vec<&'static str> {
        let mut req = ntex::web::test::TestRequest::default();
        for value in values {
            req = req.header(header::ACCEPT_ENCODING, value.clone());
        }
        precompressed_preference(accepted_encodings(&req.to_http_request()))
            .into_iter()
            .map(Precompressed::header_value)
            .collect()
    }

    lets_expect! {
        expect(preference_with_raw_headers(&values)) as the_encoding_preference_with_malformed_header_bytes {
            let values: Vec<HeaderValue> = vec![HeaderValue::from_static("br")];

            to accepts_the_one_well_formed_line { equal(vec!["br"]) }

            when a_non_utf8_line_precedes_a_well_formed_one {
                // `to_str()` rejects any non-visible-ASCII byte (see
                // `HeaderValue::to_str`), so `0xFF` alone is enough to make
                // this line fail to parse as a string.
                let values: Vec<HeaderValue> = vec![
                    HeaderValue::from_bytes(&[0xFF]).unwrap(),
                    HeaderValue::from_static("br"),
                ];
                to skips_only_the_malformed_line_and_still_accepts_the_valid_one {
                    equal(vec!["br"])
                }
            }

            when a_non_utf8_line_follows_a_well_formed_one {
                let values: Vec<HeaderValue> = vec![
                    HeaderValue::from_static("gzip"),
                    HeaderValue::from_bytes(&[0xFF]).unwrap(),
                ];
                to still_accepts_the_earlier_valid_line { equal(vec!["gzip"]) }
            }
        }
    }
}

#[cfg(test)]
#[path = "files_specs.rs"]
mod specs;
