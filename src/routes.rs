//! Route-list generation and executor initialization.
//!
//! Hosts the [`NtexRouteListing`] type used by
//! [`leptos_routes_service`](crate::leptos_routes_service) /
//! [`LeptosRoutes`](crate::LeptosRoutes) /
//! [`register_leptos_routes`](crate::register_leptos_routes), the
//! `generate_route_list*` family, and [`try_init_executor`].

use leptos::IntoView;
use leptos_router::{
    ExpandOptionals, Method, PathSegment, RouteList, RouteListing, SsrMode,
    static_routes::{RegenerationFn, StaticRoute},
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::environment::{AppContext, Environment};
use crate::path::{ArtifactPath, PathRefusal, RoutePath};
use crate::static_routes::StaticRouteGenerator;

pub(crate) mod walk_gate;

/// A route that this application can serve.
///
/// Produced by [`generate_route_list`] and consumed by
/// [`leptos_routes_service`](crate::leptos_routes_service),
/// [`LeptosRoutes::leptos_routes`](crate::LeptosRoutes::leptos_routes) or
/// [`register_leptos_routes`](crate::register_leptos_routes).
#[derive(Clone, Debug)]
pub struct NtexRouteListing {
    pub(crate) pattern: NtexPattern,
    pub(crate) mode: SsrMode,
    pub(crate) methods: Vec<Method>,
    pub(crate) regenerate: Vec<RegenerationFn>,
    pub(crate) exclude: bool,
    pub(crate) runtime: Arc<crate::static_routes::StaticRuntime>,
}

/// The patterns of ntex-router at which the adapter registers a resource:
/// its primary pattern and the alias that [`NtexPattern::from_segments`]
/// describes, when the value has one.
///
/// A value is made by [`NtexPattern::from_segments`], from the path of a
/// Leptos route, by [`NtexPattern::literal`], from a path, by
/// [`NtexPattern::tail_match`], from the name of a tail match, or by
/// [`NtexPattern::verbatim`], from a pattern that the application wrote in
/// the grammar of ntex-router.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NtexPattern {
    primary: String,
    alias: Option<String>,
    /// The texts with `%` of the static parts, each after the number of `/`
    /// that follow.
    percent_parts: Vec<(usize, String)>,
    /// Whether the primary pattern has a tail match.
    tail: bool,
}

/// A pattern of [`NtexPattern::literals`]: the path first in byte order
/// among the paths that have it, and the other paths that have it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LiteralRoute<'a> {
    pub(crate) pattern: NtexPattern,
    pub(crate) path: &'a str,
    pub(crate) others: Vec<&'a str>,
}

/// A piece of the primary pattern that [`NtexPattern::from_segments`]
/// writes.
enum Piece<'a> {
    /// A `/`.
    Slash,
    /// The text of a static segment between two `/`, or before the end.
    Text(&'a str),
    /// A parameter, with its name in the route.
    Param(&'a str),
    /// A tail match, with the name of its wildcard in the route.
    Tail(&'a str),
}

/// The names that the parameters of one pattern have so far.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    /// `name` with a `_` after it for as long as a parameter before it in the
    /// pattern has that name.
    fn take(&mut self, name: String) -> String {
        let mut name = name;
        while self.0.contains(&name) {
            name.push('_');
        }
        self.0.insert(name.clone());
        name
    }
}

impl NtexPattern {
    /// The patterns of a route whose path is `segments`, after the
    /// expansion of its optional parameters, or why the route has none: the
    /// [`refused_part`] of the static texts before its first wildcard, or a
    /// segment after that wildcard for which [`takes_nothing`] does not hold.
    ///
    /// The primary pattern is the path that [`NtexRouteListing::path`]
    /// describes, in which a static segment `/` is left out when a static
    /// segment with a text, a parameter or a wildcard comes after it, each
    /// part of the text of a static segment is written as `path` describes,
    /// with a `/` before a non-empty text that does not begin with one, a
    /// parameter as `/{name}`, and the first wildcard as `/{name}*`, with the
    /// segments after it left out, each name as `path` describes. An empty
    /// pattern is `/`.
    ///
    /// The alias is the primary pattern of a route whose path is the
    /// segments before the first wildcard, when it is not `/`.
    pub(crate) fn from_segments(segments: &[PathSegment]) -> Result<Self, NoListing> {
        let Some(at) = segments
            .iter()
            .position(|segment| matches!(segment, PathSegment::Splat(_)))
        else {
            let joined = joined(segments);
            let pieces = pieces(&joined);
            if let Some(refused) = refused_part(&pieces) {
                return Err(refused);
            }
            return Ok(Self {
                primary: rooted(written(&pieces)),
                alias: None,
                percent_parts: percent_parts(&pieces),
                tail: false,
            });
        };
        if let Some(refused) = refused_part(&pieces(&joined(&segments[..at]))) {
            return Err(refused);
        }
        if !segments[at + 1..].iter().all(takes_nothing) {
            return Err(NoListing::AfterWildcard);
        }
        let through = joined(&segments[..=at]);
        let before = joined(&segments[..at]);
        let alias = rooted(written(&pieces(&before)));
        let through = pieces(&through);
        Ok(Self {
            primary: written(&through),
            alias: (alias != "/").then_some(alias),
            percent_parts: percent_parts(&through),
            tail: true,
        })
    }

    /// The pattern that takes the path `text` alone, without an alias: the
    /// text of `text` written as [`NtexPattern::from_segments`] writes a
    /// static segment, so that no character of it is read as the grammar of
    /// ntex-router. An empty `text` gives the empty pattern.
    pub(crate) fn literal(text: &str) -> Self {
        let mut pieces = Vec::new();
        text_pieces(text, &mut pieces);
        Self {
            primary: written(&pieces),
            alias: None,
            percent_parts: percent_parts(&pieces),
            tail: false,
        }
    }

    /// One [`LiteralRoute`] for each pattern of [`NtexPattern::literal`] of
    /// the paths of `paths`, in the byte order of their paths; the result
    /// does not depend on the order of `paths`.
    pub(crate) fn literals<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<LiteralRoute<'a>> {
        let mut routes: Vec<LiteralRoute<'a>> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for path in paths.into_iter().collect::<BTreeSet<_>>() {
            let pattern = Self::literal(path);
            match at.entry(pattern.primary.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    routes[*entry.get()].others.push(path);
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(routes.len());
                    routes.push(LiteralRoute {
                        pattern,
                        path,
                        others: Vec::new(),
                    });
                }
            }
        }
        routes
    }

    /// The pattern of a tail match named `name`, written as
    /// [`NtexPattern::from_segments`] writes a wildcard, without an alias.
    pub(crate) fn tail_match(name: &str) -> Self {
        Self {
            primary: written(&[Piece::Slash, Piece::Tail(name)]),
            alias: None,
            percent_parts: Vec::new(),
            tail: true,
        }
    }

    /// The pattern `pattern`, which the application wrote in the grammar of
    /// ntex-router, without an alias.
    fn verbatim(pattern: String) -> Self {
        Self {
            primary: pattern,
            alias: None,
            percent_parts: Vec::new(),
            tail: false,
        }
    }

    /// The primary pattern.
    pub(crate) fn primary(&self) -> &str {
        &self.primary
    }

    /// These patterns without the alias when `claimed` holds it.
    pub(crate) fn unclaimed(&self, claimed: &HashSet<&str>) -> Self {
        Self {
            primary: self.primary.clone(),
            alias: self
                .alias
                .clone()
                .filter(|alias| !claimed.contains(alias.as_str())),
            percent_parts: self.percent_parts.clone(),
            tail: self.tail,
        }
    }

    /// Whether a resource of these patterns refuses `path`: with a tail
    /// match, [`NtexPattern::prefix_misreads`]; otherwise whether the segment
    /// in the place of a part, counted from the end, is [`misread_as`] its
    /// text.
    pub(crate) fn resource_misreads(&self, path: &str) -> bool {
        if self.tail {
            return self.prefix_misreads(path);
        }
        self.percent_parts.iter().any(|(after, text)| {
            path.rsplit('/')
                .nth(*after)
                .is_some_and(|segment| misread_as(segment, text))
        })
    }

    /// Whether any segment of `path` is [`misread_as`] the text of a part.
    pub(crate) fn prefix_misreads(&self, path: &str) -> bool {
        path.split('/').any(|segment| {
            self.percent_parts
                .iter()
                .any(|(_, text)| misread_as(segment, text))
        })
    }

    /// Whether a static part holds `%`; neither question holds otherwise.
    pub(crate) fn can_misread(&self) -> bool {
        !self.percent_parts.is_empty()
    }

    /// The primary pattern, then the alias.
    pub(crate) fn patterns(&self) -> Vec<String> {
        std::iter::once(self.primary.clone())
            .chain(self.alias.clone())
            .collect()
    }
}

