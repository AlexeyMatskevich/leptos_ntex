//! Static file serving: the `site_pkg_dir` service, the
//! [`file_and_error_handler`] fallback route, and `serve`, through which
//! they and the static routes serve a stored file.

use leptos::{IntoView, config::LeptosOptions};
use ntex::http::{
    Method, StatusCode,
    header::{self, ContentEncoding},
};
use ntex::web::{HttpRequest, HttpResponse, Route, State};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::Qvalue;
use crate::entry::{Admission, Refusal, Reply};
use crate::environment::{AppContext, Environment, PageMethod};
use crate::fs_boundary::{
    Directory, DirectoryCell, OpenFault, Opened, Resolution, RootCell, SiteRoot,
};
use crate::render::async_stream_builder;
use crate::representation::{Conditions, Representation, decide, respond};
use crate::response::{ResponseOptions, ResponseParts};
use crate::routes::NtexPattern;

/// Creates a file-serving ntex scope for the
/// `options.site_pkg_dir` directory under `options.site_root`, which it
/// opens as the section "Static routes and deployment" of
/// [the crate documentation](crate) says.
///
/// Handy for registering the JS/WASM/CSS assets produced by `cargo-leptos`:
///
/// ```no_run
/// use ntex::web::{App as NtexApp, WebAppConfig};
/// use leptos::config::LeptosOptions;
/// use leptos_ntex_unofficial::site_pkg_dir_service;
///
/// # fn example(options: LeptosOptions) {
/// let _app = NtexApp::default()
///     .with_config(WebAppConfig::new().set_value(options.clone()))
///     .service(site_pkg_dir_service(&options));
/// # }
/// ```
///
/// For a `GET` or `HEAD` request, the adapter looks for a `.br` or `.gz`
/// sibling of a file only when the lines of `Accept-Encoding` whose bytes
/// are all ASCII allow the coding of that sibling, and it passes over a
/// sibling whose coding has a smaller weight in those lines than `identity`,
/// when they list `identity`. `ntex-files` gives the media type of a file by
/// its extension, and
/// [`ntex_files::NamedFile`] streams its bytes; the adapter evaluates the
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
/// for the response, unless a line of that `Vary` whose bytes are all ASCII
/// has the member `Accept-Encoding`, in any case, or `*`.
///
/// # Methods other than `GET` and `HEAD`
///
/// The routes of the scope take a request of every method whose path matched
/// a resource of the scope: a tail match of the path after the name of the
/// served directory, or the empty pattern after that name. That name is
/// `options.site_pkg_dir` without a `/` at either end, and the pattern of
/// the scope is that name after a `/`, written as
/// [`LeptosRoutes`](crate::LeptosRoutes) says for the path of a server
/// function, and, as [`NtexRouteListing::path`](crate::NtexRouteListing::path)
/// says for the route of a listing whose path ends with a wildcard, the
/// scope of the name `p%25FE` takes neither `/p%FE/app.js` nor
/// `/p%25FE/p%FE`. The route of the empty pattern answers `GET` and
/// `HEAD` with `404 Not Found`. The handlers
/// of the routes answer a request whose method is neither `GET` nor `HEAD`
/// with `405 Method Not Allowed` and the field `Allow: GET, HEAD`. The
/// rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says what each route does with the body of an HTTP/1 request that nothing
/// reads, and what it answers when that body fails before its handler
/// answered, and the section "Runtime and context" of the documentation of
/// the crate what a panic of that body does.
pub fn site_pkg_dir_service<St, In>(
    options: &LeptosOptions,
) -> ntex::web::ScopeServices<St, In, In, ntex::service::Identity, ntex::web::stack::Filter<St, In>>
where
    St: State,
    In: 'static,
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
    let scope = crate::entry::scope(&NtexPattern::literal(&prefix));
    let route = crate::entry::plain_route::<St, In, _, _, _>(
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
    let directory = crate::entry::plain_route::<St, In, _, _, _>(
        crate::entry::Methods::GetAndHead,
        |_: HttpRequest, ()| async { Reply::refused(Refusal::NotFound, None) },
    );
    scope
        .service(crate::entry::resource(
            &NtexPattern::tail_match(PACKAGE_TAIL),
            vec![route],
            crate::entry::Unlisted::MethodNotAllowed,
        ))
        .service(crate::entry::resource(
            &NtexPattern::literal(""),
            vec![directory],
            crate::entry::Unlisted::MethodNotAllowed,
        ))
}

