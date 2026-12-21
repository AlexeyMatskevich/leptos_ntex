//! Files under a site root, named by the segments of a request path, and the
//! spelling of a path that a page is rendered for.
//!
//! A [`Relative`] path is built only here, and only from names that
//! [`storable`] accepts at their position below the site root.

use percent_encoding::{AsciiSet, CONTROLS};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Why a path names no file under the site root, or no route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathRefusal {
    /// The path has no name of a file, or a name is empty.
    Empty,
    /// A segment is not UTF-8 after percent-decoding.
    NotUtf8,
    /// A segment is `..`, or a `.` that the path does not skip.
    DotSegment,
    /// A name that [`storable`] hides.
    Hidden,
    /// A name holds a control character, `/` or `\`, or is not a single
    /// plain component of a path.
    ForbiddenCharacter,
    /// The path is neither empty nor begins with `/`.
    NotAbsolute,
    /// The path is not in the spelling that [`RoutePath::canonical`] gives
    /// it.
    NotCanonical,
    /// A segment that [`ArtifactPath::parse`] reserves: it would name the file
    /// of another static page, or a directory at the name of the file of
    /// another static page.
    ReservedName,
}

/// The directory of well-known URIs (RFC 8615), which is defined only in the
/// first segment of a path.
const WELL_KNOWN: &str = ".well-known";

/// The code points that HFS Plus ignores when it compares two names, as the
/// string comparison algorithm of Apple Technical Note TN1150, "HFS Plus
/// Volume Format", lists them:
/// <https://developer.apple.com/library/archive/technotes/tn/tn1150.html#StringComparisonAlgorithm>.
const HFS_PLUS_IGNORED: [char; 16] = [
    '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
    '\u{202E}', '\u{206A}', '\u{206B}', '\u{206C}', '\u{206D}', '\u{206E}', '\u{206F}', '\u{FEFF}',
];

/// `name` without the code points of [`HFS_PLUS_IGNORED`]: the form in
/// which [`storable`] and [`ArtifactPath::parse`] test whether a name is
/// hidden or reserved. Their other checks read the name as it is.
fn without_ignored(name: &str) -> Cow<'_, str> {
    if name.contains(HFS_PLUS_IGNORED) {
        Cow::Owned(name.replace(HFS_PLUS_IGNORED, ""))
    } else {
        Cow::Borrowed(name)
    }
}

/// Whether `name` may name a component of a file under the site root.
///
/// `position` is the number of components between the site root and this
/// one, so the first component of a path under the site root is at position
/// 0; `directory` tells whether the component is a directory of the file
/// rather than the file itself. The name is accepted when it is not empty,
/// holds no control character (`char::is_control`), no `/` and no `\`, is
/// not hidden, and is a single plain component of a path on the target
/// platform. A name is hidden when it begins with `.` once the code points of
/// [`HFS_PLUS_IGNORED`] are removed, unless it is exactly the directory
/// `.well-known` at position 0.
///
/// The rule is applied to the names of the file that is opened or written,
/// not to the segments of the request, so a page whose file name would
/// begin with `.` is refused as well.
pub(crate) fn storable(name: &str, position: usize, directory: bool) -> Result<(), PathRefusal> {
    if name.is_empty() {
        return Err(PathRefusal::Empty);
    }
    if name
        .chars()
        .any(|character| character.is_control() || character == '/' || character == '\\')
    {
        return Err(PathRefusal::ForbiddenCharacter);
    }
    if without_ignored(name).starts_with('.') && !(directory && position == 0 && name == WELL_KNOWN)
    {
        return Err(PathRefusal::Hidden);
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(component)), None) if component == OsStr::new(name) => Ok(()),
        _ => Err(PathRefusal::ForbiddenCharacter),
    }
}

/// A path relative to the directory that it was built for, which is the
/// site root or a directory below it. [`storable`] accepted each of its names
/// at the position of that name below the site root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Relative(PathBuf);

impl Relative {
    /// The path of `names`, the last of which is the file, under a directory
    /// that is `depth` components below the site root.
    fn of_names(depth: usize, names: &[String]) -> Result<Self, PathRefusal> {
        let last = names.len().checked_sub(1).ok_or(PathRefusal::Empty)?;
        let mut path = PathBuf::new();
        for (index, name) in names.iter().enumerate() {
            storable(name, depth + index, index != last)?;
            path.push(name);
        }
        Ok(Self(path))
    }

    pub(crate) fn as_path(&self) -> &Path {
        &self.0
    }
}

/// The percent-decoded name of a path segment.
pub(crate) fn decoded(segment: &str) -> Result<String, PathRefusal> {
    percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map(Cow::into_owned)
        .map_err(|_| PathRefusal::NotUtf8)
}

/// The file that a request for a served file names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AssetPath(Relative);

impl AssetPath {
    /// Parses `raw_tail`, the percent-encoded part of the request path below
    /// a directory served `depth` components below the site root. Empty
    /// segments and `.` are skipped, `..` is refused.
    pub(crate) fn parse(raw_tail: &str, depth: usize) -> Result<Self, PathRefusal> {
        let mut names = Vec::new();
        for segment in raw_tail.split('/').filter(|segment| !segment.is_empty()) {
            let name = decoded(segment)?;
            match name.as_str() {
                "." => {}
                ".." => return Err(PathRefusal::DotSegment),
                _ => names.push(name),
            }
        }
        Relative::of_names(depth, &names).map(Self)
    }

    /// The file under the served directory.
    pub(crate) fn relative(&self) -> &Relative {
        &self.0
    }
}