/// The segments of `segments` without each static segment `/` before a
/// segment for which [`writes`] holds: the Leptos router matches such a `/`
/// without taking a character of the path, and the segment after it writes
/// its own `/`.
fn joined(segments: &[PathSegment]) -> Vec<PathSegment> {
    segments
        .iter()
        .enumerate()
        .filter(|(at, segment)| {
            !matches!(segment, PathSegment::Static(text) if text == "/")
                || !segments[at + 1..].iter().any(writes)
        })
        .map(|(_, segment)| segment.clone())
        .collect()
}

/// Whether `segment` writes a part of a path: a static segment with a text,
/// a parameter or a wildcard.
fn writes(segment: &PathSegment) -> bool {
    match segment {
        PathSegment::Unit => false,
        PathSegment::Static(text) => !text.is_empty(),
        PathSegment::Param(_) | PathSegment::OptionalParam(_) | PathSegment::Splat(_) => true,
    }
}

/// The pieces of the pattern of `segments`, as [`NtexPattern::from_segments`]
/// describes them, with each wildcard as a tail match.
fn pieces(segments: &[PathSegment]) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    for segment in segments {
        let name = match segment {
            PathSegment::Unit => continue,
            PathSegment::Static(text) => {
                text_pieces(text, &mut pieces);
                continue;
            }
            PathSegment::Splat(name) => {
                pieces.push(Piece::Slash);
                pieces.push(Piece::Tail(name));
                continue;
            }
            PathSegment::Param(name) => name,
            PathSegment::OptionalParam(name) => {
                crate::diag::report(crate::diag::Level::Error, || {
                    "a route path still had an optional parameter after its \
                     expansion; it is registered as a required parameter"
                        .to_owned()
                });
                name
            }
        };
        pieces.push(Piece::Slash);
        pieces.push(Piece::Param(name));
    }
    pieces
}

/// Pushes to `pieces` the pieces of the static text `text`.
fn text_pieces<'a>(text: &'a str, pieces: &mut Vec<Piece<'a>>) {
    if !text.is_empty() && !text.starts_with('/') {
        pieces.push(Piece::Slash);
    }
    for (at, part) in text.split('/').enumerate() {
        if at > 0 {
            pieces.push(Piece::Slash);
        }
        if !part.is_empty() {
            pieces.push(Piece::Text(part));
        }
    }
}

/// Whether the Leptos router matches `segment` against the empty rest of a
/// path, which a wildcard before it leaves.
fn takes_nothing(segment: &PathSegment) -> bool {
    match segment {
        PathSegment::Unit | PathSegment::OptionalParam(_) | PathSegment::Splat(_) => true,
        PathSegment::Static(text) => text.is_empty(),
        PathSegment::Param(_) => false,
    }
}

/// The name that [`written`] wants for a parameter that matches a static
/// text.
const TEXT_NAME: &str = "_";