/// The name of the tail match of a resource of [`site_pkg_dir_service`].
const PACKAGE_TAIL: &str = "tail";

/// The percent-encoded part of the path of `req` that the tail match of a
/// resource of [`site_pkg_dir_service`] took: the last parameter named
/// [`PACKAGE_TAIL`] in the match of `req`. ntex-router 2.3.0 appends the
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
/// a `404 Not Found` status unless the application sets a status other than
/// `200`, which then applies as the section "Status" of the documentation of
/// [`ResponseOptions`](crate::ResponseOptions) gives, other than to a request
/// to which the section "Static routes and deployment" gives the answer
/// without the shell. That section also gives the path that
/// the Leptos router of the shell reads. The section "Methods" of the
/// documentation of [`file_and_error_handler_with_context`] gives to which
/// request it answers for the file, to which with the shell and to which
/// otherwise. It is the route of [`file_and_error_handler_with_context`] with
/// an `additional_context` that does nothing.
///
/// Useful as a catch-all after route registration:
///
/// ```no_run
/// use ntex::web::{App as NtexApp, WebAppConfig};
/// use leptos_ntex_unofficial::file_and_error_handler;
/// use leptos::config::LeptosOptions;
/// # use leptos::prelude::*;
/// # fn shell(_: LeptosOptions) -> impl IntoView { "" }
///
/// # fn example(options: LeptosOptions) {
/// let _app = NtexApp::default()
///     .with_config(WebAppConfig::new().set_value(options))
///     .route("/{tail}*", file_and_error_handler(shell));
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
/// # Application configuration
///
/// The route reads `LeptosOptions` from the values of the `WebAppConfig` that
/// the application registers with
/// [`App::with_config`](ntex::web::App::with_config). When they are not
/// there, it answers `500` with an empty body, and an error about the
/// missing options is written to stderr once per process.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn file_and_error_handler<IV, St, In>(
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Route<St, In>
where
    IV: IntoView + 'static,
    St: State,
    In: 'static,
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
    br: Option<Qvalue>,
    /// Effective q-weight the client gave `gzip` (same rules as `br`).
    gzip: Option<Qvalue>,
    identity: bool,
    /// The weight of `identity` when `Accept-Encoding` lists it, and `None`
    /// when it does not: the `*` wildcard gives it none. [`chosen_sibling`]
    /// says what the weight decides.
    identity_q: Option<Qvalue>,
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

/// The accepted precompressed variants with their weights, most preferred
/// first: ordered by the client's q-weight (RFC 9110 §12.4.2), descending — a
/// client sending `gzip;q=1, br;q=0.1` gets gzip even though a brotli sibling
/// exists. An equal weight tie-breaks to `br` before `gzip` (the smaller
/// transfer). Refused (`q=0`) and unmentioned encodings are absent.
fn precompressed_preference(encodings: AcceptedEncodings) -> Vec<(Precompressed, Qvalue)> {
    let mut weighted = Vec::with_capacity(2);
    if let Some(q) = encodings.br {
        weighted.push((Precompressed::Br, q));
    }
    if let Some(q) = encodings.gzip {
        weighted.push((Precompressed::Gzip, q));
    }
    // Stable sort: on an equal q the push order above (br first) is the
    // tie-break.
    weighted.sort_by_key(|&(_, q)| std::cmp::Reverse(q));
    weighted
}

