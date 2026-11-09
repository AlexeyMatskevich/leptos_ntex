//! Static file serving: the `site_pkg_dir` service, the
//! [`file_and_error_handler`] fallback route, and `serve`, through which
//! they and the static routes serve a stored file.

use leptos::{IntoView, config::LeptosOptions};
use ntex::http::{
    Method, StatusCode,
    header::{self, ContentEncoding},
};
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::entry::{Admission, Refusal, Reply};
use crate::environment::{AppContext, Environment, PageMethod};
use crate::fs_boundary::{
    Directory, DirectoryCell, OpenFault, Opened, Resolution, RootCell, SiteRoot,
};
use crate::render::async_stream_builder;
use crate::representation::{Conditions, Representation, decide, respond};
use crate::response::{ResponseOptions, ResponseParts};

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
/// looked for. `ntex-files` gives the media type of a file by its extension,
/// and [`ntex_files::NamedFile`] streams its bytes; the adapter evaluates the
/// conditional and range header fields of the request against the `ETag`,
/// the `Last-Modified` and the length that it reads from the file, in one
/// read, when it opens it.
///
/// The `Content-Encoding` of a sibling is sent with a response for the file
/// that carries the bytes of the sibling or a part of them, and with the
/// response to HEAD that stands for such a response. The other responses
/// for the file do not carry it: a response whose status is `204`, `205` or
/// `304`, a redirection without content, and the `412`, `416` and `500`
/// that the adapter answers when the evaluation of a stored file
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
    let canon_root: Arc<DirectoryCell> = Arc::default();
    let scope = ntex::web::scope(prefix);
    let route = crate::entry::plain_route::<Err, _, _, _>(
        crate::entry::Methods::GetAndHead,
        move |req: HttpRequest, ()| {
            let dir = dir.clone();
            let canon_root = canon_root.clone();
            async move {
                let raw_path = package_tail(&req).to_owned();
                let encodings = accepted_encodings(&req);
                let served = Source::Package(canon_root, dir.clone());
                match look_up(served, raw_path, depth, encodings).await {
                    Asset::Found(opened) => serve(*opened, &req, None),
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

    /// The `ContentEncoding` of the variant.
    pub(crate) fn content_encoding(self) -> ContentEncoding {
        match self {
            Self::Br => ContentEncoding::Br,
            Self::Gzip => ContentEncoding::Gzip,
        }
    }

    /// The `Content-Encoding` header value sent with the variant.
    pub(crate) fn header_value(self) -> &'static str {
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
    Found(Box<Representation>),
    /// The lookup finds no file to serve at the path: [`look_up`] and
    /// [`open_asset`] say when.
    Missing,
    /// What [`chosen_sibling`] gives for a file at the path whose `identity`
    /// coding the request refuses and none of whose precompressed siblings
    /// it chooses, when [`open_asset`] keeps it.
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

/// The directory that a route of this module serves files from.
enum Source {
    /// The site root at the path, which the cell keeps as
    /// [`SiteRoot::held`] says.
    Site(Arc<RootCell>, PathBuf),
    /// The package directory at the path, which the cell keeps as
    /// [`Directory::held`] says.
    Package(Arc<DirectoryCell>, PathBuf),
}

/// The lookup of `raw_path`, the percent-encoded part of the path of a
/// request below the directory of `served`, a directory `depth` components
/// below the site root, for `encodings`, in a blocking task that
/// [`blocking`] runs: [`Asset::Missing`] when [`AssetPath::parse`] refuses
/// `raw_path`. For [`Source::Site`], [`open_asset`] in the directory of the
/// root that [`SiteRoot::held`] gives, [`Asset::Missing`] for
/// [`Resolution::Missing`], and [`Asset::of_fault`] of its error, which
/// [`OpenFault::of`] classifies. For [`Source::Package`], [`open_asset`] in
/// the directory that [`Directory::held`] gives, and [`Asset::of_fault`] of
/// its error, which [`OpenFault::of`] classifies. When [`blocking`] gives
/// its error, an [`Incomplete`], the lookup is [`Asset::Failed`] with it.
///
/// [`AssetPath::parse`]: crate::path::AssetPath::parse
/// [`blocking`]: crate::static_routes::blocking
/// [`Incomplete`]: crate::static_routes::Incomplete
async fn look_up(
    served: Source,
    raw_path: String,
    depth: usize,
    encodings: AcceptedEncodings,
) -> Asset {
    crate::static_routes::blocking("file lookup", move || {
        let Ok(asset) = crate::path::AssetPath::parse(&raw_path, depth) else {
            return Asset::Missing;
        };
        match served {
            Source::Site(cell, path) => match SiteRoot::held(&cell, &path) {
                Ok(Resolution::Open(root, ())) => open_asset(root.directory(), &asset, encodings),
                Ok(Resolution::Missing(_)) => Asset::Missing,
                Err(error) => Asset::of_fault(OpenFault::of(error)),
            },
            Source::Package(cell, path) => match Directory::held(&cell, &path) {
                Ok(directory) => open_asset(&directory, &asset, encodings),
                Err(error) => Asset::of_fault(OpenFault::of(error)),
            },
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

/// The file of `asset` under `root` for `accepted_encodings`: what
/// [`chosen_sibling`] gives, and for `None` the file itself as
/// [`opened_for_response`] opens it, where [`Unopened::Fault`] is the lookup
/// that [`Asset::of_fault`] gives for its fault, [`Unopened::Page`] is
/// [`Asset::Missing`], and [`Unopened::Failed`] is [`Asset::Failed`] with
/// its error.
///
/// When [`chosen_sibling`] gives [`Asset::Found`] or
/// [`Asset::NotAcceptable`], [`pairing`] of the file itself is asked after
/// it: the lookup is what [`chosen_sibling`] gave for [`Pairing::Plain`],
/// [`Asset::Missing`] for [`Pairing::Page`], and [`Asset::Failed`] with its
/// error for [`Pairing::Failed`]. [`Asset::of_fault`] gives the lookup for
/// an [`OpenFault`] of [`Directory::locate`] of the file, and an error of
/// [`Representation::of_file`] is [`Asset::Failed`].
///
/// [`pairing`]: crate::static_routes::pairing
/// [`Pairing::Plain`]: crate::static_routes::Pairing::Plain
/// [`Pairing::Page`]: crate::static_routes::Pairing::Page
/// [`Pairing::Failed`]: crate::static_routes::Pairing::Failed
fn open_asset(
    root: &Directory,
    asset: &crate::path::AssetPath,
    accepted_encodings: AcceptedEncodings,
) -> Asset {
    use crate::static_routes::Pairing;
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
    let Some(chosen) = chosen_sibling(root, &located, accepted_encodings) else {
        return match opened_for_response(&located) {
            Ok(opened) => found(Representation::of_file(
                opened,
                located.path(),
                Coding::Identity,
            )),
            Err(Unopened::Fault(fault)) => Asset::of_fault(fault),
            Err(Unopened::Page) => Asset::Missing,
            Err(Unopened::Failed(error)) => Asset::Failed(error),
        };
    };
    if !matches!(chosen, Asset::Found(_) | Asset::NotAcceptable) {
        return chosen;
    }
    match crate::static_routes::pairing(&located) {
        Pairing::Plain => chosen,
        Pairing::Page => Asset::Missing,
        Pairing::Failed(error) => Asset::Failed(error),
    }
}

/// [`Asset::Found`] with the representation of `representation`, and
/// [`Asset::Failed`] with its error.
fn found(representation: io::Result<Representation>) -> Asset {
    match representation {
        Ok(representation) => Asset::Found(Box::new(representation)),
        Err(error) => Asset::Failed(error),
    }
}

/// The choice among the precompressed siblings of the file of `located`
/// under `root` for `accepted_encodings`.
///
/// The siblings come in the order of [`precompressed_preference`], other
/// than a sibling whose weight is below an explicit weight of `identity`.
/// The first sibling that [`opened_for_response`] opens is the lookup, or
/// [`Asset::Failed`] with an error of [`Representation::of_file`]. A
/// sibling for which [`Directory::sibling`] gives [`OpenFault::Absent`] or
/// [`OpenFault::Refused`], or [`opened_for_response`] gives
/// [`Unopened::Fault`] with one of them or [`Unopened::Page`], is passed
/// over; [`OpenFault::Failed`] of either and [`Unopened::Failed`] are
/// [`Asset::Failed`] with their error. When each of these siblings is
/// passed over, the lookup is [`Asset::NotAcceptable`] if the request
/// refuses `identity`, and otherwise `None`.
fn chosen_sibling(
    root: &Directory,
    located: &crate::fs_boundary::Located,
    accepted_encodings: AcceptedEncodings,
) -> Option<Asset> {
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
        let opened = match root
            .sibling(located, variant.extension())
            .map_err(Unopened::Fault)
            .and_then(|sibling| opened_for_response(&sibling))
        {
            Ok(opened) => opened,
            Err(Unopened::Fault(OpenFault::Absent(_) | OpenFault::Refused(_)) | Unopened::Page) => {
                continue;
            }
            Err(Unopened::Fault(OpenFault::Failed(error)) | Unopened::Failed(error)) => {
                return Some(Asset::Failed(error));
            }
        };
        return Some(found(Representation::of_file(
            opened,
            located.path(),
            Coding::Precompressed(variant),
        )));
    }

    (!accepted_encodings.identity).then_some(Asset::NotAcceptable)
}

/// Why [`opened_for_response`] gives no file.
enum Unopened {
    /// [`Located::open`] of the file failed with this fault.
    ///
    /// [`Located::open`]: crate::fs_boundary::Located::open
    Fault(OpenFault),
    /// [`pairing`] of the file is [`Pairing::Page`].
    ///
    /// [`pairing`]: crate::static_routes::pairing
    /// [`Pairing::Page`]: crate::static_routes::Pairing::Page
    Page,
    /// [`pairing`] of the file is [`Pairing::Failed`], with its error.
    ///
    /// [`pairing`]: crate::static_routes::pairing
    /// [`Pairing::Failed`]: crate::static_routes::Pairing::Failed
    Failed(io::Error),
}

/// The file of `entry`, opened by [`Located::open`], when [`pairing`] of
/// `entry`, asked after that open, is [`Pairing::Plain`].
///
/// [`Located::open`]: crate::fs_boundary::Located::open
/// [`pairing`]: crate::static_routes::pairing
/// [`Pairing::Plain`]: crate::static_routes::Pairing::Plain
#[allow(
    clippy::disallowed_methods,
    reason = "the file lookup opens the file of a response here"
)]
fn opened_for_response(entry: &crate::fs_boundary::Located) -> Result<Opened, Unopened> {
    use crate::static_routes::Pairing;
    let opened = entry.open().map_err(Unopened::Fault)?;
    #[cfg(test)]
    crate::checkpoint::blocking(
        crate::checkpoint::BlockingStep::AssetChosen,
        crate::checkpoint::Key::path(entry.path()),
    )
    .map_err(Unopened::Failed)?;
    match crate::static_routes::pairing(entry) {
        Pairing::Plain => Ok(opened),
        Pairing::Page => Err(Unopened::Page),
        Pairing::Failed(error) => Err(Unopened::Failed(error)),
    }
}

/// Why a stored file is not served to a request: what [`file_response`]
/// returns in place of a [`Served`]. The response of each variant is the
/// one of [`Refusal::File`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileRefusal {
    /// A precondition of the request fails.
    PreconditionFailed,
    /// What [`respond`] gives for [`Decision::Unsatisfiable`], with the
    /// length of the representation of the file, `size` bytes.
    ///
    /// [`Decision::Unsatisfiable`]: crate::representation::Decision::Unsatisfiable
    RangeNotSatisfiable { size: u64 },
    /// ntex-files answered for the file with a status that `streams` of
    /// the representation module does not take for the stream of the file.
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

/// Evaluates `representation` against the conditions and the range of
/// `req`, with `base_status` as the status of its representation: the
/// answer that [`respond`] gives for the decision of [`decide`].
pub(crate) fn file_response(
    representation: Representation,
    req: &HttpRequest,
    base_status: StatusCode,
) -> Result<Served, FileRefusal> {
    let coding = representation.coding();
    let decision = decide(
        &Conditions::of(req),
        base_status,
        representation.len(),
        representation.validators(),
    );
    let response = respond(representation, decision, base_status, req)?;
    let revalidates = response.status() == StatusCode::NOT_MODIFIED
        || (response.status() == StatusCode::PARTIAL_CONTENT
            && req.headers().contains_key(header::IF_RANGE));
    Ok(Served {
        response,
        revalidates,
        coding,
    })
}

/// The reply that serves `representation` to `req`, with `parts`, what the
/// application set for it: the file evaluated by [`file_response`], or the
/// refusal of that evaluation. The evaluation starts from
///
/// - for `Some(parts)`: the status of `parts`, and else `200`, and the last
///   `Content-Type` of `parts`, when that is a valid media type, and else
///   the media type of `representation`;
/// - for `None`: the status `200` and the media type of `representation`.
pub(crate) fn serve(
    mut representation: Representation,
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
                representation = representation.with_media_type(media_type);
            }
            parts.status.unwrap_or(StatusCode::OK)
        }
        None => StatusCode::OK,
    };
    let coding = representation.coding();
    match file_response(representation, req, base_status) {
        Ok(served) => Reply::stored(served, parts),
        Err(refusal) => Reply::refused(Refusal::File { refusal, coding }, parts),
    }
}

/// Variant of [`file_and_error_handler`] that injects additional values
/// into the reactive context for a file response, a negotiation refusal, or
/// the rendered shell, to a request of `GET` or `HEAD`. The
/// callback runs once;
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
    let additional_context = AppContext::new(additional_context);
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
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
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
    opened: Result<Representation, ()>,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
) -> Reply {
    let entered = match admission.enter() {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let req = entered.http();
    let req_ctx = entered.request();
    let scope = entered.scope();
    let res_options = ResponseOptions::default();
    let life = crate::owner::Life::root(crate::owner::Tasks::Run, None, Some(scope));
    let entered = life.enter(|| {
        Environment::File {
            request: req_ctx,
            options: res_options.clone(),
        }
        .provide(additional_context);
    });
    let parts = res_options.commit();
    match entered {
        Ok(()) => match opened {
            Ok(opened) => serve(opened, req, Some(parts)),
            Err(()) => Reply::refused(Refusal::NotAcceptable, Some(parts)),
        },
        Err(cause) => Reply::refused(Refusal::stopped(cause), None),
    }
}

/// The answer of the route of [`file_and_error_handler_with_context`] with
/// the shell to the request of `admission`.
async fn render_shell<IV>(
    admission: Admission,
    options: LeptosOptions,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Reply
where
    IV: IntoView + 'static,
{
    let res_options = ResponseOptions::default();
    res_options.set_status(StatusCode::NOT_FOUND);

    // The shell answers a path without a file: a status that the
    // application left unset or set to `200` is `404`.
    crate::render::page(
        admission.enter(),
        move || shell(options),
        additional_context,
        async_stream_builder,
        PageMethod::UNROUTED,
        res_options,
        |status| match status {
            None | Some(StatusCode::OK) => Some(StatusCode::NOT_FOUND),
            Some(status) => Some(status),
        },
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
        Source::Site(canon_root.clone(), PathBuf::from(&*options.site_root)),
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
    use ntex::http::header::HeaderValue;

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