/// The text of `pieces`, in which each parameter takes its name from one
/// [`Names`].
fn written(pieces: &[Piece<'_>]) -> String {
    let last = pieces.len().saturating_sub(1);
    let mut names = Names::default();
    let mut pattern = String::new();
    for (at, piece) in pieces.iter().enumerate() {
        let (name, after) = match piece {
            Piece::Slash => {
                pattern.push('/');
                continue;
            }
            Piece::Text(text) => match compared(text) {
                None => (TEXT_NAME.to_owned(), ":$x}".to_owned()),
                Some(text) if text.contains(['{', '/']) || (at == last && text.ends_with('*')) => {
                    let mut regex = String::new();
                    for c in text.chars() {
                        if c.is_ascii_alphanumeric() || !c.is_ascii() {
                            regex.push(c);
                        } else {
                            regex.push_str(&format!("\\x{:02X}", u32::from(c)));
                        }
                    }
                    (TEXT_NAME.to_owned(), format!(":{regex}}}"))
                }
                Some(text) => {
                    pattern.push_str(&text);
                    continue;
                }
            },
            Piece::Param(name) => (ntex_name(name), "}".to_owned()),
            Piece::Tail(name) => (ntex_name(name), "}*".to_owned()),
        };
        pattern.push('{');
        pattern.push_str(&names.take(name));
        pattern.push_str(&after);
    }
    pattern
}

/// The text with which ntex-router compares a segment of a request path
/// spelled as `part` when that segment is UTF-8 once percent-decoded: `part`
/// percent-decoded, where a `%` that two hex digits do not follow stays the
/// character `%`; `None` when it is not UTF-8.
fn compared(part: &str) -> Option<String> {
    crate::path::decoded(part).ok()
}

/// The `percent_parts` of [`NtexPattern`] for `pieces`.
fn percent_parts(pieces: &[Piece<'_>]) -> Vec<(usize, String)> {
    pieces
        .iter()
        .enumerate()
        .filter_map(|(at, piece)| match piece {
            Piece::Text(text) => compared(text)
                .filter(|text| text.contains('%'))
                .map(|text| {
                    let after = pieces[at + 1..]
                        .iter()
                        .filter(|piece| matches!(piece, Piece::Slash))
                        .count();
                    (after, text)
                }),
            Piece::Slash | Piece::Param(_) | Piece::Tail(_) => None,
        })
        .collect()
}

/// Whether ntex-router reads `segment`, not UTF-8 once percent-decoded, as
/// `text`.
fn misread_as(segment: &str, text: &str) -> bool {
    crate::path::decoded(segment).is_err()
        && <ntex::url::Url as ntex::router::ResourcePath>::unquote(segment) == text
}

/// Why no request reaches a page at the first part of a static text of
/// `pieces` whose canonical spelling ([`RoutePath::canonical`], the rule by
/// which a page reads the path of a request) is refused, is not UTF-8 once
/// percent-decoded ([`compared`]), or is not the part; `None` when every
/// part is its canonical spelling and is UTF-8 so.
fn refused_part(pieces: &[Piece<'_>]) -> Option<NoListing> {
    pieces.iter().find_map(|piece| {
        let Piece::Text(part) = piece else {
            return None;
        };
        let Ok(route) = RoutePath::canonical(&format!("/{part}")) else {
            return Some(NoListing::Spelling {
                part: (*part).to_owned(),
                canonical: None,
            });
        };
        let canonical = &route.as_str()[1..];
        if compared(canonical).is_none() {
            Some(NoListing::NotUtf8 {
                part: (*part).to_owned(),
            })
        } else if canonical != *part {
            Some(NoListing::Spelling {
                part: (*part).to_owned(),
                canonical: Some(canonical.to_owned()),
            })
        } else {
            None
        }
    })
}

/// The pattern `pattern` of [`NtexPattern::from_segments`], `/` when it is
/// empty.
fn rooted(pattern: String) -> String {
    if pattern.is_empty() {
        "/".to_owned()
    } else {
        pattern
    }
}

/// The name under which ntex-router reads the parameter or wildcard named
/// `name`, as [`NtexRouteListing::path`] describes it.
fn ntex_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if c == '_' || c.is_alphanumeric() {
                c
            } else {
                '_'
            }
        })
        .collect();
    match replaced.chars().next() {
        Some(first) if first == '_' || first.is_alphabetic() => replaced,
        _ => format!("_{replaced}"),
    }
}

/// Why a path of a route has no patterns.
#[derive(Debug)]
pub(crate) enum NoListing {
    /// A required parameter, or a static segment with a text, follows a
    /// wildcard.
    AfterWildcard,
    /// A part of a static text is not UTF-8 once percent-decoded.
    NotUtf8 { part: String },
    /// A part of a static text is not in the canonical spelling, which is
    /// `canonical`, or `None` when the part decodes to `.` or `..`.
    Spelling {
        part: String,
        canonical: Option<String>,
    },
}

impl std::fmt::Display for NoListing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AfterWildcard => f.write_str(
                "the path has a required parameter, or a static segment with a text, after a \
                 wildcard, and the adapter writes a wildcard as the end of a pattern",
            ),
            Self::NotUtf8 { part } => write!(
                f,
                "the static text `{part}` is not UTF-8 once percent-decoded, and no request \
                 reaches a page at it"
            ),
            Self::Spelling {
                part,
                canonical: Some(canonical),
            } => write!(
                f,
                "the static text `{part}` is not in the canonical spelling of a path, \
                 `{canonical}`, and no request reaches a page at it"
            ),
            Self::Spelling {
                part,
                canonical: None,
            } => write!(
                f,
                "the static text `{part}` decodes to `.` or `..`, and no request reaches a page \
                 at it"
            ),
        }
    }
}

/// A route of the app that has no listing, named by the text that `Debug`
/// gives for the segments of its path, and why.
pub(crate) struct Unlisted {
    pub(crate) name: String,
    cause: NoListing,
}

impl std::fmt::Display for Unlisted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no route is registered for the route path {}: {}",
            self.name, self.cause
        )
    }
}

/// The patterns of the listings of a route whose path expands to
/// `expansions`, one for each expansion that has patterns, or why the first
/// expansion that has none has none, when no expansion has patterns.
fn listing_patterns(expansions: &[Vec<PathSegment>]) -> Result<Vec<NtexPattern>, NoListing> {
    let mut patterns = Vec::new();
    let mut cause = None;
    for path in expansions {
        match NtexPattern::from_segments(path) {
            Ok(pattern) => patterns.push(pattern),
            Err(refused) => {
                cause.get_or_insert(refused);
            }
        }
    }
    match cause {
        Some(cause) if patterns.is_empty() => Err(cause),
        _ => Ok(patterns),
    }
}