/// The ASCII bytes that [`RoutePath::canonical`] writes as `%XX`;
/// `percent_encode` writes every byte outside ASCII that way as well.
///
/// Every byte that `url` writes as `%XX` in a path is here, so that the
/// Leptos router reads the canonical spelling as it is. `url` 2.5.9 writes `^`
/// that way; 2.5.8 leaves it as it is, and both leave `%5E`.
const ROUTE_ENCODED: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'\\')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// A path in the one spelling that a page is rendered for: the path of the
/// URL that the Leptos router of a page reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoutePath(String);

impl RoutePath {
    /// The spelling of `raw`, a path that begins with `/`; the empty path is
    /// `/`.
    ///
    /// Each segment of `raw` is percent-decoded, where a `%` that two hex
    /// digits do not follow stays the character `%`, and is encoded again:
    /// ASCII from `!` to `~` other than `"`, `#`, `%`, `/`, `<`, `>`, `?`,
    /// `\`, `^`, `` ` ``, `{` and `}` is written as it is, and every other byte
    /// as `%XX` with uppercase hex digits. Two paths whose segments decode to the
    /// same bytes therefore have one spelling. Empty segments and a final `/`
    /// are kept. A segment that decodes to `.` or `..` is refused.
    pub(crate) fn canonical(raw: &str) -> Result<Self, PathRefusal> {
        let rest = if raw.is_empty() {
            ""
        } else {
            raw.strip_prefix('/').ok_or(PathRefusal::NotAbsolute)?
        };
        let mut spelling = String::with_capacity(raw.len() + 1);
        for segment in rest.split('/') {
            let bytes: Cow<'_, [u8]> = percent_encoding::percent_decode_str(segment).into();
            if *bytes == *b"." || *bytes == *b".." {
                return Err(PathRefusal::DotSegment);
            }
            spelling.push('/');
            spelling.extend(percent_encoding::percent_encode(&bytes, ROUTE_ENCODED));
        }
        Ok(Self(spelling))
    }

    /// [`RoutePath::canonical`] of `raw` when `raw` is in that spelling.
    ///
    /// # Errors
    ///
    /// The refusal of `canonical`, and [`PathRefusal::NotCanonical`] when
    /// `raw` is not the spelling that it gives.
    pub(crate) fn spelled(raw: &str) -> Result<Self, PathRefusal> {
        let route = Self::canonical(raw)?;
        if route.as_str() != raw {
            return Err(PathRefusal::NotCanonical);
        }
        Ok(route)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// The segments after the leading `/`, as they are spelled.
    fn segments(&self) -> std::str::Split<'_, char> {
        self.0[1..].split('/')
    }
}

/// Whether `name` ends with `.html` in any ASCII case.
fn ends_with_html(name: &str) -> bool {
    let suffix = b".html";
    name.len() >= suffix.len()
        && name.as_bytes()[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// A static page: the path it is rendered for and the HTML file under the
/// site root it is stored in, both from one parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArtifactPath {
    route: RoutePath,
    file: Relative,
}

impl ArtifactPath {
    /// Parses `path`, a request path or a path that static generation
    /// resolved, which is URL text: characters that a URL path cannot hold
    /// are part of a name, and `%XX` is percent-encoded text.
    ///
    /// The route is [`RoutePath::canonical`] of `path`, and the file is named
    /// by the percent-decoded segments of the route: a route that ends with
    /// `/` names its `index.html`, and any other route names its last segment
    /// with `.html` appended. Each name of the file must be UTF-8 and pass
    /// [`storable`], so an empty segment other than the last one is refused.
    ///
    /// A last segment that decodes to `index` and a segment before the last
    /// that decodes to a name ending with `.html` are refused as
    /// [`PathRefusal::ReservedName`]. The name of the file of a page then
    /// ends with `.html` and the name of a directory does not, and
    /// `index.html` is named only by a route that ends with `/`, so two
    /// routes do not name one file, and the file of one route is not a
    /// directory of the file of another. Both comparisons ignore ASCII case
    /// and the code points of [`HFS_PLUS_IGNORED`]; other names that a file
    /// system may treat as one, such as names that differ in the case of
    /// letters outside ASCII or in Unicode normalization, are not compared.
    pub(crate) fn parse(path: &str) -> Result<Self, PathRefusal> {
        let route = RoutePath::canonical(path)?;
        let mut names = route
            .segments()
            .map(decoded)
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((last, directories)) = names.split_last() {
            if without_ignored(last).eq_ignore_ascii_case("index") {
                return Err(PathRefusal::ReservedName);
            }
            if directories
                .iter()
                .any(|name| ends_with_html(&without_ignored(name)))
            {
                return Err(PathRefusal::ReservedName);
            }
        }
        if let Some(last) = names.last_mut() {
            if last.is_empty() {
                last.push_str("index");
            }
            last.push_str(".html");
        }
        let file = Relative::of_names(0, &names)?;
        Ok(Self { route, file })
    }

    /// The path that the page is rendered for.
    pub(crate) fn route(&self) -> &RoutePath {
        &self.route
    }

    /// The file under the site root that the page is stored in.
    pub(crate) fn file(&self) -> &Relative {
        &self.file
    }
}

/// Specifications name a static page by a path literal; a literal that
/// [`ArtifactPath::parse`] refuses fails the specification.
#[cfg(test)]
impl From<&str> for ArtifactPath {
    fn from(path: &str) -> Self {
        Self::parse(path).unwrap_or_else(|refusal| panic!("{path:?} is refused: {refusal:?}"))
    }
}

#[cfg(test)]
#[path = "path_specs.rs"]
mod specs;