fn accepted_encodings(req: &HttpRequest) -> AcceptedEncodings {
    let mut br_q = None;
    let mut gzip_q = None;
    let mut wildcard_q = None;
    let mut identity_q = None;

    for value in req.headers().get_all(header::ACCEPT_ENCODING) {
        let Some(value) = crate::field::text(value) else {
            continue;
        };
        for item in value.split(',') {
            let mut parts = item.split(';').map(str::trim);
            let token = parts.next().unwrap_or_default();
            let mut q = Qvalue::ONE;
            for part in parts {
                let Some((name, value)) = part.split_once('=') else {
                    continue;
                };
                if name.eq_ignore_ascii_case("q")
                    && let Some(parsed) = Qvalue::parse(value)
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
        br: br_q.or(wildcard_q).filter(|q| !q.refuses()),
        gzip: gzip_q.or(wildcard_q).filter(|q| !q.refuses()),
        identity: identity_q.map_or(!wildcard_q.is_some_and(Qvalue::refuses), |q| !q.refuses()),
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

/// The file of `asset` under `root` for `accepted_encodings`, read with
/// [`Directory::read`]: what [`chosen_sibling`] gives, and for `None` the
/// file itself as [`opened_for_response`] opens it, where
/// [`Unopened::Fault`] is the lookup that [`Asset::of_fault`] gives for its
/// fault, [`Unopened::Page`] is [`Asset::Missing`], and [`Unopened::Failed`]
/// is [`Asset::Failed`] with its error. [`Replaced`] of either ends the
/// attempt.
///
/// When [`chosen_sibling`] gives [`Asset::Found`] or
/// [`Asset::NotAcceptable`], [`pairing`] of the file itself is asked after
/// it: the lookup is what [`chosen_sibling`] gave for [`Pairing::Plain`],
/// [`Asset::Missing`] for [`Pairing::Page`], and [`Asset::Failed`] with its
/// error for [`Pairing::Failed`]. [`Asset::of_fault`] gives the lookup for
/// an [`OpenFault`] of [`Directory::read`], and an error of
/// [`Representation::of_file`] is [`Asset::Failed`].
///
/// [`pairing`]: crate::static_routes::pairing
/// [`Pairing::Plain`]: crate::static_routes::Pairing::Plain
/// [`Pairing::Page`]: crate::static_routes::Pairing::Page
/// [`Pairing::Failed`]: crate::static_routes::Pairing::Failed
/// [`Replaced`]: crate::fs_boundary::Replaced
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
    root.read(asset.relative(), |located| {
        let Some(chosen) = chosen_sibling(root, located, accepted_encodings)? else {
            return Ok(match opened_for_response(located) {
                Ok(opened) => found(Representation::of_file(
                    opened,
                    located.path(),
                    Coding::Identity,
                )),
                Err(Unopened::Replaced(replaced)) => return Err(replaced),
                Err(Unopened::Fault(fault)) => Asset::of_fault(fault),
                Err(Unopened::Page) => Asset::Missing,
                Err(Unopened::Failed(error)) => Asset::Failed(error),
            });
        };
        if !matches!(chosen, Asset::Found(_) | Asset::NotAcceptable) {
            return Ok(chosen);
        }
        Ok(match crate::static_routes::pairing(located) {
            Pairing::Plain => chosen,
            Pairing::Page => Asset::Missing,
            Pairing::Failed(error) => Asset::Failed(error),
        })
    })
    .unwrap_or_else(Asset::of_fault)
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
/// than a sibling whose weight is below the weight of a listed `identity`.
/// The first sibling that [`opened_for_response`] opens is the lookup, or
/// [`Asset::Failed`] with an error of [`Representation::of_file`]. A
/// sibling for which [`Directory::sibling`] gives [`OpenFault::Absent`] or
/// [`OpenFault::Refused`], or [`opened_for_response`] gives
/// [`Unopened::Fault`] with one of them or [`Unopened::Page`], is passed
/// over; [`OpenFault::Failed`] of either and [`Unopened::Failed`] are
/// [`Asset::Failed`] with their error, and [`Unopened::Replaced`] is its
/// [`Replaced`](crate::fs_boundary::Replaced). When each of these siblings
/// is passed over, the lookup is [`Asset::NotAcceptable`] if the request
/// refuses `identity`, and otherwise `None`.
fn chosen_sibling(
    root: &Directory,
    located: &crate::fs_boundary::Located<'_>,
    accepted_encodings: AcceptedEncodings,
) -> Result<Option<Asset>, crate::fs_boundary::Replaced> {
    for (variant, weight) in precompressed_preference(accepted_encodings) {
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
                return Ok(Some(Asset::Failed(error)));
            }
            Err(Unopened::Replaced(replaced)) => return Err(replaced),
        };
        return Ok(Some(found(Representation::of_file(
            opened,
            located.path(),
            Coding::Precompressed(variant),
        ))));
    }

    Ok((!accepted_encodings.identity).then_some(Asset::NotAcceptable))
}

/// Why [`opened_for_response`] gives no file.
enum Unopened {
    /// [`Located::open`] of the file gave this.
    ///
    /// [`Located::open`]: crate::fs_boundary::Located::open
    Replaced(crate::fs_boundary::Replaced),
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
fn opened_for_response(entry: &crate::fs_boundary::Located<'_>) -> Result<Opened, Unopened> {
    use crate::fs_boundary::OpenError;
    use crate::static_routes::Pairing;
    let opened = entry.open().map_err(|error| match error {
        OpenError::Replaced(replaced) => Unopened::Replaced(replaced),
        OpenError::Fault(fault) => Unopened::Fault(fault),
    })?;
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
///   `Content-Type` of `parts`, when each byte of it is ASCII and it is a
///   valid media type, and else the media type of `representation`;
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
                .and_then(crate::field::text)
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
/// Without `LeptosOptions` in the application configuration, it answers as
/// the section "Application configuration" of the documentation of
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
/// find a file of the site, and the methods of each page among the routes of
/// `leptos_routes_service*`, [`LeptosRoutes`](crate::LeptosRoutes) and
/// [`register_leptos_routes`](crate::register_leptos_routes) that a router
/// of ntex asked about the request, a path pattern of it matching the path
/// of the request, and that did not take the request by its method; it
/// names each method once.
///
/// A route that the application registers with `App::route` after this
/// route receives a request whose method is neither `GET` nor `HEAD`, at a
/// path that this route takes, only when the router of the `App` tries it
/// before this route, in the order in which `Tree::insert_path` of
/// ntex-router 2.3.0 places their patterns. With this route at `/{tail}*`,
/// a route that the application registers with `App::route` after it at
/// `/{tail}*` receives no such request.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn file_and_error_handler_with_context<IV, St, In>(
    additional_context: impl Fn() + 'static + Clone + Send,
    shell: impl Fn(LeptosOptions) -> IV + 'static + Clone + Send,
) -> Route<St, In>
where
    IV: IntoView + 'static,
    St: State,
    In: 'static,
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
    crate::entry::route::<St, In, _, _, _>(crate::entry::Methods::Any, move || handler).into_route()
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
    // The shell answers a path without a file: a status that the
    // application left unset or set to `200` is `404`.
    crate::render::page(
        admission.enter(),
        move || shell(options),
        additional_context,
        async_stream_builder,
        PageMethod::UNROUTED,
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
        req.uri().path().as_str().to_owned(),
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
    // `q` case-insensitivity; and the tokens spanning two header lines. The
    // spellings of a weight are the tables of `files_specs.rs`.
    fn preference(accept_encoding: &[&str]) -> Vec<&'static str> {
        let mut req = ntex::web::test::TestRequest::default();
        for value in accept_encoding {
            req = req.header(header::ACCEPT_ENCODING, *value);
        }
        precompressed_preference(accepted_encodings(&req.to_http_request()))
            .into_iter()
            .map(|(variant, _)| variant.header_value())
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

    // A line of `Accept-Encoding` with a byte outside ASCII, which
    // `field::text` does not read, is skipped, and the other lines are still
    // read. The lines are built as `HeaderValue`s, so that a line can carry
    // bytes that are not UTF-8.
    fn preference_with_raw_headers(values: &[HeaderValue]) -> Vec<&'static str> {
        let mut req = ntex::web::test::TestRequest::default();
        for value in values {
            req = req.header(header::ACCEPT_ENCODING, value.clone());
        }
        precompressed_preference(accepted_encodings(&req.to_http_request()))
            .into_iter()
            .map(|(variant, _)| variant.header_value())
            .collect()
    }

    lets_expect! {
        expect(preference_with_raw_headers(&values)) as the_encoding_preference_with_malformed_header_bytes {
            let values: Vec<HeaderValue> = vec![HeaderValue::from_static("br")];

            to accepts_the_one_well_formed_line { equal(vec!["br"]) }

            when a_non_utf8_line_precedes_a_well_formed_one {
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

            when a_line_has_a_character_outside_ascii {
                let values: Vec<HeaderValue> = vec![HeaderValue::from_str("br, \u{e9}").unwrap()];
                to accepts_no_encoding { equal(Vec::<&str>::new()) }
                when a_well_formed_line_follows_it {
                    let values: Vec<HeaderValue> = vec![
                        HeaderValue::from_str("br, \u{e9}").unwrap(),
                        HeaderValue::from_static("gzip"),
                    ];
                    to accepts_only_the_encoding_of_the_well_formed_line { equal(vec!["gzip"]) }
                }
            }

            when a_token_ends_with_a_space_outside_ascii {
                let values: Vec<HeaderValue> = vec![HeaderValue::from_str("br\u{a0}").unwrap()];
                to accepts_no_encoding { equal(Vec::<&str>::new()) }
            }
        }
    }
}

#[cfg(test)]
#[path = "files_specs.rs"]
mod specs;