/// A route of the app with the expansions of its optional parameters and
/// the patterns of their listings, which the walk lists and whose static
/// pages `try_generate` starts.
pub(crate) struct ListedRoute {
    route: RouteListing,
    expansions: Vec<Vec<PathSegment>>,
    patterns: Vec<NtexPattern>,
}

impl ListedRoute {
    /// `route` with the patterns of its listings, or [`Unlisted`] when it has
    /// none.
    #[allow(
        clippy::disallowed_methods,
        reason = "the one place that expands the optional parameters of a route"
    )]
    pub(crate) fn of(route: RouteListing) -> Result<Self, Unlisted> {
        let expansions = route.path().to_vec().expand_optionals();
        let patterns = listing_patterns(&expansions).map_err(|cause| Unlisted {
            name: format!("{:?}", route.path()),
            cause,
        })?;
        Ok(Self {
            route,
            expansions,
            patterns,
        })
    }

    /// The route.
    pub(crate) fn route(&self) -> &RouteListing {
        &self.route
    }

    /// The patterns of the listings of the route; never empty.
    pub(crate) fn patterns(&self) -> &[NtexPattern] {
        &self.patterns
    }

    /// The pages that the prerendered parameters of the route resolve to in
    /// its expansions, each with its path as first written and its
    /// [`ArtifactPath::parse`], or `None` when the route is not static. Paths
    /// are one page when they parse to one route, or are refused and written
    /// alike.
    #[allow(
        clippy::disallowed_methods,
        reason = "the one place that resolves the static paths of a route"
    )]
    pub(crate) async fn into_static_paths(
        self,
    ) -> Option<Vec<(String, Result<ArtifactPath, PathRefusal>)>> {
        let static_route = match self.route.static_route()?.to_prerendered_params().await {
            None => StaticRoute::new(),
            Some(params) => {
                StaticRoute::new().prerender_params(move || std::future::ready(params.clone()))
            }
        };
        let mut seen = HashSet::new();
        let mut pages = Vec::new();
        for expansion in self.expansions {
            let listing = RouteListing::new(
                joined(&expansion),
                SsrMode::Static(static_route.clone()),
                [],
                [],
            );
            for path in listing.into_static_paths().await.unwrap_or_default() {
                let path = path.to_string();
                let parsed = ArtifactPath::parse(&path);
                let page = match &parsed {
                    Ok(artifact) => Ok(artifact.route().as_str().to_owned()),
                    Err(_) => Err(path.clone()),
                };
                if seen.insert(page) {
                    pages.push((path, parsed));
                }
            }
        }
        Some(pages)
    }
}

/// A listing of a route walk before it takes the runtime of its call in
/// [`NtexRouteListing::of`].
struct Listed {
    pattern: NtexPattern,
    mode: SsrMode,
    methods: Vec<Method>,
    regenerate: Vec<RegenerationFn>,
    exclude: bool,
}

trait IntoRouteListing {
    fn into_route_listing(self) -> Vec<Listed>;
}

impl IntoRouteListing for RouteListing {
    fn into_route_listing(self) -> Vec<Listed> {
        let listed = match ListedRoute::of(self) {
            Ok(listed) => listed,
            Err(unlisted) => {
                crate::diag::report(crate::diag::Level::Warn, || unlisted.to_string());
                return Vec::new();
            }
        };
        let route = listed.route();
        listed
            .patterns()
            .iter()
            .map(|pattern| Listed {
                pattern: pattern.clone(),
                mode: route.mode().clone(),
                methods: route.methods().collect(),
                regenerate: route.regenerate().into(),
                exclude: false,
            })
            .collect()
    }
}

impl Default for NtexRouteListing {
    fn default() -> Self {
        Self::new(String::new(), SsrMode::default(), [], Vec::new())
    }
}

impl NtexRouteListing {
    /// Creates a route listing from its parts.
    pub fn new(
        path: String,
        mode: SsrMode,
        methods: impl IntoIterator<Item = Method>,
        regenerate: impl Into<Vec<RegenerationFn>>,
    ) -> Self {
        Self::of(
            Listed {
                pattern: NtexPattern::verbatim(path),
                mode,
                methods: methods.into_iter().collect(),
                regenerate: regenerate.into(),
                exclude: false,
            },
            crate::static_routes::StaticRuntime::shared(),
        )
    }

    /// The listing `listed` with the runtime `runtime`.
    fn of(listed: Listed, runtime: Arc<crate::static_routes::StaticRuntime>) -> Self {
        let Listed {
            pattern,
            mode,
            methods,
            regenerate,
            exclude,
        } = listed;
        Self {
            pattern,
            mode,
            methods,
            regenerate,
            exclude,
            runtime,
        }
    }

    /// The pattern of ntex-router of this route, which an exclusion of
    /// [`generate_route_list_with_exclusions`] names to leave the route out.
    ///
    /// For a listing that a `generate_route_list*` function returns for a
    /// route of the app, it is the path of the route up to its first
    /// wildcard, that wildcard included, in which the name of each parameter
    /// and of that wildcard is the name in the route with each
    /// character other than `_` and those of `char::is_alphanumeric`
    /// replaced by `_`, and with `_` before a name that then begins with
    /// neither `_` nor a character of `char::is_alphabetic` (`:post-id` is
    /// `{post_id}`, `:1st` is `{_1st}`, and an empty name is `{_}`), and in
    /// which each part that the `/` divide the text of a static segment into
    /// is that part percent-decoded, where a `%` that two hex digits do not
    /// follow stays the character `%`. That text is written as it is, or
    /// as a parameter `{_:<regex>}` whose regex matches it alone when it
    /// holds `{` or `/`, or when it ends the path and ends with `*`. A name
    /// that a parameter before it in that path already has, `_` of such a
    /// regex included, gets `_` after it until no parameter before it has
    /// the name: the route `/:id/:id` is `/{id}/{id_}`, and two parts that
    /// hold `{` are `{_:<regex>}` and `{__:<regex>}`.
    /// A static segment `/` is left out of that path when a static segment
    /// with a text, a parameter or a wildcard of the path comes after it, so
    /// a route `post` nested in `path!("/blog/")` is `/blog/post`. The route
    /// of the static segment `a%20b` is `/a b`. ntex-router reads a segment of
    /// a request path that is not UTF-8 once percent-decoded with each byte
    /// outside a character left as `%XX`; the route of such a listing does
    /// not take a request whose path has such a segment that ntex-router
    /// reads as one of those parts, in the place of that part or, when the
    /// path of the listing ends with a wildcard, anywhere, and the request
    /// goes on to the services after it as when its path does not match:
    /// `/a%FF` does not reach the route of the static segment `a%25FF`,
    /// which `/a%25FF` reaches. For a
    /// listing of [`NtexRouteListing::new`], it is the path given there.
    pub fn path(&self) -> &str {
        self.pattern.primary()
    }

    /// The SSR rendering mode for this route.
    pub fn mode(&self) -> SsrMode {
        self.mode.clone()
    }

    /// The HTTP methods this route accepts.
    pub fn methods(&self) -> impl Iterator<Item = Method> + '_ {
        self.methods.iter().copied()
    }
}

/// Walks the Leptos router tree and returns a list of routes that can be
/// registered with ntex using [`leptos_routes_service`](crate::leptos_routes_service),
/// [`LeptosRoutes::leptos_routes`](crate::LeptosRoutes::leptos_routes) or
/// [`register_leptos_routes`](crate::register_leptos_routes).
///
/// A route whose path has a required parameter, or a static segment with a
/// text, after a wildcard has no listing, and neither has a route with a
/// static segment of which a part of the text between `/` decodes to `.` or
/// `..`, is not UTF-8 once percent-decoded, or is not in the canonical
/// spelling of a path that
/// [the guide on static routes](crate::guide::static_routes) gives, such as `a%41b`, whose canonical spelling is `aAb`, and
/// `café`, whose canonical spelling is `caf%C3%A9`. The walk reports such a
/// route with a warning: a `tracing` event with the target
/// `leptos_ntex_unofficial::diag` with the `tracing` feature, a line on
/// stderr without it.
///
/// `leptos_router` gives the walk the segments of a route and of the routes
/// that it is nested in as one path, and the listings of the route are
/// written from that path with each subset of its optional parameters kept
/// and the others left out, as those of one route with these segments. The
/// Leptos router can match a route nested in a route with an optional
/// parameter at other paths than it matches that one route, and a listing of
/// one route with two or more optional parameters can take a path at which
/// the Leptos router does not match that route.
///
/// The app is walked in a reactive scope of its own: a new root reactive
/// Owner with a shared context for server rendering, and the Owners nested in
/// it, on the calling thread. The tasks of the walk are the tasks spawned
/// through [`NtexExecutor`](crate::NtexExecutor) or the `Server::spawn` of
/// [`NtexServerFnBackend`](crate::NtexServerFnBackend):
///
/// - in that scope before the walk ends, such as the task of a `Resource`
///   created outside the routes: the walk keeps such a task and destroys it
///   as the walk ends;
/// - on the calling thread while the walk ends, such as by an `on_cleanup`
///   hook or by the destructor of a task that the walk keeps: such a task is
///   destroyed at once, before the call that spawns it returns, and
///   `Server::spawn` returns an error for it.
///
/// The walk hands none of them to the ntex runtime, so it needs no running
/// ntex runtime for them. The steps below run before this function returns,
/// and the walk ends in the first two of them:
///
/// - the tasks that the walk keeps are destroyed;
/// - the adapter cleans up the root Owner of the walk once, with no Owner
///   current: an `on_cleanup` hook that runs then runs without a current
///   Owner, and a panic in that cleanup is reported once and does not leave
///   this function;
/// - the Owner that was current where this function was called is current
///   again.
///
/// When the app panics during the walk, the panic continues from this
/// function with its payload after the steps above, without a report of the
/// adapter, and `RouteList::is_generating` returns `false` on this thread
/// afterwards.
///
/// With `leptos_router` 0.8.15 and `leptos_server` 0.8.7, a walk
/// suppresses the loading of resources through one flag of the process,
/// which the end of any walk clears. The walks of the `generate_route_list*`
/// functions on different threads run one at a time, so the end of one of
/// them does not end the suppression for the other.
///
/// A walk of these functions does not overlap the following calls, polls and
/// destructions of application code that the adapter makes on another thread,
/// where that code starts no walk of these functions:
///
/// - the code that the application gave for a route or a service, or to
///   [`handle_response_inner`](crate::handle_response_inner), as it runs in
///   each poll and in the destruction of the future with which a route that a
///   function of this crate builds answers a request or that
///   `handle_response_inner` returns, and in a run of a service that
///   [`get_server_fn_service`](crate::get_server_fn_service) returned and in
///   the polls and the destruction of the future of that run, such as
///   the code of a page of a route of `leptos_routes_service*`,
///   [`LeptosRoutes`](crate::LeptosRoutes) or
///   [`register_leptos_routes`](crate::register_leptos_routes), of a page of a
///   `render_app_*` route and of the shell of the file fallback, the
///   additional context of a route, also for a file that
///   `file_and_error_handler_with_context` finds, and a server function with
///   its middleware;
/// - the polls and the destruction of the body of the response of such a
///   route, and of the streams of the regeneration of a static route;
/// - the polls and the destruction of a task spawned through
///   [`NtexExecutor`](crate::NtexExecutor) or through the `Server::spawn` of
///   [`NtexServerFnBackend`](crate::NtexServerFnBackend), and of the task in
///   which the adapter renders the page of a static route for a request, and
///   the destruction of the payload of a panic of such a task;
/// - the `on_cleanup` hooks that run as the adapter cleans up the root Owner
///   of such a page, of a server function or of the render of a static route;
/// - the call of the function of a [`PanicResponse`](crate::PanicResponse)
///   registered with `App::with_config`, and the polls of the body of its
///   response;
/// - the polls and the destruction, also before its first poll, of the future
///   of [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate),
///   which destroy the values of the application that the generator holds;
/// - the destruction of the values of the application that the handler of a
///   route holds, as ntex drops the service of the route, for a route that a
///   `render_app_*` function, `file_and_error_handler`,
///   `file_and_error_handler_with_context` or
///   `handle_server_fns_with_context` returns, or that is the route of
///   `leptos_routes_service*`, `LeptosRoutes` or `register_leptos_routes` for
///   the listing of a static route;
/// - the calls of `Clone` of the app and of the additional context that a
///   `leptos_routes_service*` function, a method of `LeptosRoutes` or
///   `register_leptos_routes` takes, which it makes for the routes that it
///   registers, and the destruction, as it returns, of the listings, the app
///   and the additional context that it takes;
/// - the destruction of the function of a `PanicResponse` registered with
///   `App::with_config`, as ntex drops the service of the application;
/// - the destruction of the middleware of the function of a service that
///   `get_server_fn_service` returned, as the service is dropped after a run
///   of it.
///
/// The walk waits until that thread returns from the outermost of them, so a
/// resource that such code creates loads, and a call or poll of the code of
/// such a page that starts during the walk waits until the walk ends. For a
/// walk of these functions that the code of a page of such a route rendered
/// as `Async` calls, a call or poll of the code of a page of such a route
/// rendered as `Async` on another thread that starts during that walk waits
/// until the walk ends. A walk on another thread that waits for the code of
/// the page that calls such a walk goes on once that code calls the walk, and
/// a resource that this page creates as it renders after that walk returned
/// loads. Do not call this function while holding a lock for which
/// application code that the adapter runs on another thread, in a call, poll
/// or destruction, can wait. In the same way, do not hold a lock for which the
/// app of a walk of these functions on another thread can wait while making
/// the adapter run one of the calls, polls and destructions in the list above,
/// for example by calling `LeptosRoutes::leptos_routes`, by polling or dropping
/// the future of `StaticRouteGenerator::try_generate`, or by dropping a service
/// or a value that the list names: that call, poll or destruction waits until
/// the walk ends. Nor make application code that the adapter runs block its
/// thread until another of these calls, polls and destructions has run on
/// another thread: when a walk of these functions starts on a third thread
/// meanwhile, the walk waits for the first thread, the other call, poll or
/// destruction may wait for the walk, and then none of the three goes on.
///
/// The list above does not name these: the destruction of a
/// [`NtexRouteListing`] or a [`StaticRouteGenerator`] that the application
/// holds or drops, with the values of the application that it holds; the
/// destruction of a value of the application in a copy that the application
/// keeps itself; a walk of `RouteList::generate` of `leptos_router` that the
/// application calls directly, which is no walk of these functions; the call
/// with which the task of the connection of a WebSocket server function
/// builds, in the input error type of the function, the terminal input error
/// that the rustdoc of `try_into_websocket` of
/// [`NtexRequest`](crate::NtexRequest) gives, and the destruction in that
/// task of the messages that the function gave its outgoing stream; the
/// calls that the adapter makes of a subscriber of `tracing`, such as around
/// each poll and the destruction of the future of a route.
/// [`try_init_executor`] says when a resource that a task of an executor
/// other than [`NtexExecutor`](crate::NtexExecutor) creates during a walk of
/// these functions on another thread does not load.
///
/// What this documentation says about walks and code on different threads
/// need not hold for a walk, nor for application code that the adapter runs,
/// on a thread whose thread-local values are being destroyed.
///
/// A walk of these functions that the app of a walk of these functions
/// calls on the same thread runs inside that walk, and its end clears the
/// flag for the rest of the enclosing walk: a resource that the app of the
/// enclosing walk creates once the inner walk returned loads. The routes
/// that this app renders once the inner walk returned are not in the list
/// that the enclosing walk returns.
///
/// The other `generate_route_list*` functions walk the app in the same way.
pub fn generate_route_list<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
) -> Vec<NtexRouteListing>
where
    IV: IntoView + 'static,
{
    walk(app_fn, None, || {})
}

/// Like [`generate_route_list`] but also returns a [`StaticRouteGenerator`]
/// for building prerendered HTML files for [`SsrMode::Static`] routes.
pub fn generate_route_list_with_ssg<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, None, || {})
}

/// Like [`generate_route_list`], but leaves out of the list the listings
/// that `excluded_routes` names, so that the application can register a
/// handler of its own at the path of such a route.
///
/// A string of `excluded_routes` names each listing whose
/// [`path`](NtexRouteListing::path) is equal to it: `/p/{post_id}` names the
/// listing of the route `/p/:post-id`, and `/files/{rest}*` that of the
/// route `/files/*rest`. A string that is equal to the path of no listing
/// leaves every listing in the list: `/p/:post-id` and `/files/*rest`, these
/// routes as Leptos writes them, and `/p` and `/files`, parts of the paths of
/// their listings, name neither of these listings.
///
/// For each string of `excluded_routes`, whether or not it names a listing,
/// the list has an excluded listing: a listing whose
/// [`path`](NtexRouteListing::path) is that string, with the default mode
/// and no methods. A string of `excluded_routes` can also be the path of a
/// server function, as [`server_fn_paths`](crate::server_fn_paths) returns
/// it: the rustdoc of [`LeptosRoutes`](crate::LeptosRoutes) says what the
/// registration of the routes does with an excluded listing, for the route
/// of a listing and for the route of a server function.
pub fn generate_route_list_with_exclusions<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
) -> Vec<NtexRouteListing>
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, || {})
}

/// Combines [`generate_route_list_with_exclusions`], which says what
/// `excluded_routes` names, and [`generate_route_list_with_ssg`].
///
/// The exclusions do **not** narrow the
/// [`StaticRouteGenerator`]: it prerenders excluded `SsrMode::Static`
/// routes too. Build the generator from a filtered app if you need SSG to
/// skip a route.
pub fn generate_route_list_with_exclusions_and_ssg<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, || {})
}

/// Attempts to install [`NtexExecutor`](crate::NtexExecutor), the executor
/// of the adapter, with [`any_spawner`].
///
/// The adapter makes one installation attempt per process, in whichever of
/// the following comes first:
///
/// - a call of this function;
/// - a route walk of one of the `generate_route_list*` functions, such as
///   [`generate_route_list`], before the walk calls the application;
/// - the building of a route whose handler runs application code, in the
///   call that returns or registers the route and not at its first request:
///   the route of one of the `render_app_*` functions, such as
///   [`render_app_to_stream`](crate::render_app_to_stream), of
///   [`handle_server_fns`](crate::handle_server_fns), of
///   [`handle_server_fns_with_context`](crate::handle_server_fns_with_context),
///   of [`file_and_error_handler`](crate::file_and_error_handler) or of
///   [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context),
///   and each route that a method of [`LeptosRoutes`](crate::LeptosRoutes),
///   [`register_leptos_routes`](crate::register_leptos_routes),
///   [`leptos_routes_service`](crate::leptos_routes_service) or
///   [`leptos_routes_service_with_context`](crate::leptos_routes_service_with_context)
///   builds for a server function or for the page of a listing;
/// - a call of [`handle_response_inner`](crate::handle_response_inner),
///   before the future that it returns is polled;
/// - a call of [`get_server_fn_service`](crate::get_server_fn_service);
/// - the first poll of the future that
///   [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
///   returns.
///
/// No other function of this crate makes the attempt,
/// [`site_pkg_dir_service`](crate::site_pkg_dir_service) included. The
/// attempts other than a call of this function are the lazy installations
/// below. An application need not call this function; called before the
/// others at startup, it makes the attempt itself and returns its outcome.
///
/// Safe to call repeatedly: once this crate has installed its own
/// executor, later calls return `Ok(())` without touching
/// `any_spawner` again. If a foreign executor was already installed, a lazy
/// installation writes a warning about it only when it, and not a call of
/// this function, made the one installation attempt of the process.
///
/// When another executor was installed first, the adapter does not replace
/// it, and `any_spawner` hands no task spawned through it, such as one of
/// `leptos::task::spawn`, to [`NtexExecutor`](crate::NtexExecutor). After an
/// installation of `any_spawner::Executor::init_custom_executor`,
/// `any_spawner` hands each such task to the executor of that installation.
/// After an installation of
/// `any_spawner::Executor::init_local_custom_executor`, which keeps its
/// executor for the thread of the call, `any_spawner` hands a task spawned
/// on that thread before the destruction of the thread-local values of that
/// thread begins to the executor of that installation, and a task spawned
/// on a thread on which that function was not called to no executor: what
/// the spawn does there is the behavior of `any_spawner`, which the adapter
/// does not change. After an installation of
/// `any_spawner::Executor::init_tokio`, a spawn through `any_spawner` is a
/// call of `tokio::spawn`, and a local spawn, such as one of
/// `leptos::task::spawn_local`, a call of `tokio::task::spawn_local`. In a
/// poll of a future that ntex runs on the thread of a System or of an
/// Arbiter, when the application itself entered no Tokio runtime and no
/// `LocalSet` there, such a call panics in the code that spawns with the
/// default backend of ntex, Neon, which enters neither; with the Tokio
/// backend, the `tokio` feature of ntex, the call gives the task to the Tokio
/// runtime, and a local spawn to the `LocalSet`, inside which ntex polls that
/// future. For a task that the executor that received it polls on
/// a thread other than the one of a request, access to the
/// [`Request`](crate::Request) of that request is access away from its
/// origin thread, which the rustdoc of [`Request`](crate::Request) and of
/// [`Request::with`](crate::Request::with) describes.
///
/// A task that `any_spawner` hands to an executor other than
/// [`NtexExecutor`](crate::NtexExecutor), polled by that executor outside the
/// calls, polls and destructions in which the adapter runs application code,
/// can run while a route walk of [`generate_route_list`] on another thread
/// suppresses the loading of resources, and a resource that it creates then
/// does not load.
///
/// # Errors
///
/// Returns the `AlreadySet` variant of
/// [`ExecutorError`](any_spawner::ExecutorError) when the installation
/// attempt of the process found an executor already installed with
/// `any_spawner`; each later call then returns it as well.
pub fn try_init_executor() -> Result<(), any_spawner::ExecutorError> {
    crate::entry::install()
}

/// Most general form of route list generation — lets you inject additional
/// values into the reactive context while the routes are being walked. The
/// section "Provided context types" of
/// [the guide on the runtime](crate::guide::runtime) says which contexts the
/// walk has.
///
/// Its `excluded_routes` and its generator are as
/// [`generate_route_list_with_exclusions_and_ssg`] says.
pub fn generate_route_list_with_exclusions_and_ssg_and_context<IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
    additional_context: impl Fn() + 'static + Send + Clone,
) -> (Vec<NtexRouteListing>, StaticRouteGenerator)
where
    IV: IntoView + 'static,
{
    walk(app_fn, excluded_routes, additional_context)
}

/// What a `generate_route_list*` function returns of the listings and the
/// generator of its walk.
trait Walked: Sized {
    /// This result, and the generator when this result does not hold it.
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>);
}

impl Walked for Vec<NtexRouteListing> {
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>) {
        (listings, Some(generator))
    }
}

impl Walked for (Vec<NtexRouteListing>, StaticRouteGenerator) {
    fn split(
        listings: Vec<NtexRouteListing>,
        generator: StaticRouteGenerator,
    ) -> (Self, Option<StaticRouteGenerator>) {
        ((listings, generator), None)
    }
}

/// The values of the application that [`walk`] owns and does not return:
/// its `app_fn` and `additional_context`, and the generator when its result
/// does not hold it. Dropping it destroys each of them as a step of one
/// [`finish_all`](crate::owner::finish_all) batch.
struct Unreturned<A: 'static, C: 'static> {
    app_fn: Option<A>,
    additional_context: Option<C>,
    generator: Option<StaticRouteGenerator>,
}

impl<A: 'static, C: 'static> Drop for Unreturned<A, C> {
    fn drop(&mut self) {
        let generator = self.generator.take();
        let app_fn = self.app_fn.take();
        let additional_context = self.additional_context.take();
        crate::owner::finish_all([
            Box::new(move || drop(generator)) as Box<dyn FnOnce()>,
            Box::new(move || drop(app_fn)),
            Box::new(move || drop(additional_context)),
        ]);
    }
}

/// The walk of the `generate_route_list*` functions, which returns what
/// [`Walked::split`] keeps.
///
/// Its `app_fn`, its `additional_context` and the generator that
/// [`Walked::split`] does not keep are in an [`Unreturned`], which drops
/// after the other values of the walk, also when the app panics, inside the
/// [`exclusive`](crate::routes::walk_gate::exclusive) of the walk.
fn walk<W: Walked, IV>(
    app_fn: impl Fn() -> IV + 'static + Send + Clone,
    excluded_routes: Option<Vec<String>>,
    additional_context: impl Fn() + 'static + Send + Clone,
) -> W
where
    IV: IntoView + 'static,
{
    crate::routes::walk_gate::exclusive(move || {
        let mut unreturned = Unreturned {
            app_fn: Some(app_fn),
            additional_context: Some(AppContext::new(additional_context)),
            generator: None,
        };
        let app_fn = unreturned
            .app_fn
            .as_ref()
            .expect("owned until the walk returns");
        let additional_context = unreturned
            .additional_context
            .as_ref()
            .expect("owned until the walk returns");
        // One generated list and its generator share a runtime of their own, so
        // that listings composed by hand elsewhere in the process stay independent.
        let runtime = Arc::new(crate::static_routes::StaticRuntime::default());
        let (routes, generator) = crate::entry::traverse(|| {
            Environment::Discovery.provide(additional_context.by_ref());
            let routes = RouteList::generate(app_fn).unwrap_or_default();
            // The generator is created under the root Owner of the walk.
            let generator = StaticRouteGenerator::with_runtime(
                &routes,
                app_fn.clone(),
                additional_context.clone(),
                runtime.clone(),
            );
            (routes, generator)
        });

        let routes = routes.into_inner();

        // An app without routes still serves the shell at `/`. Exclusions apply to
        // that synthetic listing too, so an excluded `/` leaves the root to a
        // custom handler.
        let mut routes = if routes.is_empty() {
            vec![Listed {
                pattern: NtexPattern::literal("/"),
                mode: Default::default(),
                methods: vec![Method::Get],
                regenerate: Vec::new(),
                exclude: false,
            }]
        } else {
            routes
                .into_iter()
                .flat_map(IntoRouteListing::into_route_listing)
                .collect()
        };

        if let Some(excluded_routes) = &excluded_routes {
            routes.retain(|p| !excluded_routes.iter().any(|e| e == p.pattern.primary()))
        }

        let excluded = excluded_routes.into_iter().flatten().map(|path| Listed {
            pattern: NtexPattern::verbatim(path),
            mode: Default::default(),
            methods: Vec::new(),
            regenerate: Vec::new(),
            exclude: true,
        });

        let listings = routes
            .into_iter()
            .chain(excluded)
            .map(|listed| NtexRouteListing::of(listed, runtime.clone()))
            .collect();
        let (walked, discarded) = W::split(listings, generator);
        unreturned.generator = discarded;
        walked
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lets_expect::lets_expect;
    use std::sync::Mutex;

    // ----- generate_route_list_with_exclusions_and_ssg_and_context -------
    // The most general form, behind every public `generate_route_list*`:
    // (1) the `additional_context` closure runs during route generation, and
    // (2) the placeholder listing made for an excluded path carries the
    // documented defaults, not the data of the real route, with
    // `exclude == true`.
    use leptos::prelude::*;

    #[component]
    fn ContextProbeApp() -> impl IntoView {
        leptos_meta::provide_meta_context();
        view! { <h1>"probe"</h1> }
    }

    // Runs `generate_route_list_with_exclusions_and_ssg_and_context`, marking
    // `ran` once `additional_context` executes inside route generation.
    fn context_ran_during_generation(excluded: Option<Vec<String>>) -> bool {
        let ran = Arc::new(Mutex::new(false));
        let ran_inner = ran.clone();
        let _ = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            ContextProbeApp,
            excluded,
            move || {
                *ran_inner.lock().expect("ran mutex poisoned") = true;
            },
        );
        *ran.lock().expect("ran mutex poisoned")
    }

    lets_expect! {
        expect(context_ran_during_generation(None)) as whether_additional_context_ran {
            to runs_the_additional_context_closure_during_generation {
                be_true
            }
        }
    }

    // The excluded-tail placeholder listing: built directly from the
    // `excluded_routes` list, independent of whether that path also
    // happens to be a real route. Its `mode`/`methods`/`regenerate` must
    // stay the documented placeholder defaults while `exclude` is `true`.
    fn excluded_placeholder_listing() -> NtexRouteListing {
        let (routes, _generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            ContextProbeApp,
            Some(vec!["/not-a-real-route".to_string()]),
            || {},
        );
        routes
            .into_iter()
            .find(|listing| listing.exclude)
            .expect("an excluded placeholder listing must be present")
    }

    lets_expect! {
        expect(excluded_placeholder_listing()) as the_excluded_placeholder_listing {
            to carries_the_documented_placeholder_defaults {
                have(mode()) equal(SsrMode::default()),
                have(methods().collect::<Vec<_>>()) equal(Vec::<Method>::new()),
                have(regenerate.is_empty()) be_true,
                have(exclude) be_true,
            }
        }
    }
}

#[cfg(all(test, feature = "tracing"))]
#[path = "routes/path_event_specs.rs"]
mod path_event_specs;

#[cfg(test)]
#[path = "routes/pattern_specs.rs"]
pub(crate) mod pattern_specs;

#[cfg(test)]
#[path = "routes/static_path_specs.rs"]
mod static_path_specs;
