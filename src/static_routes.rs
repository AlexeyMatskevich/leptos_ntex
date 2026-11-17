//! Static (SSG) route generation and the internal catch-all route used by
//! [`leptos_routes_service_with_context`](crate::leptos_routes_service_with_context).
//!
//! Hosts [`StaticRouteGenerator`] (which writes every
//! [`SsrMode::Static`](leptos_router::SsrMode) route to disk), the
//! durable response snapshots, regeneration coordination and capability-scoped
//! filesystem operations.

mod generation;
mod policy;
mod publication;
mod record;
mod scratch;
mod storage;
mod work;

#[cfg(test)]
pub(crate) mod publication_fixture;
#[cfg(test)]
mod publication_specs;

use generation::Generation;
#[cfg(test)]
pub(crate) use publication::Step as PublicationStep;
use work::{Admission, Demand, Entry, NotAdmitted, Report, WhileOpen};

use policy::{Permit, PolicyState};
pub use policy::{
    StaticPolicyError, StaticRoutePolicy, StaticStorageError, StaticStorageLimits, StaticWorkLimits,
};

#[cfg(test)]
use crate::checkpoint::{AsyncStep, BlockingStep, Key, Observed};
use futures::StreamExt;
use futures::future::LocalBoxFuture;
use leptos::{IntoView, config::LeptosOptions, reactive::owner::Owner};
use leptos_meta::ServerMetaContext;
use leptos_router::{RouteList, static_routes::RegenerationFn};
use ntex::http::{StatusCode, header};
use ntex::web::{HttpResponse, State};
use or_poisoned::OrPoisoned;
#[cfg(test)]
use publication_fixture::{is_stray_entry, publish, static_path, write_at_site_root};
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::entry::{Refusal, Reply};
use crate::environment::{AppContext, Environment, RouteMethod};
use crate::fs_boundary::Opened;
use crate::fs_boundary::RootKey;
use crate::owner::{Life, Stopped};
use crate::path::{ArtifactPath, RoutePath};
use crate::render::async_stream_builder;
use crate::representation::{RecordTag, Representation};
use crate::response::{ResponseOptions, ResponseParts};

/// Coordination belongs to one generated application route list. It stores
/// only active work; response metadata is always read from durable artifacts.
#[derive(Default, Debug)]
pub(crate) struct StaticRuntime {
    policy: Mutex<PolicyState>,
    work: Mutex<work::Registry>,
    /// The works this runtime has registered.
    #[cfg(test)]
    started: std::sync::atomic::AtomicUsize,
    /// The wakers that `until_waiting_callers` left for the next transition
    /// of a work of this runtime.
    #[cfg(test)]
    transitions: Mutex<Vec<std::task::Waker>>,
}

impl StaticRuntime {
    /// The runtime behind every listing and generator that is composed by hand
    /// rather than produced by one `generate_route_list*` call. Sharing it is
    /// what lets a policy bound through either side govern both, and what
    /// keeps startup and request renders of one path in one generation.
    pub(crate) fn shared() -> Arc<Self> {
        static SHARED: std::sync::LazyLock<Arc<StaticRuntime>> =
            std::sync::LazyLock::new(Arc::default);
        SHARED.clone()
    }
}

/// The result of one completed static render.
#[derive(Clone)]
enum StaticOutcome {
    /// The representation was published to disk and is served from there.
    Published,
    /// An error response is returned as rendered and never published.
    Inline(RenderedPage),
}

/// A rendered page that is not published: its HTML, the status of its
/// response, and the other fields that the render set through
/// `ResponseOptions`.
#[derive(Clone, Debug)]
pub(crate) struct RenderedPage {
    html: String,
    status: StatusCode,
    /// What the render set through `ResponseOptions`, without the status.
    parts: ResponseParts,
}

impl RenderedPage {
    /// The page of `html` with `status` and with `parts` without its
    /// status.
    fn new(html: String, status: StatusCode, mut parts: ResponseParts) -> Self {
        parts.status = None;
        Self {
            html,
            status,
            parts,
        }
    }

    /// The response of the page, with `status` and the `Content-Type`
    /// [`HTML_UTF8`](crate::response::HTML_UTF8), and what the render set
    /// besides the status.
    pub(crate) fn into_response(self) -> (HttpResponse, ResponseParts) {
        (
            HttpResponse::builder(self.status)
                .content_type(crate::response::HTML_UTF8.as_ref())
                .body(self.html),
            self.parts,
        )
    }
}

type StaticResult = Result<StaticOutcome, Failure>;
type RenderedRoute = Result<(Life, String), Failure>;

/// What a caller of static generation receives in place of an outcome.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    error: StaticPolicyError,
    /// What the failure carries besides its error.
    carries: Carries,
}

/// What a [`Failure`] carries besides its error.
#[derive(Clone, Debug)]
enum Carries {
    /// The cause that stopped the generation: for a failure of
    /// [`render_stopped`], the cause of the stop of the life of the render,
    /// [`Stopped::Panicked`] or [`Stopped::ScopeClosed`], and for the failure
    /// that `Ended::error` gives for a task of the generation that panicked,
    /// [`Stopped::Panicked`].
    Stop(Stopped),
    /// The page that the render gave, for the failure of its publication
    /// with [`StaticStorageError::MetadataTooLarge`].
    Page(Box<RenderedPage>),
    /// Nothing, for any other failure.
    Nothing,
}

impl Failure {
    /// The failure of a generation that `cause` stopped, with `error`.
    fn stopped(error: StaticPolicyError, cause: Stopped) -> Self {
        Self {
            error,
            carries: Carries::Stop(cause),
        }
    }
}

impl<E: Into<StaticPolicyError>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self {
            error: error.into(),
            carries: Carries::Nothing,
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

/// The failure of a render whose life stopped before the page of `route` was
/// rendered and read.
fn render_stopped(route: &RoutePath, cause: Stopped) -> Failure {
    Failure::stopped(
        StaticPolicyError::stopped(cause, || {
            format!(
                "application code panicked while rendering {}",
                route.as_str()
            )
        }),
        cause,
    )
}

/// The error of the static generation of `path` by `try_generate` when the
/// branch of the life of its calls into the application in which that
/// generation started stopped before that generation returned to it.
fn generation_stopped(path: &str, cause: Stopped) -> StaticPolicyError {
    StaticPolicyError::stopped(cause, || {
        format!(
            "try_generate did not wait for the generation of {path}: application code panicked in a reactive scope of its calls into the application"
        )
    })
}

/// The error of each path of a static route whose paths `try_generate` did
/// not resolve because the life of its calls into the application stopped
/// in its call of the `additional_context` callback, or the branch of that
/// life for the route stopped.
fn paths_stopped(cause: Stopped) -> StaticPolicyError {
    StaticPolicyError::stopped(cause, || {
        "the paths of the route were not resolved: application code panicked in a reactive scope of the calls of try_generate into the application".to_owned()
    })
}

// A render request is distinct from the subscription that may trigger later
// generations. Its factory can move to the worker that owns that subscription;
// the future it creates is polled locally in the life of its render. The
// factory is given the request scope that owns the generation, and the
// request of the render is registered there.
struct RenderCallbacks {
    render: Box<
        dyn Fn(crate::request::ScopeId) -> futures::future::LocalBoxFuture<'static, RenderedRoute>
            + Send,
    >,
}

/// Where a static work publishes the page that it renders and reads it
/// back: the page file of `artifact` below the site root of `frame`.
struct Destination {
    frame: Frame,
    artifact: ArtifactPath,
    /// The `site_root` of the options of the caller that registered the
    /// work, as those options spell it: the path below which the
    /// publication names the page file in its warnings.
    site_root: PathBuf,
}

impl Destination {
    /// The destination of a work registered with `options`, under `policy`
    /// when one governs the work and in `root` otherwise.
    fn new(
        root: Arc<crate::fs_boundary::SiteRoot>,
        policy: Option<StaticRoutePolicy>,
        artifact: ArtifactPath,
        options: &LeptosOptions,
    ) -> Self {
        Self {
            frame: match policy {
                Some(policy) => Frame::Bound(policy),
                None => Frame::Unbound(root),
            },
            artifact,
            site_root: PathBuf::from(&*options.site_root),
        }
    }

    /// The path that names the page file in the warnings of its
    /// publication.
    fn file_path(&self) -> PathBuf {
        self.site_root.join(self.artifact.file().as_path())
    }
}

/// The site root of a [`Destination`].
#[derive(Clone)]
enum Frame {
    /// The site root of the policy that governs the work.
    Bound(StaticRoutePolicy),
    /// The site root of a work without a policy.
    Unbound(Arc<crate::fs_boundary::SiteRoot>),
}

impl Frame {
    /// The site root of the frame.
    fn root(&self) -> &Arc<crate::fs_boundary::SiteRoot> {
        match self {
            Self::Bound(policy) => policy.storage().root(),
            Self::Unbound(root) => root,
        }
    }

    /// The policy that governs the work, if any.
    fn policy(&self) -> Option<&StaticRoutePolicy> {
        match self {
            Self::Bound(policy) => Some(policy),
            Self::Unbound(_) => None,
        }
    }

    /// The publisher that publishes into the site root of the frame.
    fn publisher(&self) -> storage::Publisher<'_> {
        match self {
            Self::Bound(policy) => storage::Publisher::Bound(policy.storage()),
            Self::Unbound(root) => storage::Publisher::Unbound(root),
        }
    }
}

// Generation work is keyed by the entry that the path of the page names
// below the site root that the work publishes into, never by a symlink
// target: publication replaces the final entry, not its target. The names
// below the root are the names of the existing directories, found through
// the root as publication finds them, then the missing names as requested,
// then the name of the entry. The name of an existing directory or of the
// entry, when no directory is missing, is the name that
// `platform::stored_entry_name` gives in the directory that holds it,
// otherwise the name that ends the canonical path of the directory, or the
// requested name of the entry. Where the case rule of the existing directory
// that holds the entry folds case, the name of the entry folds, and so does
// its requested name.
// Each directory on the path whose identity is the identity of a site root
// that the process holds anchors the key too, with the names below it, so
// that the works of nested site roots that name one entry meet.
// `StaticWorkKey::of` is best-effort: filesystem errors in it must not
// prevent the renderer from producing an inline error response.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StaticWorkKey {
    // Each anchor with the names of the entry below it, and with the
    // spelling this work publishes under when it differs from the name of
    // the entry after folding: a filesystem may adopt it on replacement.
    keys: Vec<(RootKey, PathBuf)>,
}

impl StaticWorkKey {
    fn keys(&self) -> impl Iterator<Item = &(RootKey, PathBuf)> {
        self.keys.iter()
    }

    /// The key of the work of the page file `file` below `root`. Blocking
    /// I/O.
    fn of(root: &Arc<crate::fs_boundary::SiteRoot>, file: &crate::path::Relative) -> Self {
        let own = RootKey::of_root(root);
        let requested = file.as_path();
        let directory = root.directory();
        let Some(name) = requested.file_name() else {
            return Self {
                keys: vec![(own, requested.to_path_buf())],
            };
        };
        let found = directory.probe(file).and_then(|probe| {
            let lineage = directory.lineage(&probe)?;
            Ok((probe, lineage))
        });
        let Ok((probe, lineage)) = found else {
            return Self {
                keys: vec![(own, requested.to_path_buf())],
            };
        };
        let inside = lineage
            .iter()
            .rev()
            .map(|(_, dir)| dir)
            .chain([directory.dir()]);
        let rule = ascii_case_rule(
            probe.missing.is_empty().then_some(name),
            inside,
            directory.canonical(),
        );
        let stored = named(
            probe
                .missing
                .is_empty()
                .then(|| {
                    crate::platform::stored_entry_name(&probe.deepest, name, |name| rule.fold(name))
                })
                .flatten(),
            name,
        );
        let entry = rule.fold(&stored);
        let published = rule.fold(name);
        let listed = lineage
            .iter()
            .enumerate()
            .map(|(index, (name, _))| {
                let holder = index
                    .checked_sub(1)
                    .map_or(directory.dir(), |above| &lineage[above].1);
                let found =
                    crate::platform::stored_entry_name(holder, name, std::ffi::OsStr::to_os_string);
                named(found, name)
            })
            .collect::<Vec<_>>();
        // The names below each directory of the lineage, outermost first,
        // and below the root.
        let below = |from: usize| {
            let mut names = PathBuf::new();
            names.extend(listed.iter().skip(from));
            names.extend(&probe.missing);
            names
        };
        let mut anchors = vec![(own, below(0))];
        let mut canonical = directory.canonical().to_path_buf();
        for (index, (name, (_, dir))) in listed.iter().zip(&lineage).enumerate() {
            canonical.push(name);
            let held = crate::platform::dir_identity(dir, &canonical)
                .ok()
                .and_then(|identity| crate::fs_boundary::SiteRoot::living(&identity));
            if let Some(held) = held {
                anchors.push((RootKey::of_root(&held), below(index + 1)));
            }
        }
        let mut keys = Vec::new();
        for (anchor, names) in anchors {
            keys.push((anchor.clone(), names.join(&entry)));
            if published != entry {
                keys.push((anchor, names.join(&published)));
            }
        }
        Self { keys }
    }
}

/// The name that a [`StaticWorkKey`] gives an entry: the name that `found`
/// holds, otherwise `name`.
fn named(found: Option<crate::platform::ListedName>, name: &std::ffi::OsStr) -> std::ffi::OsString {
    found.map_or_else(
        || name.to_os_string(),
        crate::platform::ListedName::into_name,
    )
}

/// Whether one directory resolves ASCII letters of a name regardless of case.
///
/// The rule is observed by looking up an existing entry of the directory, or
/// of the nearest existing ancestor on the same device, under the opposite
/// ASCII case. Every case-insensitive filesystem folds all ASCII letters, so
/// one entry demonstrates the rule for every ASCII name in the directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaseRule {
    Folds,
    Distinct,
    Unknown,
}

impl CaseRule {
    fn fold(self, name: &std::ffi::OsStr) -> std::ffi::OsString {
        match self {
            CaseRule::Folds => {
                crate::platform::map_ascii_case(name, |byte| byte.to_ascii_lowercase())
            }
            CaseRule::Distinct | CaseRule::Unknown => name.to_os_string(),
        }
    }
}

fn has_ascii_letter(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().iter().any(u8::is_ascii_alphabetic)
}

fn swap_ascii_case(name: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    has_ascii_letter(name).then(|| {
        crate::platform::map_ascii_case(name, |byte| {
            if byte.is_ascii_uppercase() {
                byte.to_ascii_lowercase()
            } else {
                byte.to_ascii_uppercase()
            }
        })
    })
}

/// Whether `name` starts with `.leptos-` and ends with `.tmp` or contains
/// `.tmp.`, the forms of the staging names that `scratch::staging_name` makes
/// and of the names `.leptos-<digest>.tmp.<pid>.<n>` that 0.8.0 staged under. A
/// staged file is renamed away while its directory is listed.
fn is_transient_publication_name(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    bytes.starts_with(b".leptos-")
        && (bytes.ends_with(b".tmp") || bytes.windows(5).any(|window| window == b".tmp."))
}

// Hard links share one identity while they remain separate entries.
fn is_single_entry(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() || crate::platform::link_count(metadata) == Some(1)
}

/// The [`CaseRule`] of the directory that holds an entry: observed in
/// `inside`, the directories from that directory up to the site root,
/// innermost first, each through its capability, and then in each
/// directory above `root`, the canonical path of the root, by its path. A
/// directory on another device than the directory before it ends the walk
/// with [`CaseRule::Unknown`]: a mounted root follows the rule of its own
/// volume, not of the directory that holds its name. When the metadata of
/// the first directory of `inside` reads, the entry `entry`, when it is
/// given, is observed there before the listing of the directory.
fn ascii_case_rule<'a>(
    mut entry: Option<&std::ffi::OsStr>,
    inside: impl Iterator<Item = &'a cap_std::fs::Dir>,
    root: &Path,
) -> CaseRule {
    let mut device = None;
    let mut on = |current: Option<u64>| {
        if let Some(current) = current {
            if device.is_some_and(|device| device != current) {
                return false;
            }
            device = Some(current);
        }
        true
    };
    for dir in inside {
        let entry = entry.take();
        let Ok(metadata) = dir.dir_metadata() else {
            continue;
        };
        if !on(crate::platform::capability_device(&metadata)) {
            return CaseRule::Unknown;
        }
        match observe_case_rule(&Listing::Held(dir), entry) {
            CaseRule::Unknown => {}
            rule => return rule,
        }
    }
    let mut dir = root.to_path_buf();
    while dir.pop() {
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => {
                if !on(crate::platform::device(&metadata)) {
                    return CaseRule::Unknown;
                }
                match observe_case_rule(&Listing::Path(&dir), None) {
                    CaseRule::Unknown => {}
                    rule => return rule,
                }
            }
            Ok(_) => return CaseRule::Unknown,
            Err(_) => {}
        }
    }
    CaseRule::Unknown
}

/// A directory whose case rule [`observe_case_rule`] reads: through its
/// capability, or by its path.
enum Listing<'a> {
    Held(&'a cap_std::fs::Dir),
    Path(&'a Path),
}

/// What [`case_witness`] reads of one entry of a directory.
struct Status {
    identity: crate::platform::EntryIdentity,
    /// Whether the entry is a directory or a file with one name.
    single: bool,
}

impl Listing<'_> {
    /// The names of the entries of the directory.
    fn names(&self) -> io::Result<Box<dyn Iterator<Item = std::ffi::OsString>>> {
        #[cfg(test)]
        let object = self.object();
        #[cfg(test)]
        if let Some(object) = object {
            crate::checkpoint::observed(Observed::DirectoryListed, Key::Object(object));
        }
        let names: Box<dyn Iterator<Item = std::ffi::OsString>> = match self {
            Self::Held(dir) => Box::new(dir.entries()?.flatten().map(|entry| entry.file_name())),
            Self::Path(dir) => {
                Box::new(fs::read_dir(dir)?.flatten().map(|entry| entry.file_name()))
            }
        };
        #[cfg(test)]
        let names = Box::new(names.inspect(move |_| {
            if let Some(object) = object {
                crate::checkpoint::observed(Observed::CaseRuleNameRead, Key::Object(object));
            }
        }));
        Ok(names)
    }

    /// The object of the directory.
    #[cfg(test)]
    fn object(&self) -> Option<crate::platform::Object> {
        match self {
            Self::Held(dir) => crate::platform::capability_object(&dir.dir_metadata().ok()?),
            Self::Path(dir) => crate::platform::object(&fs::symlink_metadata(dir).ok()?),
        }
    }

    /// The [`Status`] of the entry `name`, without following a symlink.
    fn status(&self, name: &std::ffi::OsStr) -> io::Result<Status> {
        Ok(match self {
            Self::Held(dir) => {
                let metadata = dir.symlink_metadata(name)?;
                Status {
                    identity: crate::platform::capability_identity(&metadata),
                    single: metadata.is_dir()
                        || crate::platform::capability_link_count(&metadata) == Some(1),
                }
            }
            Self::Path(dir) => {
                let metadata = fs::symlink_metadata(dir.join(name))?;
                Status {
                    identity: crate::platform::entry_identity(&metadata),
                    single: is_single_entry(&metadata),
                }
            }
        })
    }
}

/// The [`CaseRule`] that [`case_witness`] gives of `entry`, when it is given
/// and that rule is not [`CaseRule::Unknown`]; otherwise the first rule other
/// than `Unknown` that `case_witness` gives of a name of the listing of
/// `dir`, which is read up to that name, and `Unknown` when there is none.
fn observe_case_rule(dir: &Listing<'_>, entry: Option<&std::ffi::OsStr>) -> CaseRule {
    if let Some(rule) = entry
        .map(|entry| case_witness(dir, entry))
        .filter(|rule| *rule != CaseRule::Unknown)
    {
        return rule;
    }
    let Ok(names) = dir.names() else {
        return CaseRule::Unknown;
    };
    names
        .map(|name| case_witness(dir, &name))
        .find(|rule| *rule != CaseRule::Unknown)
        .unwrap_or(CaseRule::Unknown)
}

/// The [`CaseRule`] that the entry `name` of `dir` shows:
/// [`CaseRule::Folds`] when the lookup of `name` under the opposite ASCII
/// case finds the entry, and [`CaseRule::Distinct`] when it finds another
/// entry or none. [`CaseRule::Unknown`] when `name` is a staging name or has
/// no ASCII letter, when the entry is neither a directory nor a file with one
/// name, when a lookup of `name` fails or finds another entry after that
/// lookup than before it, and when that lookup fails with another error than
/// [`io::ErrorKind::NotFound`].
fn case_witness(dir: &Listing<'_>, name: &std::ffi::OsStr) -> CaseRule {
    if is_transient_publication_name(name) {
        return CaseRule::Unknown;
    }
    let Some(swapped) = swap_ascii_case(name) else {
        return CaseRule::Unknown;
    };
    let Ok(original) = dir.status(name) else {
        return CaseRule::Unknown;
    };
    if !original.single {
        return CaseRule::Unknown;
    }
    let swapped = dir.status(&swapped);
    // The entry must outlive both lookups: a removal in between would
    // make a missing swapped name look like a case-distinct namespace.
    let Ok(retained) = dir.status(name) else {
        return CaseRule::Unknown;
    };
    if retained.identity != original.identity {
        return CaseRule::Unknown;
    }
    match swapped {
        Ok(alias) if alias.identity == original.identity => CaseRule::Folds,
        Ok(_) => CaseRule::Distinct,
        Err(error) if error.kind() == io::ErrorKind::NotFound => CaseRule::Distinct,
        Err(_) => CaseRule::Unknown,
    }
}

impl StaticRuntime {
    /// The static generation of `artifact` for `demand`, which the caller
    /// joins or starts. Before the caller is admitted, a blocking task
    /// takes the site root of the work: [`SiteRoot::of`] of the site root
    /// of `options`, and, for [`Resolution::Missing`], [`Place::make`] of
    /// that place, with `storage::unmanaged_above` refusing with
    /// [`StaticStorageError::BindingRequired`] as its precheck. For
    /// [`Demand::Startup`] that task first takes [`unstorable`] of the page
    /// file in the root, or [`Place::unstorable`] of it in the place, and
    /// an error that it gives ends the call before the place is made and
    /// before a render as the refusal [`NotAdmitted::Fault`] with that
    /// error. The task then takes the key of the work in that root, and the
    /// runtime starts generating into the root.
    ///
    /// [`SiteRoot::of`]: crate::fs_boundary::SiteRoot::of
    /// [`Resolution::Missing`]: crate::fs_boundary::Resolution::Missing
    /// [`Place::make`]: crate::fs_boundary::Place::make
    /// [`Place::unstorable`]: crate::fs_boundary::Place::unstorable
    #[allow(
        clippy::too_many_arguments,
        reason = "a call passes each part of the work that it joins or starts"
    )]
    async fn render<IV: IntoView + 'static>(
        self: &Arc<Self>,
        demand: Demand,
        method: leptos_router::Method,
        options: LeptosOptions,
        artifact: ArtifactPath,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: AppContext<impl Fn() + Clone + Send + 'static>,
        regenerate: Vec<RegenerationFn>,
    ) -> StaticResult {
        let path: Arc<str> = artifact.route().as_str().into();
        let site_root = PathBuf::from(&*options.site_root);
        let file = artifact.file().clone();
        let startup = demand == Demand::Startup;
        let found = blocking("static work key lookup", move || {
            let root = match crate::fs_boundary::SiteRoot::of(&site_root)? {
                crate::fs_boundary::Resolution::Open(root, ()) => {
                    if let Some(error) = startup
                        .then(|| unstorable(root.directory(), &file))
                        .flatten()
                    {
                        return Ok(Err(error));
                    }
                    root
                }
                crate::fs_boundary::Resolution::Missing(place) => {
                    if let Some(error) = startup.then(|| place.unstorable(&file)).flatten() {
                        return Ok(Err(error));
                    }
                    place
                        .make(
                            |existing, missing| {
                                storage::unmanaged_above(
                                    existing,
                                    missing,
                                    StaticStorageError::BindingRequired,
                                )
                            },
                            |_| Ok::<_, StaticStorageError>(()),
                        )?
                        .0
                }
            };
            let key = StaticWorkKey::of(&root, &file);
            Ok::<_, StaticStorageError>(Ok((root, key)))
        })
        .await
        .map_err(StaticPolicyError::from)
        .and_then(|found| found.map_err(StaticPolicyError::from));
        let (root, key) = match found {
            Ok(Ok(found)) => found,
            Ok(Err(error)) => {
                let error = StaticStorageError::from(error).into();
                return Err(self.not_admitted(&path, NotAdmitted::Fault(error)).into());
            }
            Err(error) => return Err(self.not_admitted(&path, NotAdmitted::Fault(error)).into()),
        };
        let started = self
            .policy
            .lock()
            .or_poisoned()
            .start(&RootKey::of_root(&root));
        let policy = match started {
            Ok(policy) => policy,
            Err(error) => return Err(self.not_admitted(&path, NotAdmitted::Fault(error)).into()),
        };
        let route = artifact.route().clone();
        let callbacks = RenderCallbacks {
            render: Box::new(move |owner| {
                Box::pin(StaticRouteGenerator::render_route(
                    route.clone(),
                    owner,
                    method,
                    app_fn.clone(),
                    additional_context.clone(),
                ))
            }),
        };
        let entry = Entry {
            key,
            path: path.clone(),
            demand,
            policy: policy.clone(),
            streams: regenerate.len(),
            // After the last await: the work and its task stay on this thread.
            owner: crate::entry::work_scope(),
            callbacks,
        };
        // Callbacks a work does not use, and the parts of a destination of a
        // work that this caller did not register, are destroyed here, after
        // `admit` returns and outside the locks of the work.
        #[cfg(test)]
        let admitted_at = crate::checkpoint::Key::path(std::path::Path::new(&*options.site_root));
        let caller = match self.admit(entry) {
            Admission::Started {
                caller,
                seat,
                callbacks,
            } => {
                // The task and the lives it holds are held on this thread and
                // end as `WhileOpen` says, under its destructor policy. The
                // task keeps the life in which it starts, such as the branch
                // of a static route in the calls of `try_generate` into the
                // application, and stops no life when it panics.
                let destination = Destination::new(root, policy, artifact, &options);
                let task = WhileOpen::new(seat, |seat| {
                    let started_in = Life::current();
                    async move {
                        let _started_in = started_in;
                        Generation::new(seat, destination, regenerate, callbacks)
                            .run()
                            .await
                    }
                });
                // `crate::owner::spawn` says what becomes of a task that it
                // refuses.
                let _refused = crate::owner::spawn(Box::pin(task), None);
                caller
            }
            Admission::Joined { caller, unused } => {
                drop((unused, root, policy, artifact, options));
                caller
            }
            Admission::Refused { refusal, unused } => {
                drop((unused, root, policy, artifact, options));
                return Err(self.not_admitted(&path, refusal).into());
            }
            Admission::Unowned { error, unused } => {
                drop((unused, root, policy, artifact, options));
                return Err(self.not_admitted(&path, NotAdmitted::NoScope(error)).into());
            }
        };
        #[cfg(test)]
        crate::checkpoint::suspended(crate::checkpoint::AsyncStep::Admitted, admitted_at).await;
        caller.await
    }
}

impl StaticRuntime {
    /// The start of generation into `root` for a call of
    /// [`StaticRouteGenerator::try_generate`]: [`PolicyState::start`] of
    /// the key of `root`.
    fn start_generation(&self, root: &Arc<crate::fs_boundary::SiteRoot>) -> GenerationStart {
        match self
            .policy
            .lock()
            .or_poisoned()
            .start(&RootKey::of_root(root))
        {
            Ok(policy) => GenerationStart::Started(policy),
            Err(refusal) => GenerationStart::Refused(refusal),
        }
    }

    /// The start of a [`GenerationStart::Pending`] generation into the site
    /// root at `site_root`, for the page file `file`, in a blocking task:
    /// for [`Resolution::Open`] of [`SiteRoot::of`] of `site_root`,
    /// [`StaticRuntime::start_generation`] of that root. For
    /// [`Resolution::Missing`], [`GenerationStart::Pending`] when
    /// [`Place::unstorable`] of `file` gives an error, and otherwise
    /// [`Place::make`] of the place, with `storage::unmanaged_above`
    /// refusing with [`StaticStorageError::BindingRequired`] as its
    /// precheck, and the start of generation into the root that it makes.
    /// An error of that precheck is [`GenerationStart::Refused`] with it;
    /// another error of the task, and a task that does not complete, is
    /// [`GenerationStart::Unresolved`].
    ///
    /// [`SiteRoot::of`]: crate::fs_boundary::SiteRoot::of
    /// [`Resolution::Open`]: crate::fs_boundary::Resolution::Open
    /// [`Resolution::Missing`]: crate::fs_boundary::Resolution::Missing
    /// [`Place::make`]: crate::fs_boundary::Place::make
    /// [`Place::unstorable`]: crate::fs_boundary::Place::unstorable
    async fn start_pending(
        &self,
        site_root: PathBuf,
        file: crate::path::Relative,
    ) -> GenerationStart {
        let found =
            blocking(
                "static generation start",
                move || match crate::fs_boundary::SiteRoot::of(&site_root)? {
                    crate::fs_boundary::Resolution::Open(root, ()) => Ok(Some(root)),
                    crate::fs_boundary::Resolution::Missing(place) => {
                        if place.unstorable(&file).is_some() {
                            return Ok(None);
                        }
                        place
                            .make(
                                |existing, missing| {
                                    storage::unmanaged_above(
                                        existing,
                                        missing,
                                        StaticStorageError::BindingRequired,
                                    )
                                },
                                |_| Ok::<_, StaticStorageError>(()),
                            )
                            .map(|(root, ())| Some(root))
                    }
                },
            )
            .await;
        match found {
            Ok(Ok(Some(root))) => self.start_generation(&root),
            Ok(Ok(None)) => GenerationStart::Pending,
            Ok(Err(StaticStorageError::Io(_))) | Err(_) => GenerationStart::Unresolved,
            Ok(Err(refusal)) => GenerationStart::Refused(refusal.into()),
        }
    }
}

/// The outcome of the start of generation into its site root for one call
/// of [`StaticRouteGenerator::try_generate`].
enum GenerationStart {
    /// The directory of the site root does not exist yet; the first page
    /// whose path names the file of a static page, and whose file names
    /// [`Place::unstorable`] does not refuse, starts the generation.
    ///
    /// [`Place::unstorable`]: crate::fs_boundary::Place::unstorable
    Pending,
    /// The site root does not resolve; each render of a page resolves it
    /// again.
    Unresolved,
    /// The runtime refused the start; each page whose path can name the file
    /// of a static page fails with the refusal without its render.
    Refused(StaticPolicyError),
    /// The runtime started, with the policy bound for the root.
    Started(Option<StaticRoutePolicy>),
}

/// Allows generating prerendered static HTML for the [`SsrMode::Static`](leptos_router::SsrMode)
/// routes of the application, as [`try_generate`](Self::try_generate) gives.
///
/// Produced by [`generate_route_list_with_ssg`](crate::generate_route_list_with_ssg).
/// To regenerate the pages for which the documentation of
/// [`try_generate`](Self::try_generate) says it installs regeneration
/// subscriptions, call it in each serving process at startup, before accepting
/// requests. Keep that ntex runtime
/// running, and the request scope that owns its generations open (see
/// [`RequestScope`](crate::RequestScope)), while serving: subscriptions and their
/// reactive contexts live there.
///
/// A separate pre-build process can write static artifacts, but its callbacks
/// do not survive process exit. A pre-build process, like a serving one,
/// renders in the request scope of its thread, which the adapter opens inside
/// a running ntex System, as the rustdoc of
/// [`RequestScope`](crate::RequestScope) says; the errors of
/// [`try_generate`](Self::try_generate) say what happens without one.
///
/// A read-only SSG deployment serves complete static artifacts without running
/// the generator or installing live subscriptions. Skipping generation does not
/// disable on-demand rendering by serving helpers when an artifact is missing
/// or inconsistent; enforce filesystem policy separately.
#[allow(clippy::type_complexity)]
pub struct StaticRouteGenerator(
    Box<
        dyn FnOnce(
                &LeptosOptions,
            )
                -> LocalBoxFuture<'static, Result<StaticGenerationReport, StaticGenerationError>>
            + Send,
    >,
    Arc<StaticRuntime>,
);

/// Successful initial static renders. Application error responses count as
/// completed renders but are returned inline and are not published.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticGenerationReport {
    /// Number of pages whose initial render completed successfully, each
    /// counted as the rustdoc of [`StaticRouteGenerator::try_generate`] gives.
    pub completed: usize,
}

/// Initial generation finished with one or more failures. Earlier artifacts
/// and admitted regeneration subscriptions remain available; no rollback or
/// eviction occurs.
#[derive(Clone, Debug)]
pub struct StaticGenerationError {
    completed: usize,
    failures: Vec<(String, StaticPolicyError)>,
}
impl StaticGenerationError {
    /// Number of pages completed before or alongside the failures, counted as
    /// [`StaticGenerationReport::completed`] counts them.
    pub fn completed(&self) -> usize {
        self.completed
    }
    /// Typed failures, each a path paired with its [`StaticPolicyError`]. The
    /// path is a resolved static path or, for a static route whose paths were
    /// not resolved, each path of the route as
    /// [`NtexRouteListing::path`](crate::NtexRouteListing::path) gives it, or
    /// the segments of its path as `Debug` writes them when the route has no
    /// listing.
    pub fn failures(&self) -> &[(String, StaticPolicyError)] {
        &self.failures
    }
}
impl std::fmt::Display for StaticGenerationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} static generation failures after {} completed pages",
            self.failures.len(),
            self.completed
        )
    }
}
impl std::error::Error for StaticGenerationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.failures.first().map(|(_, error)| error as _)
    }
}

impl StaticRouteGenerator {
    /// Renders `route` for the generation that the request scope `owner`
    /// owns, in the [`Environment::Page`] of its synthetic request with the
    /// method that [`RouteMethod::LISTING`] gives for `method`; the
    /// synthetic request of the render is registered in `owner`.
    pub(crate) async fn render_route<IV: IntoView + 'static>(
        route: RoutePath,
        owner: crate::request::ScopeId,
        method: leptos_router::Method,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: AppContext<impl Fn() + Clone + Send + 'static>,
    ) -> RenderedRoute {
        let (meta_context, meta_output) = ServerMetaContext::new();
        // The synthetic request is registered in the scope that owns the
        // generation, not in a scope opened after it, so closing such a scope
        // does not close the request while the generation renders.
        let (request, scope, url) = crate::entry::enter_synthetic(owner, &route)?;
        let environment = Environment::Page {
            url,
            request,
            meta: meta_context,
            options: ResponseOptions::default(),
            method: RouteMethod::LISTING.of(method),
            islands_navigation: false,
        };
        let additional_context = move || environment.provide(additional_context);

        let (life, stream, shared) = Life::rendering(
            app_fn.clone(),
            additional_context,
            async_stream_builder,
            false,
            Some(scope),
        );
        let html = life
            .work(async move {
                let stream = stream.await;
                while let Some(pending) = shared.await_deferred() {
                    pending.await;
                }
                meta_output
                    .inject_meta_context(stream)
                    .await
                    .collect::<String>()
                    .await
            })
            .await
            .map_err(|cause| render_stopped(&route, cause))?;
        Ok((life, html))
    }

    /// Creates a new static route generator from the given list of route
    /// definitions.
    pub fn new<IV>(
        routes: &RouteList,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: impl Fn() + Clone + Send + 'static,
    ) -> Self
    where
        IV: IntoView + 'static,
    {
        Self::with_runtime(
            routes,
            app_fn,
            AppContext::new(additional_context),
            StaticRuntime::shared(),
        )
    }

    pub(crate) fn with_runtime<IV: IntoView + 'static>(
        routes: &RouteList,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: AppContext<impl Fn() + Clone + Send + 'static>,
        runtime: Arc<StaticRuntime>,
    ) -> Self {
        // The Owner of the calls of `try_generate` into the application
        // outside the render of a page, a child of the Owner current here
        // when there is one.
        let owner = Owner::new();
        Self(
            {
                let runtime = runtime.clone();
                let routes = routes.clone();
                Box::new(move |options| {
                    let options = options.clone();
                    let mut start =
                        match crate::fs_boundary::SiteRoot::of(Path::new(&*options.site_root)) {
                            Err(_) => GenerationStart::Unresolved,
                            Ok(crate::fs_boundary::Resolution::Open(root, ())) => {
                                runtime.start_generation(&root)
                            }
                            Ok(crate::fs_boundary::Resolution::Missing(_)) => {
                                GenerationStart::Pending
                            }
                        };
                    let mut managed = matches!(start, GenerationStart::Started(Some(_)));
                    Box::pin(async move {
                        let life = Life::over(owner, None);
                        // The life is new, so it runs the callback. When the
                        // callback panics, no route resolves its paths.
                        let context = life.enter({
                            let additional_context = additional_context.clone();
                            move || Environment::Discovery.provide(additional_context)
                        });
                        let mut initial = Vec::new();
                        let mut report = StaticGenerationReport::default();
                        let mut failures = Vec::new();
                        for route in routes.into_inner() {
                            if route.static_route().is_none() {
                                continue;
                            }
                            let listed = match crate::routes::ListedRoute::of(route) {
                                Ok(listed) => listed,
                                Err(crate::routes::Unlisted { name, .. }) => {
                                    failures.push((name, StaticPolicyError::UnlistedRoute));
                                    continue;
                                }
                            };
                            let regenerate = listed.route().regenerate().to_vec();
                            let names: Vec<String> = listed
                                .patterns()
                                .iter()
                                .map(|pattern| pattern.primary().to_owned())
                                .collect();
                            // The paths of the route are resolved, and its
                            // pages started, in a branch of the life, which a
                            // panic there stops alone.
                            let route_life = life.branch();
                            let resolved = match context {
                                Ok(()) => route_life.work(listed.into_static_paths()).await,
                                Err(cause) => Err(cause),
                            };
                            let paths = match resolved {
                                Ok(Some(paths)) => paths,
                                Ok(None) => continue,
                                Err(cause) => {
                                    let error = paths_stopped(cause);
                                    failures.extend(
                                        names.into_iter().map(|name| (name, error.clone())),
                                    );
                                    continue;
                                }
                            };
                            for (path, parsed) in paths {
                                if let (Ok(artifact), GenerationStart::Pending) = (&parsed, &start)
                                {
                                    start = runtime
                                        .start_pending(
                                            PathBuf::from(&*options.site_root),
                                            artifact.file().clone(),
                                        )
                                        .await;
                                    managed = matches!(start, GenerationStart::Started(Some(_)));
                                }
                                let render = match (parsed, &start) {
                                    (Ok(_), GenerationStart::Refused(refusal)) => {
                                        futures::future::Either::Right(futures::future::ready(Err(
                                            runtime
                                                .not_admitted(
                                                    &path.as_str().into(),
                                                    NotAdmitted::Fault(refusal.clone()),
                                                )
                                                .into(),
                                        )))
                                    }
                                    (
                                        Ok(artifact),
                                        GenerationStart::Pending
                                        | GenerationStart::Unresolved
                                        | GenerationStart::Started(_),
                                    ) => {
                                        // Its generation starts in the branch.
                                        let render = route_life.work(runtime.render(
                                            Demand::Startup,
                                            leptos_router::Method::Get,
                                            options.clone(),
                                            artifact,
                                            app_fn.clone(),
                                            additional_context.clone(),
                                            regenerate.clone(),
                                        ));
                                        let path = path.clone();
                                        futures::future::Either::Left(async move {
                                            render.await.unwrap_or_else(|cause| {
                                                Err(generation_stopped(&path, cause).into())
                                            })
                                        })
                                    }
                                    (Err(_), _) => futures::future::Either::Right(
                                        futures::future::ready(Err(runtime
                                            .not_admitted(
                                                &path.as_str().into(),
                                                NotAdmitted::InvalidPath,
                                            )
                                            .into())),
                                    ),
                                };
                                if managed {
                                    match render.await {
                                        Ok(_) => report.completed += 1,
                                        Err(failure) => failures.push((path, failure.error)),
                                    }
                                } else {
                                    initial.push(async move { (path, render.await) });
                                }
                            }
                        }
                        for (path, result) in futures::future::join_all(initial).await {
                            match result {
                                Ok(_) => report.completed += 1,
                                Err(failure) => failures.push((path, failure.error)),
                            }
                        }
                        if failures.is_empty() {
                            Ok(report)
                        } else {
                            Err(StaticGenerationError {
                                completed: report.completed,
                                failures,
                            })
                        }
                    })
                })
            },
            runtime,
        )
    }

    /// Renders the static paths that the prerendered parameters of each static
    /// route resolve to into the site root and returns typed partial failures;
    /// a route that [`StaticPolicyError::UnlistedRoute`] describes has no paths
    /// resolved. The paths of a route are those of each expansion of its
    /// optional parameters, and a page that they name more than once, through
    /// these expansions, repeated values or other spellings, is rendered and
    /// counted once for that route.
    ///
    /// The pages of these paths that are already stored are rendered again
    /// too. When the render of a page of a route that declares regeneration
    /// completes in its reactive scope and provides route parameters, and the
    /// page holds no regeneration subscriptions yet, the policy and the
    /// outcome of the publication decide whether this installs them on the
    /// current ntex runtime:
    ///
    /// - without a policy, this installs them whatever the outcome of the
    ///   publication;
    /// - with a policy, this installs them when the page is published, when its
    ///   render has a 4xx or 5xx status, and when its publication fails while
    ///   the read of its stored page returns the page;
    /// - with a policy, this installs none when the publication of the page
    ///   fails while the read of its stored page finds no stored page.
    ///
    /// Call this in every serving process after restart to resume ISR for the
    /// pages whose subscriptions it installs as this list says; reading saved
    /// HTML alone cannot restore Rust callbacks or their reactive owners. Skip
    /// this step for read-only SSG.
    ///
    /// Each page is rendered in the request scope of this thread, as a served
    /// request is: inside a running ntex System the adapter opens it, as the
    /// rustdoc of [`RequestScope`](crate::RequestScope) says; on a thread
    /// without one, open a [`RequestScope`](crate::RequestScope) before
    /// calling this method, in a serving process and in a separate pre-build
    /// process alike.
    ///
    /// The returned future is not `Send`: it holds the reactive scopes in
    /// which it calls the application, which belong to the thread that polls
    /// it.
    ///
    /// With an opt-in policy, paths are rendered one at a time. The static
    /// generation of a path waits for a render slot while every slot of the
    /// policy is in use, and a path that meets the generation of its page
    /// waiting for a slot waits with it; the adapter sets no time limit on
    /// that wait. Under
    /// [`StaticWorkLimits::with_renders(0)`](StaticWorkLimits::with_renders)
    /// the path fails with [`StaticPolicyError::WorkCapacity`] instead.
    /// Successful artifacts and subscriptions survive later failures. This is
    /// not an atomic deployment, and application parameter maps can allocate
    /// memory.
    ///
    /// # Errors
    ///
    /// Returns [`StaticGenerationError`] when one or more paths have an error;
    /// its [`failures`](StaticGenerationError::failures) lists them. A static
    /// route that has no listing is listed with
    /// [`StaticPolicyError::UnlistedRoute`], and its `prerender_params` are
    /// not called. A resolved path that cannot name the file of a static page, such as one
    /// whose last segment is `index`, is listed with
    /// [`StaticPolicyError::InvalidPath`], without being rendered or
    /// published; the error does not say what makes the path invalid. A
    /// resolved path for which the lookup of the names of its page file below
    /// the site root fails with [`std::io::ErrorKind::InvalidFilename`] is
    /// listed with the error of that lookup, without being rendered or
    /// published. Without a request scope on this thread after the adapter
    /// opened none, a path that finds no open generation of its page is
    /// listed and not published, and the missing scope is also reported on
    /// stderr, at most once per process. When a panic stops a reactive scope
    /// in which this method calls the application, the documentation of
    /// [`NtexExecutor`](crate::NtexExecutor) says which paths and routes it
    /// lists.
    pub fn try_generate(
        self,
        options: &LeptosOptions,
    ) -> impl std::future::Future<Output = Result<StaticGenerationReport, StaticGenerationError>>
    {
        crate::entry::start(async move { (self.0)(options).await })
    }
}

/// A call to [`StaticRouteGenerator::try_generate`] compiles:
///
/// ```no_run
/// # async fn prebuild(generator: leptos_ntex_unofficial::StaticRouteGenerator, options: leptos::prelude::LeptosOptions) {
/// let _outcome = generator.try_generate(&options).await;
/// # }
/// ```
///
/// and the same call to `generate`, a method that returned nothing, does not:
///
/// ```compile_fail
/// # async fn prebuild(generator: leptos_ntex_unofficial::StaticRouteGenerator, options: leptos::prelude::LeptosOptions) {
/// let _outcome = generator.generate(&options).await;
/// # }
/// ```
#[cfg(doctest)]
pub struct GenerationOutcome;

/// The future of [`StaticRouteGenerator::try_generate`] can be held where it
/// was made:
///
/// ```no_run
/// # fn keep<T>(_: T) {}
/// # fn prebuild(generator: leptos_ntex_unofficial::StaticRouteGenerator, options: leptos::prelude::LeptosOptions) {
/// keep(generator.try_generate(&options));
/// # }
/// ```
///
/// and it is not `Send`:
///
/// ```compile_fail
/// # fn send<T: Send>(_: T) {}
/// # fn prebuild(generator: leptos_ntex_unofficial::StaticRouteGenerator, options: leptos::prelude::LeptosOptions) {
/// send(generator.try_generate(&options));
/// # }
/// ```
#[cfg(doctest)]
pub struct GenerationFuture;

/// [`StaticRoutePolicy::configure_generator`] borrows the policy and the
/// generator, which stay with the caller whatever the outcome of the binding:
///
/// ```no_run
/// # async fn prebuild(policy: leptos_ntex_unofficial::StaticRoutePolicy, generator: leptos_ntex_unofficial::StaticRouteGenerator, options: leptos::prelude::LeptosOptions) {
/// let bound = policy.configure_generator(&generator);
/// let _outcome = generator.try_generate(&options).await;
/// let _policy = policy;
/// let _ = bound;
/// # }
/// ```
///
/// and the generator has no public method `with_static_policy`, which took
/// both by value: the path names the function of the trait only while the
/// type has no public function of that name:
///
/// ```no_run
/// # use leptos_ntex_unofficial::StaticRouteGenerator;
/// struct Absent;
/// trait Fallback {
///     fn with_static_policy(_: Absent) {}
/// }
/// impl Fallback for StaticRouteGenerator {}
/// let _: fn(Absent) = StaticRouteGenerator::with_static_policy;
/// ```
#[cfg(doctest)]
pub struct PolicyBinding;

/// The status of a static render when it is an ERROR status, which must NOT
/// be cached to disk: when it returns `Some`, the rendered HTML is sent back
/// instead of written, so the dynamic handler can re-render the live error
/// on demand.
///
/// leptos's own contract is "404, 500, etc." (see the `was_error` comment in
/// leptos_router's static generation), so this skips EVERY 4xx/5xx render —
/// not only 404. A 500 (or any error) render cached as a bare static file
/// would otherwise be served from disk indefinitely, even after the cause
/// cleared. This is a deliberate divergence from `leptos_axum` /
/// `leptos_actix`, whose `was_404` callbacks check only `== NOT_FOUND`.
fn error_status(parts: &ResponseParts) -> Option<StatusCode> {
    let status = parts.status;
    status.filter(|status| status.is_client_error() || status.is_server_error())
}

const METADATA_DIRECTORY: &str = ".leptos-static-metadata";
const PUBLICATION_LOCK: &str = ".leptos-static-publish.lock";

/// Response metadata lives beside the HTML in a reserved directory, under the
/// HTML entry's own name: it shares the filesystem's name limits and its case
/// and Unicode equivalence with the HTML entry.
fn metadata_name(name: &Path) -> PathBuf {
    Path::new(METADATA_DIRECTORY).join(name)
}

fn damaged_metadata_error(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::NotFound {
        io::Error::new(io::ErrorKind::InvalidData, error)
    } else {
        error
    }
}

/// Opens the metadata record paired with `name`, as [`Opened::regular`]
/// opens it. `None` means the HTML was published without metadata (an
/// artifact of an older publisher).
///
/// An error of the open of the record of a kind other than `NotFound` and
/// `NotADirectory` ends the read as [`Unread::Damaged`] when
/// [`OpenFault::of`](crate::fs_boundary::OpenFault::of) of it is not
/// [`OpenFault::Failed`](crate::fs_boundary::OpenFault::Failed), and as
/// [`Unread::Failed`] otherwise. After an error of the kind `NotFound` or
/// `NotADirectory`, the read ends as [`Unread::Damaged`], never as a page
/// without metadata, when an entry is at the name of the record, and when
/// the name of the metadata directory holds an entry that is neither a
/// directory nor a link that resolves to one; an error of the lookup of
/// that name of a kind other than `NotFound` ends it as [`Unread::Failed`].
fn open_static_metadata(dir: &cap_std::fs::Dir, name: &Path) -> Result<Option<Opened>, Unread> {
    use crate::fs_boundary::OpenFault;
    let entry = metadata_name(name);
    let error = match Opened::regular(dir, &entry) {
        Ok(opened) => return Ok(Some(opened)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            error
        }
        Err(error) => {
            return Err(match OpenFault::of(error) {
                OpenFault::Absent(error) | OpenFault::Refused(error) => Unread::Damaged(error),
                OpenFault::Failed(error) => Unread::Failed(error),
            });
        }
    };
    // A failed lookup through a symlink does not prove that its namespace
    // entry is absent. Inspect the entries without following links.
    if dir.symlink_metadata(&entry).is_ok() {
        return Err(Unread::Damaged(damaged_metadata_error(error)));
    }
    match dir.symlink_metadata(METADATA_DIRECTORY) {
        Err(lookup) if lookup.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(lookup) => Err(Unread::Failed(lookup)),
        Ok(parent) if parent.is_dir() => Ok(None),
        Ok(parent) if parent.is_symlink() => match dir.metadata(METADATA_DIRECTORY) {
            Ok(resolved) if resolved.is_dir() => Ok(None),
            Ok(_) => Err(Unread::Damaged(damaged_metadata_error(error))),
            Err(resolve) => Err(Unread::Damaged(damaged_metadata_error(resolve))),
        },
        Ok(_) => Err(Unread::Damaged(damaged_metadata_error(error))),
    }
}

/// What [`pairing`] found of the metadata of a file.
pub(crate) enum Pairing {
    /// What [`pairing`] gives for `Ok(None)`.
    Plain,
    /// What [`pairing`] gives for any outcome other than `Ok(None)` and
    /// [`Unread::Failed`].
    Page,
    /// What [`pairing`] gives for [`Unread::Failed`], with its error.
    Failed(io::Error),
}

/// What [`open_static_metadata`] gives for the name of the file of
/// `located` in its directory, as a [`Pairing`].
///
/// Ask after the file to be served is open: a publisher renames the
/// metadata record of a page into place before its HTML.
pub(crate) fn pairing(located: &crate::fs_boundary::Located) -> Pairing {
    match open_static_metadata(located.dir(), located.name()) {
        Ok(None) => Pairing::Plain,
        Err(Unread::Failed(error)) => Pairing::Failed(error),
        Ok(Some(_)) | Err(_) => Pairing::Page,
    }
}

fn publication_lock(
    dir: &cap_std::fs::Dir,
    write: bool,
) -> io::Result<crate::fs_boundary::FileLock> {
    crate::fs_boundary::lock_entry(dir, Path::new(PUBLICATION_LOCK), write)
}

fn lock_name(name: &Path) -> PathBuf {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(name.as_os_str().as_encoded_bytes());
    PathBuf::from(format!(".leptos-static-{:02}.lock", digest[0] % 32))
}

fn body_digest(file: &mut fs::File) -> io::Result<String> {
    use sha2::Digest;
    use std::io::{Read, Seek};
    let mut digest = sha2::Sha256::new();
    let mut bytes = [0_u8; 16384];
    loop {
        let size = file.read(&mut bytes)?;
        if size == 0 {
            break;
        }
        digest.update(&bytes[..size]);
    }
    file.rewind()?;
    Ok(format!("{:x}", digest.finalize()))
}

type StoredResponse = (u8, String, Option<u16>, Vec<(String, Vec<u8>)>);

/// Process-local memory of verified HTML/metadata pairs.
///
/// Two places record a pair in it: [`parse_static_snapshot`] after it
/// verified the pair, and [`remember_published`] after the publisher of
/// this process renamed the pair into place. Each keys the pair by the
/// [`Located::path`](crate::fs_boundary::Located::path) of the HTML file of
/// the pair, and [`parse_static_snapshot`] reuses the parts and the
/// [`RecordTag`] of an entry instead of hashing the body when
/// [`Memo::lookup`](verified::Memo::lookup) gives them.
mod verified {
    use super::*;
    use std::{
        collections::HashMap,
        time::{Duration, SystemTime},
    };

    /// What a read sees of one file of a pair: the device and inode of the
    /// file where the platform has them, its length, its modification time
    /// when [`fs::Metadata::modified`] gives it, and the time that
    /// [`crate::platform::changed`] gives.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct Stamp {
        pub(super) object: Option<crate::platform::Object>,
        pub(super) length: u64,
        pub(super) modified: Option<SystemTime>,
        pub(super) changed: Option<SystemTime>,
    }

    impl Stamp {
        /// The stamp of the file that `metadata` describes.
        pub(super) fn of(metadata: &fs::Metadata) -> Self {
            Self {
                object: crate::platform::object(metadata),
                length: metadata.len(),
                modified: metadata.modified().ok(),
                changed: crate::platform::changed(metadata),
            }
        }

        /// The later of the two times of the stamp that it has.
        fn latest(&self) -> Option<SystemTime> {
            self.modified.max(self.changed)
        }
    }

    /// The window of the memory that [`Memo::default`] makes.
    pub(super) const SETTLE: Duration = Duration::from_secs(2);
    /// The capacity of the memory that [`Memo::default`] makes.
    pub(super) const CAPACITY: usize = 4096;

    /// Whether `moment` is earlier than `settle` after `anchor`.
    fn within(anchor: SystemTime, settle: Duration, moment: SystemTime) -> bool {
        moment
            .duration_since(anchor)
            .map_or(true, |elapsed| elapsed < settle)
    }

    struct Entry {
        html: Stamp,
        metadata: Stamp,
        parts: ResponseParts,
        tag: RecordTag,
        /// `None` when the entry was recorded `settle` or more after its
        /// anchor; otherwise the anchor.
        fresh: Option<SystemTime>,
    }

    /// Verified pairs by the path of their HTML file.
    pub(super) struct Memo {
        entries: HashMap<PathBuf, Entry>,
        capacity: usize,
        settle: Duration,
    }

    impl Default for Memo {
        /// An empty memory with the capacity [`CAPACITY`] and the window
        /// [`SETTLE`].
        fn default() -> Self {
            Self::new(CAPACITY, SETTLE)
        }
    }

    impl Memo {
        /// An empty memory with the capacity `capacity` and the window
        /// `settle`.
        pub(super) fn new(capacity: usize, settle: Duration) -> Self {
            Self {
                entries: HashMap::new(),
                capacity,
                settle,
            }
        }

        /// The parts and the tag of the entry at `path`, when its stamps
        /// equal `html` and `metadata` and it is trusted at `now`: an entry
        /// that [`Memo::remember`] recorded as settled always, any other
        /// entry while `now` is earlier than `settle` after its anchor.
        pub(super) fn lookup(
            &self,
            path: &Path,
            html: &Stamp,
            metadata: &Stamp,
            now: SystemTime,
        ) -> Option<(ResponseParts, RecordTag)> {
            self.entries
                .get(path)
                .filter(|entry| entry.html == *html && entry.metadata == *metadata)
                .filter(|entry| {
                    entry
                        .fresh
                        .is_none_or(|anchor| within(anchor, self.settle, now))
                })
                .map(|entry| (entry.parts.clone(), entry.tag.clone()))
        }

        /// Records the pair of `html` and `metadata` at `path`, with `parts`
        /// and `tag`, at `now`. The anchor of the entry is the latest time
        /// of the two stamps when each stamp has a time, and `now`
        /// otherwise; the entry is settled when `now` is `settle` or more
        /// after its anchor. When the memory holds `capacity` pairs and none
        /// at `path`, one of them is removed first.
        pub(super) fn remember(
            &mut self,
            path: &Path,
            html: Stamp,
            metadata: Stamp,
            parts: &ResponseParts,
            tag: &RecordTag,
            now: SystemTime,
        ) {
            let anchor = html
                .latest()
                .zip(metadata.latest())
                .map_or(now, |(html, metadata)| html.max(metadata));
            let fresh = within(anchor, self.settle, now).then_some(anchor);
            if self.entries.len() >= self.capacity && !self.entries.contains_key(path) {
                let evicted = self.entries.keys().next().cloned();
                if let Some(evicted) = evicted {
                    self.entries.remove(&evicted);
                }
            }
            self.entries.insert(
                path.to_path_buf(),
                Entry {
                    html,
                    metadata,
                    parts: parts.clone(),
                    tag: tag.clone(),
                    fresh,
                },
            );
        }

        /// The number of pairs that the memory holds.
        #[cfg(test)]
        pub(super) fn len(&self) -> usize {
            self.entries.len()
        }
    }

    static MEMO: std::sync::LazyLock<Mutex<Memo>> = std::sync::LazyLock::new(Mutex::default);

    /// [`Memo::lookup`] in the memory of this process.
    pub(super) fn lookup(
        path: &Path,
        html: &Stamp,
        metadata: &Stamp,
        now: SystemTime,
    ) -> Option<(ResponseParts, RecordTag)> {
        MEMO.lock().or_poisoned().lookup(path, html, metadata, now)
    }

    /// [`Memo::remember`] in the memory of this process.
    pub(super) fn remember(
        path: &Path,
        html: Stamp,
        metadata: Stamp,
        parts: &ResponseParts,
        tag: &RecordTag,
        now: SystemTime,
    ) {
        MEMO.lock()
            .or_poisoned()
            .remember(path, html, metadata, parts, tag, now);
    }
}

/// Why a read of a stored page gives no page, with the error of the step
/// that failed.
#[derive(Debug)]
enum Unread {
    /// The page is absent, with an error that
    /// [`OpenFault::of`](crate::fs_boundary::OpenFault::of) takes for an
    /// absent entry.
    Absent(io::Error),
    /// An entry of the page is not what the publisher of the adapter
    /// writes there.
    Damaged(io::Error),
    /// Any other error.
    Failed(io::Error),
}

impl From<io::Error> for Unread {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

impl Unread {
    /// The read that `fault` ends: [`OpenFault::Absent`] is
    /// [`Unread::Absent`], [`OpenFault::Refused`] [`Unread::Damaged`] and
    /// [`OpenFault::Failed`] [`Unread::Failed`].
    ///
    /// [`OpenFault::Absent`]: crate::fs_boundary::OpenFault::Absent
    /// [`OpenFault::Refused`]: crate::fs_boundary::OpenFault::Refused
    /// [`OpenFault::Failed`]: crate::fs_boundary::OpenFault::Failed
    fn of_fault(fault: crate::fs_boundary::OpenFault) -> Self {
        use crate::fs_boundary::OpenFault;
        match fault {
            OpenFault::Absent(error) => Self::Absent(error),
            OpenFault::Refused(error) => Self::Damaged(error),
            OpenFault::Failed(error) => Self::Failed(error),
        }
    }

    /// What a read of the page file `file` below `root` found when it ended
    /// with this: [`Stored::Unstorable`] for [`Unread::Absent`] when
    /// [`unstorable`] of `file` in `root` gives an error, and the
    /// [`Stored`] that this converts into otherwise. Blocking I/O.
    fn probed(self, root: &crate::fs_boundary::Directory, file: &crate::path::Relative) -> Stored {
        match self {
            Self::Absent(_) if unstorable(root, file).is_some() => Stored::Unstorable,
            unread => unread.into(),
        }
    }

    /// The error of the step that failed.
    fn into_error(self) -> io::Error {
        match self {
            Self::Absent(error) | Self::Damaged(error) | Self::Failed(error) => error,
        }
    }
}

/// The stored page of `file` under `root`: its HTML, as
/// [`Representation::of_page`] gives it with the [`RecordTag`] of the
/// metadata record whose response parts this returns, and those parts, when
/// the page has metadata. `now` is the moment that the read passes to the
/// memory of verified pairs.
///
/// Each step of the read that fails ends it with an [`Unread`]:
/// - [`Unread::of_fault`] of the fault of [`Directory::locate`] of `file`,
///   and of the open of the HTML;
/// - the error of [`open_static_metadata`] and of [`parse_static_snapshot`];
/// - [`Unread::Failed`] with an error of the lock of the directory of the
///   page other than one of the kind `NotFound`.
///
/// [`Directory::locate`]: crate::fs_boundary::Directory::locate
fn read_paired_static_file(
    root: &crate::fs_boundary::Directory,
    file: &crate::path::Relative,
    now: std::time::SystemTime,
) -> Result<(Representation, Option<ResponseParts>), Unread> {
    #[cfg(test)]
    let file_path = &root.canonical().join(file.as_path());
    #[cfg(test)]
    crate::checkpoint::blocking(BlockingStep::ReadStarting, Key::path(file_path))?;
    let located = root.locate(file).map_err(Unread::of_fault)?;
    let (path, dir, name) = (located.path(), located.dir(), located.name());
    let lock = match publication_lock(dir, false) {
        Ok(lock) => Some(lock),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(Unread::Failed(error)),
    };
    let lockless = lock.is_none();
    // The argument says whether the snapshot is pinned without the lock;
    // only the checkpoint of test builds reads it.
    let pin_snapshot = |_lockless: bool| -> Result<(Opened, Option<Opened>), Unread> {
        // Open HTML first: absence of metadata then identifies a pinned legacy
        // generation, since publishers always commit metadata before HTML.
        let opened = Opened::regular(dir, name)
            .map_err(|error| Unread::of_fault(crate::fs_boundary::OpenFault::of(error)))?;
        #[cfg(test)]
        crate::checkpoint::blocking_when(
            _lockless,
            BlockingStep::LocklessHtmlPinned,
            Key::path(file_path),
        )?;
        let metadata = open_static_metadata(dir, name)?;
        Ok((opened, metadata))
    };
    let pinned = pin_snapshot(lockless);
    // Publishers replace both inodes. Once their handles are pinned together,
    // neither JSON parsing nor hashing needs to hold the directory read lock.
    drop(lock);
    let legacy = pinned
        .as_ref()
        .is_ok_and(|(_, metadata)| metadata.is_none());
    #[cfg(test)]
    crate::checkpoint::blocking_when(legacy, BlockingStep::LegacyClassified, Key::path(file_path))?;
    let mut snapshot = pinned.and_then(|pinned| parse_static_snapshot(path, pinned, now));
    if lockless && !legacy {
        #[cfg(test)]
        crate::checkpoint::blocking(
            BlockingStep::LocklessSnapshotValidated,
            Key::path(file_path),
        )?;
        // Even a failed snapshot can overlap the first publisher. Recheck and
        // reopen both formats under its lock before returning that failure.
        match publication_lock(dir, false) {
            Ok(lock) => {
                let pinned = pin_snapshot(false);
                drop(lock);
                snapshot = pinned.and_then(|pinned| parse_static_snapshot(path, pinned, now));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(Unread::Failed(error)),
        }
    }
    let (opened, page) = snapshot?;
    let (parts, tag) = page.unzip();
    Ok((Representation::of_page(opened, path, tag.as_ref())?, parts))
}

/// [`read_paired_static_file`] of the file at `file`, a path below `root`,
/// under the site root that [`SiteRoot::existing`](crate::fs_boundary::SiteRoot::existing)
/// gives for `root`, with the error of an [`Unread`].
#[cfg(test)]
fn read_page(root: &Path, file: &Path) -> io::Result<(Representation, Option<ResponseParts>)> {
    read_page_at(root, file, std::time::SystemTime::now())
}

/// [`read_page`] at `now`.
#[cfg(test)]
fn read_page_at(
    root: &Path,
    file: &Path,
    now: std::time::SystemTime,
) -> io::Result<(Representation, Option<ResponseParts>)> {
    let below = file.strip_prefix(root).map_err(io::Error::other)?;
    let asset = crate::path::AssetPath::parse(&below.to_string_lossy(), 0)
        .map_err(|refusal| io::Error::other(format!("{refusal:?}")))?;
    let crate::fs_boundary::Resolution::Open(site, ()) = crate::fs_boundary::SiteRoot::of(root)?
    else {
        return Err(io::ErrorKind::NotFound.into());
    };
    read_paired_static_file(site.directory(), asset.relative(), now).map_err(Unread::into_error)
}

/// The HTML of the pinned pair of `opened` and `metadata`, the page at
/// `path`, with the response parts and the [`RecordTag`] of its metadata
/// record when `metadata` is set. Each step of the read of the pair that
/// fails ends it with an [`Unread`]:
/// - the error of [`MetadataRecord::read`] and of
///   [`MetadataRecord::decode`] of the record;
/// - [`Unread::Damaged`] when the digest that the record holds is not the
///   digest of the HTML.
///
/// [`MetadataRecord::read`]: record::MetadataRecord::read
/// [`MetadataRecord::decode`]: record::MetadataRecord::decode
fn parse_static_snapshot(
    path: &Path,
    (mut opened, metadata): (Opened, Option<Opened>),
    now: std::time::SystemTime,
) -> Result<(Opened, Option<(ResponseParts, RecordTag)>), Unread> {
    let Some(metadata) = metadata else {
        return Ok((opened, None));
    };
    let html_stamp = verified::Stamp::of(&opened.metadata);
    let metadata_stamp = verified::Stamp::of(&metadata.metadata);
    if let Some(page) = verified::lookup(path, &html_stamp, &metadata_stamp, now) {
        return Ok((opened, Some(page)));
    }
    let record = record::MetadataRecord::read(&metadata.file)?;
    let tag = record.tag();
    let (version, digest, status, headers) = record.decode()?;
    #[cfg(test)]
    crate::checkpoint::observed(Observed::DigestVerified, Key::path(path));
    if version != 1 || digest != body_digest(&mut opened.file)? {
        return Err(Unread::Damaged(io::Error::new(
            io::ErrorKind::InvalidData,
            "inconsistent static representation",
        )));
    }
    let parts = stored_parts(status, &headers).map_err(Unread::Damaged)?;
    verified::remember(path, html_stamp, metadata_stamp, &parts, &tag, now);
    Ok((opened, Some((parts, tag))))
}

/// The response parts that the status and header fields of a
/// [`StoredResponse`] give.
fn stored_parts(status: Option<u16>, headers: &[(String, Vec<u8>)]) -> io::Result<ResponseParts> {
    let mut parts = ResponseParts {
        status: status
            .map(StatusCode::from_u16)
            .transpose()
            .map_err(io::Error::other)?,
        ..Default::default()
    };
    for (name, value) in headers {
        parts.headers.append(
            header::HeaderName::from_bytes(name.as_bytes()).map_err(io::Error::other)?,
            header::HeaderValue::from_bytes(value).map_err(io::Error::other)?,
        );
    }
    Ok(parts)
}

/// Records at `now` the pair that the publisher of `file_path`, the file
/// `file` under the site root `root`, renamed into `dir` as verified, keyed
/// by the [`Located::path`](crate::fs_boundary::Located::path) of `file` as
/// [`read_paired_static_file`] keys it. The adapter renames files into `dir`
/// only through [`scratch::Staged::publish`], which
/// [`publication::publish`] calls under the publication lock of `dir`,
/// taken exclusively, and the caller holds that lock from before both of its
/// renames until this returns, so the entries that this opens are the ones
/// that the caller renamed. `metadata` holds the digest of the HTML bytes
/// that the caller staged, and `tag` is the [`RecordTag`] of the bytes of
/// the metadata record that it staged; a writer that edits the file in place
/// without that lock is outside the guarantee that the section "Static
/// routes and deployment" of the README gives.
fn remember_published(
    root: &crate::fs_boundary::Directory,
    file_path: &Path,
    file: &crate::path::Relative,
    dir: &cap_std::fs::Dir,
    metadata: &StoredResponse,
    tag: &RecordTag,
    now: std::time::SystemTime,
) -> io::Result<()> {
    #[cfg(test)]
    crate::checkpoint::blocking(BlockingStep::PairRecording, Key::path(file_path))?;
    let name = Path::new(
        file_path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no name"))?,
    );
    let html = Opened::regular(dir, name)?;
    let stored = open_static_metadata(dir, name)
        .map_err(Unread::into_error)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "published metadata is absent"))?;
    let (_, _, status, headers) = metadata;
    let located = root
        .locate(file)
        .map_err(crate::fs_boundary::OpenFault::into_error)?;
    verified::remember(
        located.path(),
        verified::Stamp::of(&html.metadata),
        verified::Stamp::of(&stored.metadata),
        &stored_parts(*status, headers)?,
        tag,
        now,
    );
    Ok(())
}

/// Publishes `html` as the page of `destination` into the site root of its
/// frame, with `snapshot`, the parts that its render set. When the
/// publication fails with [`StaticStorageError::MetadataTooLarge`], the
/// failure carries the page of `html` with the status of `snapshot`, `200`
/// when it sets none.
async fn write_static_route_managed(
    destination: &Destination,
    snapshot: ResponseParts,
    html: String,
    render_permit: Option<Permit>,
) -> Result<(), Failure> {
    let file_path = destination.file_path();
    let (frame, artifact) = (destination.frame.clone(), destination.artifact.clone());
    blocking("static page publication", move || {
        // The blocking operation owns its render permit even if its async
        // caller is canceled. Root coordination covers all staging and cleanup.
        let _render_permit = render_permit;
        match publication::publish(frame.publisher(), &artifact, &file_path, &html, &snapshot) {
            Err(error @ StaticStorageError::MetadataTooLarge { .. }) => {
                let status = snapshot.status.unwrap_or(StatusCode::OK);
                Err(Failure {
                    error: error.into(),
                    carries: Carries::Page(Box::new(RenderedPage::new(html, status, snapshot))),
                })
            }
            published => published.map_err(Failure::from),
        }
    })
    .await??;
    Ok(())
}

/// Runs `work` through [`ntex::rt::spawn_blocking`]; when that gives an
/// error, the error is [`Incomplete`] of `step`.
pub(crate) async fn blocking<T: Send + 'static>(
    step: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Incomplete> {
    ntex::rt::spawn_blocking(work)
        .await
        .map_err(|_| Incomplete { step })
}

/// The error of [`blocking`] for a `step`.
#[derive(Debug)]
pub(crate) struct Incomplete {
    step: &'static str,
}

impl std::fmt::Display for Incomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} did not complete: its blocking task panicked or its thread pool stopped",
            self.step
        )
    }
}

impl std::error::Error for Incomplete {}

pub(crate) fn handle_static_route<IV, St, In>(
    method: leptos_router::Method,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    regenerate: Vec<RegenerationFn>,
    runtime: Arc<StaticRuntime>,
) -> crate::entry::Bound<St, In>
where
    St: State,
    In: 'static,
    IV: IntoView + 'static,
{
    // The site root, which the first read that resolves it keeps for the
    // reads after it.
    let held: Arc<crate::fs_boundary::RootCell> = Arc::default();
    let handler = move |admission: crate::entry::Admission, ()| {
        let app_fn = app_fn.clone();
        let additional_context = additional_context.clone();
        let regenerate = regenerate.clone();
        let runtime = runtime.clone();
        let held = held.clone();
        async move {
            let req = admission.http();
            let options = match crate::entry::options(req) {
                Ok(options) => options,
                Err(refusal) => return Reply::refused(refusal, None),
            };
            let requested = req.uri().path().as_str();
            let Ok(artifact) = ArtifactPath::parse(requested) else {
                return Reply::refused(Refusal::NotFound, None);
            };
            // A request whose path is not in the spelling that
            // `RoutePath::canonical` gives it is answered with 404 before a
            // published page is read or a render starts.
            if artifact.route().as_str() != requested {
                return Reply::refused(Refusal::NotFound, None);
            }
            let root = PathBuf::from(&*options.site_root);
            let file_path = artifact.file().clone();
            let page: Arc<str> = artifact.route().as_str().into();
            let first = open_static_response(
                &runtime,
                &page,
                (held.clone(), root.clone()),
                file_path.clone(),
            )
            .await;
            let stored = match first {
                Stored::Page(..) => first,
                Stored::Unstorable => return Reply::refused(Refusal::NotFound, None),
                // `open_static_response` reported the read.
                Stored::Failed(_) => return Reply::refused(Refusal::StaticUnavailable, None),
                Stored::Absent | Stored::Damaged(_) => {
                    #[cfg(test)]
                    crate::checkpoint::suspended(AsyncStep::CacheMissed, Key::path(&root)).await;
                    let rendered = runtime
                        .render(
                            Demand::Request,
                            method,
                            options,
                            artifact,
                            app_fn,
                            additional_context,
                            regenerate,
                        )
                        .await;
                    // The generation reports its outcome; the response only
                    // carries it.
                    let outcome = match rendered {
                        Ok(outcome) => outcome,
                        Err(Failure {
                            carries: Carries::Stop(cause),
                            ..
                        }) => return Reply::refused(Refusal::stopped(cause), None),
                        Err(Failure {
                            carries: Carries::Page(page),
                            ..
                        }) => return Reply::inline(*page),
                        Err(Failure {
                            error: err,
                            carries: Carries::Nothing,
                        }) => {
                            let refusal = if err.is_admission() {
                                Refusal::Capacity
                            } else {
                                Refusal::StaticUnavailable
                            };
                            return Reply::refused(refusal, None);
                        }
                    };
                    match outcome {
                        StaticOutcome::Inline(page) => return Reply::inline(page),
                        StaticOutcome::Published => {
                            #[cfg(test)]
                            crate::checkpoint::suspended(
                                AsyncStep::ArtifactReopening,
                                Key::path(&root),
                            )
                            .await;
                            open_static_response(&runtime, &page, (held, root), file_path).await
                        }
                    }
                }
            };
            let (file, parts) = match stored {
                // The section "Header fields" of the rustdoc of
                // `ResponseOptions` gives the media type of the file.
                Stored::Page(file, Some(parts)) => (
                    (*file).with_media_type(crate::response::HTML_UTF8),
                    Some(parts),
                ),
                Stored::Page(file, None) => (*file, None),
                // The page that the generation published is gone.
                Stored::Absent | Stored::Unstorable => {
                    runtime.emit(&Report::Unserved {
                        path: page,
                        error: "static representation unavailable after publication".to_owned(),
                    });
                    return Reply::refused(Refusal::StaticUnavailable, None);
                }
                // `open_static_response` reported the read.
                Stored::Damaged(_) | Stored::Failed(_) => {
                    return Reply::refused(Refusal::StaticUnavailable, None);
                }
            };
            crate::files::serve(file, req, parts)
        }
    };
    crate::entry::route::<St, In, _, _, _>(crate::entry::Methods::of(method), move || handler)
}

/// What a read of the stored page of a static route found.
///
/// When the read of its stored page that a request makes before a render is
/// [`Stored::Absent`] or [`Stored::Damaged`], the handler of a static route
/// asks for a render of the page; when that read is [`Stored::Failed`], it
/// answers with [`Refusal::StaticUnavailable`] without a render, and when it
/// is [`Stored::Unstorable`], with [`Refusal::NotFound`] without a render.
pub(super) enum Stored {
    /// The page, with the response parts stored with it.
    Page(Box<Representation>, Option<ResponseParts>),
    /// The page is absent, other than as [`Stored::Unstorable`].
    Absent,
    /// The page is absent, and [`unstorable`] or
    /// [`Place::unstorable`](crate::fs_boundary::Place::unstorable) gives an
    /// error for its file.
    Unstorable,
    /// The read ended with [`Unread::Damaged`].
    Damaged(io::Error),
    /// Any other error that ended the read.
    Failed(io::Error),
}

impl From<Unread> for Stored {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Absent(_) => Self::Absent,
            Unread::Damaged(error) => Self::Damaged(error),
            Unread::Failed(error) => Self::Failed(error),
        }
    }
}

/// Reads the stored page in `file` under the site root at `site_root` with
/// [`read_blocking`], as a cache hit reads it, through what
/// [`SiteRoot::held`](crate::fs_boundary::SiteRoot::held) gives for `held`
/// and `site_root`: for a root, [`read_in`] of `file` in it; for
/// [`Resolution::Missing`](crate::fs_boundary::Resolution::Missing),
/// [`Stored::Unstorable`] when
/// [`Place::unstorable`](crate::fs_boundary::Place::unstorable) of `file`
/// gives an error and [`Stored::Absent`] otherwise; for its error,
/// [`Unread::of_fault`] of [`OpenFault::of`] of it, as [`Stored`].
///
/// [`OpenFault::of`]: crate::fs_boundary::OpenFault::of
pub(super) async fn read_stored(
    (held, site_root): (Arc<crate::fs_boundary::RootCell>, PathBuf),
    file: crate::path::Relative,
) -> Stored {
    read_blocking(
        move || match crate::fs_boundary::SiteRoot::held(&held, &site_root) {
            Ok(crate::fs_boundary::Resolution::Open(root, ())) => read_in(&root, &file),
            Ok(crate::fs_boundary::Resolution::Missing(place)) => match place.unstorable(&file) {
                Some(_) => Stored::Unstorable,
                None => Stored::Absent,
            },
            Err(error) => Unread::of_fault(crate::fs_boundary::OpenFault::of(error)).into(),
        },
    )
    .await
}

/// [`read_in`] of `file` in `root`, in a blocking task, as [`read_stored`]
/// runs it.
pub(super) async fn read_stored_in(
    root: Arc<crate::fs_boundary::SiteRoot>,
    file: crate::path::Relative,
) -> Stored {
    read_blocking(move || read_in(&root, &file)).await
}

/// `read` in a blocking task; when [`blocking`] gives its error, an
/// [`Incomplete`], [`Stored::Failed`] with it.
async fn read_blocking(read: impl FnOnce() -> Stored + Send + 'static) -> Stored {
    blocking("static page read", read)
        .await
        .unwrap_or_else(|incomplete| Stored::Failed(io::Error::other(incomplete)))
}

/// The stored page in `file` under `root`: [`read_paired_static_file`] in
/// it, whose error is taken [`Unread::probed`] in `root`. Blocking I/O.
fn read_in(root: &crate::fs_boundary::SiteRoot, file: &crate::path::Relative) -> Stored {
    match read_paired_static_file(root.directory(), file, std::time::SystemTime::now()) {
        Ok((page, parts)) => Stored::Page(Box::new(page), parts),
        Err(unread) => unread.probed(root.directory(), file),
    }
}

/// The error of the lookup of the names of the page file `file` below
/// `root` when its kind is `InvalidFilename`; `None` when the lookup
/// succeeds or fails with an error of another kind. The lookup is
/// [`Directory::probe`](crate::fs_boundary::Directory::probe) of `file` in
/// `root`. Blocking I/O.
fn unstorable(
    root: &crate::fs_boundary::Directory,
    file: &crate::path::Relative,
) -> Option<io::Error> {
    match root.probe(file) {
        Err(error) if error.kind() == io::ErrorKind::InvalidFilename => Some(error),
        Ok(_) | Err(_) => None,
    }
}

/// The stored page of `page` in `file` under `root`, read for a request as
/// [`read_stored`] reads it. A read that finds the page [`Stored::Damaged`]
/// or [`Stored::Failed`] is reported here, once for each read; an absent
/// page is not, since the request decides what its absence means.
async fn open_static_response(
    runtime: &StaticRuntime,
    page: &Arc<str>,
    root: (Arc<crate::fs_boundary::RootCell>, PathBuf),
    file: crate::path::Relative,
) -> Stored {
    let stored = read_stored(root, file).await;
    if let Stored::Damaged(error) | Stored::Failed(error) = &stored {
        runtime.emit(&Report::Unserved {
            path: page.clone(),
            error: error.to_string(),
        });
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos::prelude::Owner;
    use lets_expect::lets_expect;

    async fn cancelled_initial_render(survivor: bool) -> (usize, usize, bool) {
        use crate::tests::support::root::TempRoot;
        use leptos::prelude::{Suspend, on_cleanup};
        use std::sync::atomic::AtomicUsize;
        crate::entry::process();
        let root = TempRoot::new("static_cancellation");
        let options = LeptosOptions::builder()
            .output_name("static_cancellation")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let runtime = Arc::new(StaticRuntime::default());
        let cleanup = Arc::new(AtomicUsize::new(0));
        let retained = Arc::new(Mutex::new(None));
        let (started_tx, started_rx) = futures::channel::oneshot::channel();
        let started_tx = Arc::new(Mutex::new(Some(started_tx)));
        let (release_tx, release_rx) = futures::channel::oneshot::channel::<()>();
        let release_rx = Arc::new(Mutex::new(Some(release_rx)));
        let app_fn = {
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            move || {
                let started = started_tx.lock().unwrap().take().unwrap();
                let released = release_rx.lock().unwrap().take().unwrap();
                Suspend::new(async move {
                    let _ = started.send(());
                    let _ = released.await;
                    "released"
                })
            }
        };
        let context = {
            let cleanup = cleanup.clone();
            let retained = retained.clone();
            move || {
                *retained.lock().unwrap() = Owner::current();
                let cleanup = cleanup.clone();
                on_cleanup(move || {
                    cleanup.fetch_add(1, Ordering::SeqCst);
                });
            }
        };
        let mut first = Box::pin(runtime.render(
            Demand::Request,
            leptos_router::Method::Get,
            options.clone(),
            "/pending".into(),
            app_fn.clone(),
            crate::environment::AppContext::new(context.clone()),
            Vec::new(),
        ));
        match futures::future::select(first.as_mut(), started_rx).await {
            futures::future::Either::Right((Ok(()), _)) => {}
            _ => panic!("renderer must suspend before cancellation"),
        }
        let mut second = Box::pin(runtime.render(
            Demand::Request,
            leptos_router::Method::Get,
            options,
            "/pending".into(),
            app_fn,
            crate::environment::AppContext::new(context),
            Vec::new(),
        ));
        if survivor {
            // Poll until the second receiver is actually registered; the
            // renderer stays suspended on the independent release channel.
            futures::future::poll_fn(|cx| {
                assert!(second.as_mut().poll(cx).is_pending());
                let count = runtime
                    .snapshot()
                    .iter()
                    .map(|row| row.callers)
                    .sum::<usize>();
                if count == 2 {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            })
            .await;
        }
        drop(first);
        let before = cleanup.load(Ordering::SeqCst);
        let completed = if survivor {
            release_tx.send(()).unwrap();
            second.await.is_ok()
        } else {
            drop(second);
            true
        };
        // A scheduler turn lets the task finish its destructor sequence.
        // The condition is observed directly, not inferred from a sleep.
        ntex::time::timeout(
            ntex::time::Millis(1000),
            futures::future::poll_fn(|cx| {
                if runtime.snapshot().is_empty() {
                    std::task::Poll::Ready(())
                } else {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                }
            }),
        )
        .await
        .expect("static task failed to terminate after cancellation/completion");
        let after = cleanup.load(Ordering::SeqCst);
        drop(retained);
        (before, after, completed)
    }

    lets_expect! {
        expect(crate::tests::support::runtime::run(move || cancelled_initial_render(survivor))) as the_pending_static_render {
            let survivor = false;
            to releases_the_owner_when_its_last_waiter_leaves { equal((0_usize, 1_usize, true)) }
            when another_waiter_remains {
                let survivor = true;
                to completes_for_the_survivor_before_cleanup { equal((0_usize, 1_usize, true)) }
            }
        }
    }

    use crate::tests::support::{self, root::TempRoot};

    type FilenamePublication = Result<(String, Option<StatusCode>, Vec<Vec<u8>>, usize), String>;

    async fn publish_fitting_filename(segment: String) -> FilenamePublication {
        use std::io::Read;
        let root = TempRoot::new("fitting_static_filename");
        let options = LeptosOptions::builder()
            .output_name("fitting_static_filename")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let file_name = format!("{segment}.html");
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        response.append_header(header::SET_COOKIE, header::HeaderValue::from_static("a=1"));
        response.append_header(header::SET_COOKIE, header::HeaderValue::from_static("b=2"));
        publish(
            &options,
            Some(response),
            &format!("/{segment}"),
            "complete-long-name-body".into(),
        )
        .await
        .map_err(|error| format!("publication failed: {error}"))?;
        let (mut file, parts) = read_page(&root, &root.join(file_name))
            .map_err(|error| format!("durable read failed: {error}"))?;
        let parts = parts.ok_or("published response has no durable metadata")?;
        let mut body = String::new();
        file.read_to_string(&mut body)
            .map_err(|error| format!("body read failed: {error}"))?;
        let cookies = parts
            .headers
            .get_all(header::SET_COOKIE)
            .map(|value| value.as_bytes().to_vec())
            .collect();
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| is_stray_entry(&entry.file_name()))
            .count();
        Ok((body, parts.status, cookies, leftovers))
    }

    fn be_a_complete_filename_publication(
        actual: &FilenamePublication,
    ) -> lets_expect::AssertionResult {
        lets_expect::equal(Ok((
            "complete-long-name-body".to_owned(),
            Some(StatusCode::CREATED),
            vec![b"a=1".to_vec(), b"b=2".to_vec()],
            0,
        )))(actual)
    }

    lets_expect! {
        expect(support::runtime::run(move || publish_fitting_filename(segment))) as static_publication_with_fitting_names {
            let segment = "a".repeat(230);
            to publishes_the_complete_representation { be_a_complete_filename_publication }
            when the_html_name_reaches_the_portable_limit {
                let segment = "a".repeat(250);
                to publishes_the_complete_representation { be_a_complete_filename_publication }
            }
            when the_html_name_reaches_the_portable_limit_in_utf8_bytes {
                let segment = "界".repeat(83);
                to publishes_the_complete_representation { be_a_complete_filename_publication }
            }
        }
    }

    #[derive(Debug)]
    struct PublicationObservation {
        body: String,
        status: Option<StatusCode>,
        cookies: Vec<Vec<u8>>,
        leftovers: usize,
    }

    async fn published_response(captured: bool) -> PublicationObservation {
        use std::io::Read;
        let root = TempRoot::new("durable_publication");
        let options = LeptosOptions::builder()
            .output_name("durable_publication")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let response = captured.then(|| {
            let parts = ResponseOptions::default();
            parts.set_status(StatusCode::CREATED);
            parts.append_header(header::SET_COOKIE, header::HeaderValue::from_static("a=1"));
            parts.append_header(header::SET_COOKIE, header::HeaderValue::from_static("b=2"));
            parts
        });
        publish(&options, response, "/page", "published-body".into())
            .await
            .unwrap();
        let (mut file, parts) = read_page(&root, &root.join("page.html")).unwrap();
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        let parts = parts.unwrap();
        let cookies = parts
            .headers
            .get_all(header::SET_COOKIE)
            .map(|value| value.as_bytes().to_vec())
            .collect();
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| is_stray_entry(&entry.file_name()))
            .count();
        PublicationObservation {
            body,
            status: parts.status,
            cookies,
            leftovers,
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || published_response(captured))) as the_durable_static_response {
            let captured = true;
            to keeps_body_and_status_together { have(body) equal("published-body".to_owned()), have(status) equal(Some(StatusCode::CREATED)) }
            to preserves_repeated_cookie_values { have(cookies) equal(vec![b"a=1".to_vec(), b"b=2".to_vec()]) }
            to removes_owned_temporary_files { have(leftovers) equal(0_usize) }
            when no_response_options_were_provided {
                let captured = false;
                to persists_the_default_representation { have(body) equal("published-body".to_owned()), have(status) be_none, have(cookies) equal(Vec::<Vec<u8>>::new()) }
            }
        }
    }

    #[cfg(all(test, unix))]
    mod unix {
        use super::*;
        use std::io::Read;

        async fn alias_pair(nested: bool) -> (String, Option<StatusCode>) {
            let parent = TempRoot::new("paired_alias_contract");
            let root = parent.join("site");
            fs::create_dir(&root).unwrap();
            let alias = parent.join("alias");
            std::os::unix::fs::symlink(&root, &alias).unwrap();
            let first = LeptosOptions::builder()
                .output_name("alias")
                .site_root(root.to_string_lossy().into_owned())
                .build();
            let second = LeptosOptions::builder()
                .output_name("alias")
                .site_root(
                    (if nested { root.join("nested") } else { alias })
                        .to_string_lossy()
                        .into_owned(),
                )
                .build();
            let first_path = if nested { "/nested/page" } else { "/page" };
            let response = ResponseOptions::default();
            response.set_status(StatusCode::CREATED);
            publish(&first, Some(response), first_path, "epoch-one".into())
                .await
                .unwrap();
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            publish(&second, Some(response), "/page", "epoch-two".into())
                .await
                .unwrap();
            let (mut file, parts) =
                read_page(&root, &static_path(&first, first_path).unwrap()).unwrap();
            let mut html = String::new();
            file.read_to_string(&mut html).unwrap();
            (html, parts.and_then(|parts| parts.status))
        }
        lets_expect! {
            expect(support::runtime::run(move || alias_pair(nested))) as the_physical_artifact_identity {
                let nested = false;
                to reads_the_latest_body_and_status_through_a_root_alias { equal(("epoch-two".to_owned(), Some(StatusCode::ACCEPTED))) }
                when the_roots_are_nested {
                    let nested = true;
                    to reads_the_same_physical_pair { equal(("epoch-two".to_owned(), Some(StatusCode::ACCEPTED))) }
                }
            }
        }
    }
    #[derive(Debug)]
    struct CommitObservation {
        lock_blocked: bool,
        incomplete_rejected: bool,
        body: String,
        status: Option<StatusCode>,
    }
    async fn publication_interleaving(interrupt: bool) -> CommitObservation {
        use std::io::Read;
        let root = TempRoot::new("controlled_publication");
        let options = LeptosOptions::builder()
            .output_name("controlled_publication")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        publish(&options, Some(response), "/page", "old-body".into())
            .await
            .unwrap();
        let path = root.join("page.html");
        let mut lock_blocked = false;
        let mut incomplete_rejected = false;
        if interrupt {
            let _publication = crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::MetadataCommitted,
                crate::checkpoint::Key::Path(path.clone()),
                crate::checkpoint::BlockingAction::Run(Box::new(|| {
                    Err(io::Error::other(
                        "controlled interruption after metadata publication",
                    ))
                })),
            );
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            let result = publish(&options, Some(response), "/page", "new-body".into()).await;
            assert!(
                result.is_err(),
                "the injected publication interruption must be reached"
            );
            incomplete_rejected = read_page(&root, &path)
                .is_err_and(|error| error.kind() == io::ErrorKind::InvalidData);
        } else {
            let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let _publication = crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::MetadataCommitted,
                crate::checkpoint::Key::Path(path.clone()),
                crate::checkpoint::BlockingAction::Run(Box::new(move || {
                    let _ = entered_tx.send(());
                    release_rx.recv().map_err(io::Error::other)
                })),
            );
            let options = options.clone();
            let writer = ntex::rt::spawn(async move {
                let response = ResponseOptions::default();
                response.set_status(StatusCode::ACCEPTED);
                publish(&options, Some(response), "/page", "new-body".into()).await
            });
            let writer = match futures::future::select(Box::pin(entered_rx), Box::pin(writer)).await
            {
                futures::future::Either::Left((Ok(()), writer)) => writer,
                futures::future::Either::Left((Err(error), _)) => {
                    panic!("publication checkpoint ended: {error}")
                }
                futures::future::Either::Right((result, _)) => {
                    panic!("writer ended before the publication checkpoint: {result:?}")
                }
            };
            let parent = cap_std::fs::Dir::open_ambient_dir(
                path.parent().unwrap(),
                cap_std::ambient_authority(),
            )
            .unwrap();
            let lock =
                crate::fs_boundary::open_regular(&parent, Path::new(PUBLICATION_LOCK)).unwrap();
            lock_blocked = matches!(
                fs4::FileExt::try_lock_shared(&lock),
                Err(fs4::TryLockError::WouldBlock)
            );
            release_tx.send(()).unwrap();
            writer.await.unwrap().unwrap();
        }
        if interrupt {
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            publish(&options, Some(response), "/page", "new-body".into())
                .await
                .unwrap();
        }
        let (mut file, parts) = read_page(&root, &path).unwrap();
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        CommitObservation {
            lock_blocked,
            incomplete_rejected,
            body,
            status: parts.and_then(|parts| parts.status),
        }
    }
    lets_expect! {
        expect(support::runtime::run(move || publication_interleaving(interrupt))) as the_controlled_static_commit {
            let interrupt = false;
            to excludes_a_reader_between_metadata_and_html { have(lock_blocked) be_true }
            to publishes_one_complete_response { have(body) equal("new-body".to_owned()), have(status) equal(Some(StatusCode::ACCEPTED)) }
            when publication_is_interrupted_after_metadata {
                let interrupt = true;
                to rejects_the_incomplete_representation { have(incomplete_rejected) be_true }
                to recovers_with_a_complete_representation { have(body) equal("new-body".to_owned()), have(status) equal(Some(StatusCode::ACCEPTED)) }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod lockless_read_tests {
    use super::*;
    use lets_expect::*;
    use std::{io::Read, os::unix::fs::MetadataExt, time::Duration};

    #[derive(Debug)]
    struct Observation {
        old_inode: u64,
        returned_inode: u64,
        published_inode: u64,
        status: Option<StatusCode>,
        body: String,
        writer_holds_exclusive_lock: bool,
        expected_body: String,
    }

    async fn first_writer_during_read(changed_body: bool) -> Result<Observation, String> {
        let new_body = if changed_body {
            "new-body"
        } else {
            "same-body"
        };
        let root = crate::tests::support::root::TempRoot::new("static_first_writer");
        let segment = "page";
        let filename = format!("{segment}.html");
        let route = format!("/{segment}");
        let path = root.join(&filename);
        let options = LeptosOptions::builder()
            .output_name("static_first_writer")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        publish(&options, Some(response), &route, "same-body".into())
            .await
            .unwrap();
        let old_inode = fs::metadata(&path).unwrap().ino();
        fs::remove_file(root.join(PUBLICATION_LOCK)).unwrap();

        let (pinned_tx, pinned_rx) = futures::channel::oneshot::channel();
        let (continue_read_tx, continue_read_rx) = std::sync::mpsc::channel();
        let _pin = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::LocklessHtmlPinned,
            crate::checkpoint::Key::Path(path.canonicalize().unwrap()),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                pinned_tx
                    .send(())
                    .map_err(|_| io::Error::other("pin receiver ended"))?;
                continue_read_rx
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)
            })),
        );
        let (validated_tx, validated_rx) = futures::channel::oneshot::channel();
        let _validation = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::LocklessSnapshotValidated,
            crate::checkpoint::Key::Path(path.canonicalize().unwrap()),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                validated_tx
                    .send(())
                    .map_err(|_| io::Error::other("validation receiver ended"))
            })),
        );
        // Dropping the gate on a way out releases the writer.
        let (mut metadata, held_after_metadata) = crate::tests::support::gate::gate();
        let _publication = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::MetadataCommitted,
            crate::checkpoint::Key::Path(path.clone()),
            crate::checkpoint::BlockingAction::Hold(held_after_metadata),
        );
        let reader = ntex::rt::spawn_blocking({
            let root = root.clone();
            let path = path.clone();
            move || read_page(&root, &path)
        });
        let reader = match futures::future::select(Box::pin(pinned_rx), Box::pin(reader)).await {
            futures::future::Either::Left((Ok(()), reader)) => reader,
            futures::future::Either::Left((Err(error), _)) => {
                return Err(format!("reader pin notification ended: {error}"));
            }
            futures::future::Either::Right((result, _)) => {
                return Err(match result {
                    Ok(Err(error)) => {
                        format!("initial read completed before first writer: {error}")
                    }
                    Ok(Ok(_)) => "initial read completed before first-writer gate".to_owned(),
                    Err(error) => format!("initial read task failed: {error}"),
                });
            }
        };
        let writer_root = root.clone();
        let writer = ntex::rt::spawn(async move {
            let _root = writer_root;
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            publish(&options, Some(response), &route, new_body.into()).await
        });
        let committed = Box::pin(metadata.reached("the writer commits its metadata"));
        let writer = match futures::future::select(committed, Box::pin(writer)).await {
            futures::future::Either::Left(((), writer)) => writer,
            futures::future::Either::Right((result, _)) => {
                return Err(match result {
                    Ok(Err(error)) => format!("writer ended before metadata notification: {error}"),
                    Ok(Ok(())) => "writer ended before metadata gate".to_owned(),
                    Err(error) => {
                        format!("writer task ended before metadata notification: {error}")
                    }
                });
            }
        };
        let dir = cap_std::fs::Dir::open_ambient_dir(
            path.parent().unwrap(),
            cap_std::ambient_authority(),
        )
        .unwrap();
        let lock = crate::fs_boundary::open_regular(&dir, Path::new(PUBLICATION_LOCK)).unwrap();
        let writer_holds_exclusive_lock = matches!(
            fs4::FileExt::try_lock_shared(&lock),
            Err(fs4::TryLockError::WouldBlock)
        );
        drop(lock);
        continue_read_tx.send(()).unwrap();
        let reader = match futures::future::select(Box::pin(validated_rx), reader).await {
            futures::future::Either::Left((Ok(()), reader)) => reader,
            futures::future::Either::Left((Err(error), _)) => {
                return Err(format!("validation notification ended: {error}"));
            }
            futures::future::Either::Right((result, _)) => {
                return Err(match result {
                    Ok(Err(error)) => {
                        format!("reader ended before validation notification: {error}")
                    }
                    Ok(Ok(_)) => "reader ended before validation gate".to_owned(),
                    Err(error) => {
                        format!("reader task ended before validation notification: {error}")
                    }
                });
            }
        };
        metadata.open();
        writer.await.unwrap().unwrap();
        let (mut file, parts) = reader
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        let returned_inode = file.file().metadata().unwrap().ino();
        let published_inode = fs::metadata(&path).unwrap().ino();
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        Ok(Observation {
            old_inode,
            returned_inode,
            published_inode,
            status: parts.and_then(|parts| parts.status),
            body,
            writer_holds_exclusive_lock,
            expected_body: new_body.to_owned(),
        })
    }

    fn first_writer_result(changed_body: bool) -> Result<Observation, String> {
        crate::tests::support::runtime::run(move || async move {
            ntex::time::timeout(
                ntex::time::Millis(10_000),
                first_writer_during_read(changed_body),
            )
            .await
            .unwrap_or_else(|_| {
                Err("TECHNICAL DEADLINE: first-writer fixture did not finish".to_owned())
            })
        })
    }

    fn be_one_published_generation(result: &Result<Observation, String>) -> AssertionResult {
        let actual = result.as_ref().map_err(|error| {
            AssertionError::new(vec![format!(
                "expected a complete snapshot after first writer, got {error}"
            )])
        })?;
        if actual.returned_inode == actual.published_inode
            && actual.returned_inode != actual.old_inode
            && actual.status == Some(StatusCode::ACCEPTED)
            && actual.body == actual.expected_body
            && actual.writer_holds_exclusive_lock
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected final inode/status202/body under observed writer EX; actual {actual:?}"
            )]))
        }
    }

    lets_expect! {
        expect(first_writer_result(changed_body)) as the_first_writer_during_a_lockless_read {
            let changed_body = false;
            to returns_one_complete_published_generation { be_one_published_generation }
            when the_writer_changes_the_html_bytes {
                let changed_body = true;
                to retries_the_failed_snapshot_under_the_new_lock { be_one_published_generation }
            }
        }
    }
}

#[cfg(test)]
mod digest_specs {
    use super::*;
    use crate::tests::support::{self, root::TempRoot};
    use lets_expect::*;
    use std::io::Read;

    type Snapshot = (String, Option<StatusCode>, Option<String>);

    async fn read_during_digest(another_route: bool) -> Option<Snapshot> {
        let root = TempRoot::new("static_digest_reader");
        let options = LeptosOptions::builder()
            .output_name("static_digest_reader")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let old = ResponseOptions::default();
        old.set_status(StatusCode::CREATED);
        old.insert_header(
            header::HeaderName::from_static("x-generation"),
            header::HeaderValue::from_static("old"),
        );
        publish(&options, Some(old.clone()), "/a", "old-body".into())
            .await
            .unwrap();
        let reader_route = if another_route {
            let writer_bucket = lock_name(Path::new("a.html"));
            let name = (0..1024)
                .map(|index| PathBuf::from(format!("page-{index}.html")))
                .find(|name| lock_name(name) == writer_bucket)
                .expect("fixture must find a different route sharing the scratch bucket");
            let route = format!("/{}", name.file_stem().unwrap().to_string_lossy());
            publish(&options, Some(old), &route, "old-body".into())
                .await
                .unwrap();
            route
        } else {
            "/a".to_owned()
        };
        let reader_path = static_path(&options, &reader_route).unwrap();
        // Dropping the gate on a way out releases the writer.
        let (mut digest, held_at_digest) = crate::tests::support::gate::gate();
        let _registration = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::DigestStarting,
            crate::checkpoint::Key::Path(root.join("a.html")),
            crate::checkpoint::BlockingAction::Hold(held_at_digest),
        );
        let writer_root = root.clone();
        let writer = ntex::rt::spawn(async move {
            let _root = writer_root;
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            publish(&options, Some(response), "/a", "new-body".into()).await
        });
        digest.reached("the writer reaches the digest step").await;
        let reader_root = root.clone();
        let observed = ntex::rt::spawn_blocking(move || -> io::Result<Option<Snapshot>> {
            let dir = cap_std::fs::Dir::open_ambient_dir(
                reader_path.parent().unwrap(),
                cap_std::ambient_authority(),
            )?;
            let shared = crate::fs_boundary::open_regular(&dir, Path::new(PUBLICATION_LOCK))?;
            match fs4::FileExt::try_lock_shared(&shared) {
                Ok(()) => {}
                Err(fs4::TryLockError::WouldBlock) => return Ok(None),
                Err(error) => return Err(io::Error::other(error)),
            }
            // The writer stays at its gate until this real read
            // finishes; checking availability alone would not prove the pair.
            let (mut file, parts) = read_page(&reader_root, &reader_path)?;
            let mut body = String::new();
            file.read_to_string(&mut body)?;
            let parts = parts.ok_or_else(|| io::Error::other("expected generated metadata"))?;
            let generation = parts
                .headers
                .get("x-generation")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            Ok(Some((body, parts.status, generation)))
        })
        .await
        .expect("reader blocking task must complete")
        .expect("reader I/O must succeed");
        digest.open();
        writer
            .await
            .expect("writer task must complete")
            .expect("publication must succeed");
        observed
    }

    fn read_previous_static_representation(observed: &Option<Snapshot>) -> AssertionResult {
        let expected = Some((
            "old-body".to_owned(),
            Some(StatusCode::CREATED),
            Some("old".to_owned()),
        ));
        if *observed == expected {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "reader must finish with the complete previous representation during digest computation; expected {expected:?}, got {observed:?} (None means its shared lock was blocked)"
            )]))
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || read_during_digest(another_route))) as reader_during_static_digest {
            let another_route = false;
            to reads_the_complete_previous_representation { read_previous_static_representation }
            when another_route_shares_the_lock_bucket {
                let another_route = true;
                to reads_the_complete_previous_representation { read_previous_static_representation }
            }
        }
    }
}

#[cfg(test)]
mod metadata_directory_specs {
    use super::*;
    use crate::tests::support::{self, root::TempRoot};
    use lets_expect::*;
    use std::io::Read;

    #[derive(Clone, Copy)]
    enum Alias {
        Exact,
        Encoded,
        DifferentName,
    }
    async fn publication_identity(
        alias: Alias,
    ) -> Result<(String, Option<StatusCode>, usize), String> {
        let root = TempRoot::new("long_artifact_identity");
        let options = LeptosOptions::builder()
            .output_name("long_identity")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let segment = format!("P{}", "a".repeat(249));
        let first = format!("/{segment}");
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        publish(&options, Some(response), &first, "first-body".into())
            .await
            .map_err(|error| error.to_string())?;
        let read_path = match alias {
            Alias::Exact => root.join(format!("{segment}.html")),
            Alias::Encoded => static_path(&options, &format!("/%50{}", "a".repeat(249))).unwrap(),
            Alias::DifferentName => {
                let second = format!("/Q{}", "a".repeat(249));
                let response = ResponseOptions::default();
                response.set_status(StatusCode::ACCEPTED);
                publish(&options, Some(response), &second, "second-body".into())
                    .await
                    .map_err(|error| error.to_string())?;
                static_path(&options, &second).unwrap()
            }
        };
        let (mut file, parts) = read_page(&root, &read_path).map_err(|error| error.to_string())?;
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        let metadata_count = fs::read_dir(root.join(METADATA_DIRECTORY))
            .map_err(|error| error.to_string())?
            .count();
        Ok((body, parts.and_then(|p| p.status), metadata_count))
    }
    lets_expect! {
        expect(support::runtime::run(move || publication_identity(alias))) as the_long_artifact_identity {
            let alias = Alias::Exact;
            to reads_the_published_snapshot { equal(Ok(("first-body".into(), Some(StatusCode::CREATED), 1))) }
            when the_url_uses_percent_encoding { let alias = Alias::Encoded; to reads_the_same_snapshot { equal(Ok(("first-body".into(), Some(StatusCode::CREATED), 1))) } }
            when another_long_filename_is_published { let alias = Alias::DifferentName; to keeps_the_snapshots_distinct { equal(Ok(("second-body".into(), Some(StatusCode::ACCEPTED), 2))) } }
        }
    }
}

#[cfg(all(test, unix))]
mod publication_namespace_specs {
    use super::*;
    use crate::tests::support::{self, root::TempRoot};
    use lets_expect::*;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[derive(Clone, Copy)]
    enum Names {
        ShortCase,
        LongCase,
        #[cfg(all(test, target_os = "macos"))]
        Unicode,
        #[cfg(all(test, target_os = "macos"))]
        ShortThenLong,
        #[cfg(all(test, target_os = "macos"))]
        LongThenShort,
    }
    impl Names {
        fn pair(self) -> (String, String) {
            match self {
                Self::ShortCase => ("Page".into(), "page".into()),
                Self::LongCase => (
                    format!("P{}", "a".repeat(249)),
                    format!("p{}", "a".repeat(249)),
                ),
                #[cfg(all(test, target_os = "macos"))]
                Self::Unicode => ("é".repeat(125), "e\u{301}".repeat(125)),
                #[cfg(all(test, target_os = "macos"))]
                Self::ShortThenLong => ("é".repeat(110), "e\u{301}".repeat(110)),
                #[cfg(all(test, target_os = "macos"))]
                Self::LongThenShort => ("e\u{301}".repeat(110), "é".repeat(110)),
            }
        }
    }
    #[derive(Debug)]
    enum NativeIdentity {
        Alias,
        DistinctEntries,
    }
    fn same_entry(root: &Path, first: &str, second: &str) -> io::Result<NativeIdentity> {
        let probe = root.join("identity-probe");
        fs::create_dir(&probe)?;
        let first_path = probe.join(format!("{first}.html"));
        let second_path = probe.join(format!("{second}.html"));
        fs::write(&first_path, b"identity")?;
        let first = fs::symlink_metadata(&first_path)?;
        match fs::symlink_metadata(&second_path) {
            Ok(second) if first.dev() == second.dev() && first.ino() == second.ino() => {
                Ok(NativeIdentity::Alias)
            }
            Ok(_) => Err(io::Error::other("unexpected existing control entry")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::write(&second_path, b"second-identity")?;
                let second = fs::symlink_metadata(&second_path)?;
                if (first.dev(), first.ino()) == (second.dev(), second.ino())
                    || fs::read(&first_path)? != b"identity"
                    || fs::read(&second_path)? != b"second-identity"
                {
                    return Err(io::Error::other(
                        "filesystem did not preserve distinct control entries",
                    ));
                }
                Ok(NativeIdentity::DistinctEntries)
            }
            Err(error) => Err(error),
        }
    }
    fn snapshot(root: &Path, segment: &str) -> io::Result<(String, Option<StatusCode>)> {
        let (mut file, parts) = read_page(root, &root.join(format!("{segment}.html")))?;
        let mut body = String::new();
        file.read_to_string(&mut body)?;
        Ok((body, parts.and_then(|parts| parts.status)))
    }
    async fn publish(
        options: &LeptosOptions,
        segment: &str,
        first: bool,
    ) -> Result<(), StaticPolicyError> {
        let response = ResponseOptions::default();
        response.set_status(if first {
            StatusCode::CREATED
        } else {
            StatusCode::ACCEPTED
        });
        super::publication_fixture::publish(
            options,
            Some(response),
            &format!("/{segment}"),
            if first { "first-body" } else { "second-body" }.into(),
        )
        .await
    }
    #[derive(Debug)]
    struct Identity {
        identity: NativeIdentity,
        first: (String, Option<StatusCode>),
        second: (String, Option<StatusCode>),
    }
    impl Identity {
        fn check(&self) -> Result<(), String> {
            let old = ("first-body".into(), Some(StatusCode::CREATED));
            let new = ("second-body".into(), Some(StatusCode::ACCEPTED));
            let expected_first = match self.identity {
                NativeIdentity::Alias => &new,
                NativeIdentity::DistinctEntries => &old,
            };
            if &self.first == expected_first && self.second == new {
                Ok(())
            } else {
                Err(format!(
                    "filesystem identity={:?}, expected first={expected_first:?}, second={new:?}; observed {self:?}",
                    self.identity
                ))
            }
        }
    }
    async fn successive_publications(names: Names) -> Result<(), String> {
        let root = TempRoot::new("publication_namespace");
        let (first, second) = names.pair();
        let identity = same_entry(&root, &first, &second).map_err(|error| error.to_string())?;
        let options = LeptosOptions::builder()
            .output_name("publication_namespace")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        publish(&options, &first, true)
            .await
            .map_err(|error| error.to_string())?;
        publish(&options, &second, false)
            .await
            .map_err(|error| error.to_string())?;
        Identity {
            identity,
            first: snapshot(&root, &first).map_err(|error| error.to_string())?,
            second: snapshot(&root, &second).map_err(|error| error.to_string())?,
        }
        .check()
    }
    lets_expect! {
        expect(support::runtime::run(move || successive_publications(names))) as successive_static_publications {
            let names = Names::ShortCase;
            to preserves_the_filesystems_name_identity { equal(Ok(())) }
            when the_names_need_bounded_metadata {
                let names = Names::LongCase;
                to preserves_the_filesystems_name_identity { equal(Ok(())) }
            }
        }
    }
    #[cfg(all(test, target_os = "macos"))]
    lets_expect! {
        expect(support::runtime::run(move || successive_publications(names))) as unicode_static_publications {
            let names = Names::Unicode;
            to preserves_the_filesystems_normalization_identity { equal(Ok(())) }
            when the_second_spelling_is_longer {
                let names = Names::ShortThenLong;
                to reads_the_latest_snapshot_through_both_spellings { equal(Ok(())) }
            }
            when the_first_spelling_is_longer {
                let names = Names::LongThenShort;
                to reads_the_latest_snapshot_through_both_spellings { equal(Ok(())) }
            }
        }
    }

    async fn replace_symlink(
        hard_link: bool,
    ) -> Result<(bool, bool, String, (String, Option<StatusCode>)), String> {
        let root = TempRoot::new("static_symlink_replacement");
        let segment = format!("P{}", "a".repeat(249));
        let selected = root.join(format!("{segment}.html"));
        let target = root.join("target.html");
        fs::write(&target, "target-body").map_err(|error| error.to_string())?;
        symlink("target.html", &selected).map_err(|error| error.to_string())?;
        let sibling = root.join("other-link.html");
        if hard_link {
            fs::hard_link(&selected, &sibling).map_err(|error| error.to_string())?;
        }
        let options = LeptosOptions::builder()
            .output_name("symlink_replacement")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        publish(&options, &segment, false)
            .await
            .map_err(|error| error.to_string())?;
        let selected_is_file = fs::symlink_metadata(&selected)
            .map_err(|error| error.to_string())?
            .is_file();
        let sibling_preserved = !hard_link
            || (fs::symlink_metadata(&sibling)
                .map_err(|error| error.to_string())?
                .file_type()
                .is_symlink()
                && fs::read_to_string(&sibling).map_err(|error| error.to_string())?
                    == "target-body");
        Ok((
            selected_is_file,
            sibling_preserved,
            fs::read_to_string(target).map_err(|error| error.to_string())?,
            snapshot(&root, &segment).map_err(|error| error.to_string())?,
        ))
    }
    lets_expect! {
        expect(support::runtime::run(move || replace_symlink(hard_link))) as publishing_over_a_final_symlink {
            let hard_link = false;
            to replaces_the_entry_and_preserves_the_target { equal(Ok((true, true, "target-body".into(), ("second-body".into(), Some(StatusCode::ACCEPTED))))) }
            when another_entry_links_the_same_symlink_inode {
                let hard_link = true;
                to replaces_only_the_selected_entry { equal(Ok((true, true, "target-body".into(), ("second-body".into(), Some(StatusCode::ACCEPTED))))) }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod publication_process_specs {
    use super::*;
    use crate::tests::support::{self, root::TempRoot};
    use lets_expect::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        process::{Child, ChildStdin, Command, Stdio},
        sync::mpsc::{self, Receiver},
        time::Duration,
    };

    const CHILD_ROOT: &str = "LEPTOS_NTEX_PUBLICATION_ROOT";
    const CHILD_SEGMENT: &str = "LEPTOS_NTEX_PUBLICATION_SEGMENT";
    const CHILD_PAUSE: &str = "LEPTOS_NTEX_PUBLICATION_PAUSE";
    const EVENT: &str = "STATIC_PUBLICATION ";
    fn emit(event: &str) {
        let mut output = std::io::stdout().lock();
        writeln!(output, "{EVENT}{event}").unwrap();
        output.flush().unwrap();
    }
    fn child(root: String) -> io::Result<()> {
        let segment = std::env::var(CHILD_SEGMENT).unwrap();
        let paused = std::env::var_os(CHILD_PAUSE).is_some();
        let path = Path::new(&root).join(format!("{segment}.html"));
        let _registration = paused.then(|| {
            crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::MetadataCommitted,
                crate::checkpoint::Key::Path(path.clone()),
                crate::checkpoint::BlockingAction::Run(Box::new(|| {
                    emit("metadata");
                    let mut line = String::new();
                    let read = std::io::stdin().read_line(&mut line)?;
                    if read == 0 {
                        return Err(io::Error::other(
                            "parent ended before releasing publication",
                        ));
                    }
                    Ok(())
                })),
            )
        });
        let probe_root = root.clone();
        let _digest = (!paused).then(|| {
            crate::checkpoint::arm_blocking(
                crate::checkpoint::BlockingStep::DigestStarting,
                crate::checkpoint::Key::Path(path),
                crate::checkpoint::BlockingAction::Run(Box::new(move || {
                    let lock = fs::File::open(Path::new(&probe_root).join(PUBLICATION_LOCK))?;
                    let blocked = matches!(
                        fs4::FileExt::try_lock(&lock),
                        Err(fs4::TryLockError::WouldBlock)
                    );
                    drop(lock);
                    emit(if blocked {
                        "blocked=true"
                    } else {
                        "blocked=false"
                    });
                    Ok(())
                })),
            )
        });
        let options = LeptosOptions::builder()
            .output_name("publication_process")
            .site_root(root)
            .build();
        emit("ready");
        support::runtime::run(move || async move {
            let response = ResponseOptions::default();
            response.set_status(if paused {
                StatusCode::CREATED
            } else {
                StatusCode::ACCEPTED
            });
            publish(
                &options,
                Some(response),
                &format!("/{segment}"),
                if paused { "first-body" } else { "second-body" }.into(),
            )
            .await
        })
        .map_err(io::Error::other)?;
        emit("done");
        Ok(())
    }
    struct Worker {
        process: Child,
        input: ChildStdin,
        events: Receiver<String>,
        reader: Option<std::thread::JoinHandle<()>>,
    }
    impl Worker {
        fn start(root: &Path, segment: &str, paused: bool) -> Self {
            let name = std::thread::current().name().unwrap().to_owned();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", &name, "--nocapture"])
                .env(CHILD_ROOT, root)
                .env(CHILD_SEGMENT, segment)
                .env_remove(CHILD_PAUSE)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            if paused {
                command.env(CHILD_PAUSE, "1");
            }
            let mut process = command.spawn().unwrap();
            let input = process.stdin.take().unwrap();
            let output = process.stdout.take().unwrap();
            let (sender, events) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in BufReader::new(output).lines() {
                    let Ok(line) = line else { break };
                    if let Some(event) = line.strip_prefix(EVENT)
                        && sender.send(event.to_owned()).is_err()
                    {
                        break;
                    }
                }
            });
            Self {
                process,
                input,
                events,
                reader: Some(reader),
            }
        }
        fn next_event(&self) -> String {
            // This deadline only bounds a failed experiment. The lock result,
            // not elapsed time or missing output, proves exclusion.
            self.events
                .recv_timeout(Duration::from_secs(10))
                .expect("child exited or failed to reach the requested publication boundary")
        }
        fn event(&self, expected: &str) {
            assert_eq!(self.next_event(), expected);
        }
        fn release(&mut self) {
            writeln!(self.input, "continue").unwrap();
            self.input.flush().unwrap();
        }
        fn finish(&mut self) -> bool {
            self.event("done");
            self.process.wait().unwrap().success()
        }
    }
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }
    fn observation(long: bool, existing: bool, crash: bool) -> Result<(bool, bool, bool), String> {
        if let Ok(root) = std::env::var(CHILD_ROOT) {
            child(root).map_err(|error| error.to_string())?;
            return Ok((true, true, true));
        }
        let root = TempRoot::new("publication_process");
        let (first, second) = if long {
            (
                format!("P{}", "a".repeat(249)),
                format!("p{}", "a".repeat(249)),
            )
        } else {
            ("Page".into(), "page".into())
        };
        // The crash outcome isolates one exact artifact. Normal cases use
        // distinct scratch buckets to exercise the historical alias race.
        let second = if crash { first.clone() } else { second };
        if !crash {
            assert_ne!(
                lock_name(Path::new(&format!("{first}.html"))),
                lock_name(Path::new(&format!("{second}.html")))
            );
        }
        if existing {
            let options = LeptosOptions::builder()
                .output_name("publication_process")
                .site_root(root.to_string_lossy().into_owned())
                .build();
            let route = format!("/{first}");
            support::runtime::run(move || async move {
                publish(&options, None, &route, "old-body".into()).await
            })
            .map_err(|error| error.to_string())?;
        }
        let mut first_worker = Worker::start(&root, &first, true);
        first_worker.event("ready");
        first_worker.event("metadata");
        let lock =
            fs::File::open(root.join(PUBLICATION_LOCK)).map_err(|error| error.to_string())?;
        let excluded = matches!(
            fs4::FileExt::try_lock_shared(&lock),
            Err(fs4::TryLockError::WouldBlock)
        );
        // If a mutation incorrectly lets this probe acquire SH, release it
        // before proceeding so the assertion fails without creating a hang.
        drop(lock);
        let mut second_worker = Worker::start(&root, &second, false);
        second_worker.event("ready");
        let other_process_excluded = second_worker.next_event() == "blocked=true";
        let completed = if crash {
            first_worker
                .process
                .kill()
                .map_err(|error| error.to_string())?;
            let killed = !first_worker
                .process
                .wait()
                .map_err(|error| error.to_string())?
                .success();
            killed && second_worker.finish()
        } else {
            first_worker.release();
            first_worker.finish() && second_worker.finish()
        };
        let read = |segment: &str| -> io::Result<(String, Option<StatusCode>)> {
            let (mut file, parts) = read_page(&root, &root.join(format!("{segment}.html")))?;
            let mut body = String::new();
            file.read_to_string(&mut body)?;
            Ok((body, parts.and_then(|parts| parts.status)))
        };
        let second_pair = read(&second).map_err(|error| error.to_string())?;
        let first_pair = read(&first).map_err(|error| error.to_string())?;
        let first_metadata =
            fs::metadata(root.join(format!("{first}.html"))).map_err(|error| error.to_string())?;
        let second_metadata =
            fs::metadata(root.join(format!("{second}.html"))).map_err(|error| error.to_string())?;
        use std::os::unix::fs::MetadataExt;
        let equivalent = first_metadata.dev() == second_metadata.dev()
            && first_metadata.ino() == second_metadata.ino();
        let new = ("second-body".into(), Some(StatusCode::ACCEPTED));
        let expected_first = if equivalent {
            new.clone()
        } else {
            ("first-body".into(), Some(StatusCode::CREATED))
        };
        Ok((
            excluded && other_process_excluded,
            completed,
            first_pair == expected_first && second_pair == new,
        ))
    }
    lets_expect! {
        expect(observation(long, existing, crash)) as cooperating_static_publisher_processes {
            let long = false;
            let existing = false;
            let crash = false;
            to commits_complete_pairs_under_one_parent_lock { equal(Ok((true, true, true))) }
            when the_html_already_exists {
                let existing = true;
                to commits_complete_pairs_under_one_parent_lock { equal(Ok((true, true, true))) }
            }
            when the_first_process_exits_before_publishing_html {
                let crash = true;
                to releases_the_lock_and_allows_the_other_process_to_publish_a_complete_pair { equal(Ok((true, true, true))) }
            }
            when the_names_need_bounded_metadata {
                let long = true;
                to commits_complete_pairs_under_one_parent_lock { equal(Ok((true, true, true))) }
                when the_html_already_exists {
                    let existing = true;
                    to commits_complete_pairs_under_one_parent_lock { equal(Ok((true, true, true))) }
                }
            }
        }
    }

    /// The names in the site root other than lock files after a publisher is
    /// killed with its HTML staged and another process publishes the same
    /// page.
    fn entries_after_a_killed_publisher(long: bool, existing: bool) -> Result<Vec<String>, String> {
        if let Ok(root) = std::env::var(CHILD_ROOT) {
            child(root).map_err(|error| error.to_string())?;
            // A worker reports through its events; it has no listing to check.
            std::process::exit(0);
        }
        let root = TempRoot::new("publication_killed");
        let segment = if long {
            format!("P{}", "a".repeat(249))
        } else {
            "Page".to_owned()
        };
        if existing {
            let options = LeptosOptions::builder()
                .output_name("publication_killed")
                .site_root(root.to_string_lossy().into_owned())
                .build();
            let route = format!("/{segment}");
            support::runtime::run(move || async move {
                publish(&options, None, &route, "old-body".into()).await
            })
            .map_err(|error| error.to_string())?;
        }
        let mut killed = Worker::start(&root, &segment, true);
        killed.event("ready");
        // The paused publisher has staged its HTML and published its metadata.
        killed.event("metadata");
        let next = Worker::start(&root, &segment, false);
        next.event("ready");
        // Its digest checkpoint reports before it waits for the scratch lock.
        next.next_event();
        killed.process.kill().map_err(|error| error.to_string())?;
        killed.process.wait().map_err(|error| error.to_string())?;
        // A worker reports `done` only after its publication succeeded.
        if next.events.recv_timeout(Duration::from_secs(10)).as_deref() != Ok("done") {
            return Err("the next publication of the page failed".into());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&*root).map_err(|error| error.to_string())? {
            let name = entry.map_err(|error| error.to_string())?.file_name();
            let name = name.to_string_lossy().into_owned();
            if !name.ends_with(".lock") {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
    lets_expect! {
        expect(entries_after_a_killed_publisher(long, existing)) as a_publication_after_a_killed_publisher {
            let long = false;
            let existing = false;
            to leaves_only_the_pair_and_lock_files { equal(Ok(vec![".leptos-static-metadata".to_owned(), "Page.html".to_owned()])) }
            when the_html_already_exists {
                let existing = true;
                to leaves_only_the_pair_and_lock_files { equal(Ok(vec![".leptos-static-metadata".to_owned(), "Page.html".to_owned()])) }
            }
            when the_name_needs_bounded_metadata {
                let long = true;
                to leaves_only_the_pair_and_lock_files { equal(Ok(vec![".leptos-static-metadata".to_owned(), format!("P{}.html", "a".repeat(249))])) }
                when the_html_already_exists {
                    let existing = true;
                    to leaves_only_the_pair_and_lock_files { equal(Ok(vec![".leptos-static-metadata".to_owned(), format!("P{}.html", "a".repeat(249))])) }
                }
            }
        }
    }
}

#[cfg(test)]
mod waiter_registration_contract {
    use super::*;
    use futures::future::poll_fn;
    use leptos::prelude::{Suspend, on_cleanup};
    use lets_expect::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone, Copy)]
    enum Arrival {
        Before,
        After,
    }

    struct ResumeOnDrop(Option<std::sync::mpsc::Sender<()>>);

    impl ResumeOnDrop {
        fn release(&mut self) {
            if let Some(resume) = self.0.take() {
                let _ = resume.send(());
            }
        }
    }

    impl Drop for ResumeOnDrop {
        fn drop(&mut self) {
            self.release();
        }
    }

    struct WorkerGuard {
        cancel: Option<futures::channel::oneshot::Sender<()>>,
        resume: ResumeOnDrop,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WorkerGuard {
        /// Runs `task` on a runtime of its own, on a thread of its own, in
        /// which `panics` panics begin on that thread.
        fn spawn<F: Future<Output = bool> + 'static>(
            panics: usize,
            resume: Option<std::sync::mpsc::Sender<()>>,
            task: impl FnOnce() -> F + Send + 'static,
        ) -> (Self, futures::channel::oneshot::Receiver<bool>) {
            let (cancel, cancelled) = futures::channel::oneshot::channel();
            let (finished_tx, finished) = futures::channel::oneshot::channel();
            let worker_resume = ResumeOnDrop(resume.clone());
            let thread = std::thread::spawn(move || {
                // A worker panic must release a parent blocked in a controlled
                // subscription poll before the parent can join this thread.
                let _resume = worker_resume;
                let result = crate::tests::support::runtime::run_expecting_panics(
                    panics,
                    move || async move {
                        match futures::future::select(Box::pin(task()), cancelled).await {
                            futures::future::Either::Left((result, _)) => result,
                            futures::future::Either::Right(_) => false,
                        }
                    },
                );
                let _ = finished_tx.send(result);
            });
            (
                Self {
                    cancel: Some(cancel),
                    resume: ResumeOnDrop(resume),
                    thread: Some(thread),
                },
                finished,
            )
        }

        fn join(&mut self) {
            if let Some(thread) = self.thread.take() {
                thread
                    .join()
                    .expect("static generation worker must finish normally");
            }
        }
    }

    impl Drop for WorkerGuard {
        fn drop(&mut self) {
            // Release synchronous gates before cancellation and joining: the
            // worker cannot poll its cancellation while blocked at such a gate.
            self.resume.release();
            if let Some(cancel) = self.cancel.take() {
                let _ = cancel.send(());
            }
            if let Some(thread) = self.thread.take() {
                // During unwinding retain the original failure, but still join.
                let _ = thread.join();
            }
        }
    }

    async fn observe(arrival: Arrival) -> (bool, usize, bool) {
        crate::entry::process();
        let root = crate::tests::support::root::TempRoot::new("waiter_registration");
        let options = LeptosOptions::builder()
            .output_name("waiter_registration")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let runtime = Arc::new(StaticRuntime::default());
        let count = Arc::new(AtomicUsize::new(0));
        let (started_tx, started) = futures::channel::oneshot::channel();
        let (release, released) = futures::channel::oneshot::channel();
        let gates = Arc::new(Mutex::new(Some((started_tx, released))));
        let (cleaned_tx, cleaned) = futures::channel::oneshot::channel();
        let cleaned_tx = Arc::new(Mutex::new(Some(cleaned_tx)));
        let context = move || {
            if let Some(cleaned) = cleaned_tx.lock().unwrap().take() {
                on_cleanup(move || {
                    let _ = cleaned.send(());
                });
            }
        };
        let app = {
            let count = count.clone();
            move || {
                count.fetch_add(1, Ordering::SeqCst);
                let gate = gates.lock().unwrap().take();
                Suspend::new(async move {
                    if let Some((started, released)) = gate {
                        let _ = started.send(());
                        let _ = released.await;
                    }
                    "rendered successfully"
                })
            }
        };
        let mut first = Box::pin(runtime.render(
            Demand::Request,
            leptos_router::Method::Get,
            options.clone(),
            "/waiter".into(),
            app.clone(),
            crate::environment::AppContext::new(context.clone()),
            Vec::new(),
        ));
        match futures::future::select(first.as_mut(), started).await {
            futures::future::Either::Right((Ok(()), _)) => {}
            _ => panic!("first generation must wait for its release"),
        }
        let mut first = Some(first);
        let mut cleaned = Some(cleaned);
        if matches!(arrival, Arrival::After) {
            drop(first.take());
            cleaned.take().unwrap().await.unwrap();
        }
        let second_runtime = runtime.clone();
        let (mut worker, finished) = WorkerGuard::spawn(0, None, move || async move {
            second_runtime
                .render(
                    Demand::Request,
                    leptos_router::Method::Get,
                    options,
                    "/waiter".into(),
                    app,
                    crate::environment::AppContext::new(context),
                    Vec::new(),
                )
                .await
                .is_ok()
        });
        if matches!(arrival, Arrival::Before) {
            poll_fn(|cx| {
                let waiters = runtime
                    .snapshot()
                    .iter()
                    .map(|row| row.callers)
                    .sum::<usize>();
                if waiters == 2 {
                    std::task::Poll::Ready(())
                } else {
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                }
            })
            .await;
            drop(first.take());
            let _ = release.send(());
        } else {
            drop(first.take());
            if let Some(cleaned) = cleaned.take() {
                cleaned.await.unwrap();
            }
            drop(release);
        }
        let result = finished.await.unwrap();
        worker.join();
        let body = fs::read_to_string(root.join("waiter.html")).unwrap_or_default();
        (
            result,
            count.load(Ordering::SeqCst),
            body.contains("rendered successfully"),
        )
    }
    fn bounded(arrival: Arrival) -> (bool, usize, bool) {
        crate::tests::support::runtime::run(move || async move {
            ntex::time::timeout(ntex::time::Millis(5000), observe(arrival))
                .await
                .expect("registration scenario must progress")
        })
    }
    struct EndingStream {
        entered: Option<futures::channel::oneshot::Sender<()>>,
        resume: std::sync::mpsc::Receiver<()>,
    }
    impl futures::Stream for EndingStream {
        type Item = ();
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<()>> {
            if let Some(entered) = self.entered.take() {
                let _ = entered.send(());
            }
            self.resume
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("second worker must register before EOF");
            std::task::Poll::Ready(None)
        }
    }
    async fn arrive_during_eof() -> (bool, usize) {
        use leptos::prelude::*;
        use leptos_router::{
            SsrMode,
            components::{Route, Router, Routes},
            path,
            static_routes::StaticRoute,
        };
        let root = crate::tests::support::root::TempRoot::new("subscription_completion");
        let options = LeptosOptions::builder()
            .output_name("subscription_completion")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let (entered_tx, entered) = futures::channel::oneshot::channel();
        let (resume, resume_rx) = std::sync::mpsc::channel();
        let controls = Arc::new(Mutex::new(Some((entered_tx, resume_rx))));
        let count = Arc::new(AtomicUsize::new(0));
        let app = {
            let count = count.clone();
            move || {
                let controls = controls.clone();
                let count = count.clone();
                view! { <Router><Routes fallback=|| "missing">
                    <Route path=path!("/eof") ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| {
                        let (entered,resume) = controls.lock().unwrap().take().unwrap();
                        EndingStream { entered:Some(entered),resume }
                    })) view=move || { count.fetch_add(1,Ordering::SeqCst); "rendered successfully" }/>
                </Routes></Router> }
            }
        };
        let routes = crate::generate_route_list(app.clone());
        count.store(0, Ordering::SeqCst);
        let runtime = routes[0].runtime.clone();
        let regenerate = routes[0].regenerate.clone();
        let second_runtime = runtime.clone();
        let second_options = options.clone();
        let second_app = app.clone();
        let second_regenerate = regenerate.clone();
        let (mut worker, finished) =
            WorkerGuard::spawn(0, Some(resume.clone()), move || async move {
                entered.await.expect("subscription must reach EOF poll");
                let mut future = Box::pin(second_runtime.render(
                    Demand::Request,
                    leptos_router::Method::Get,
                    second_options,
                    "/eof".into(),
                    second_app,
                    crate::environment::AppContext::new(|| {}),
                    second_regenerate,
                ));
                let mut resume = ResumeOnDrop(Some(resume));
                poll_fn(|cx| {
                    let result = future.as_mut().poll(cx);
                    let registered = second_runtime.snapshot().iter().any(|row| row.callers > 0);
                    if registered {
                        resume.release();
                    }
                    result
                })
                .await
                .is_ok()
            });
        assert!(
            runtime
                .render(
                    Demand::Request,
                    leptos_router::Method::Get,
                    options,
                    "/eof".into(),
                    app,
                    crate::environment::AppContext::new(|| {}),
                    regenerate
                )
                .await
                .is_ok(),
            "first render completes"
        );
        let result = finished.await.unwrap();
        worker.join();
        (result, count.load(Ordering::SeqCst))
    }

    #[derive(Clone)]
    struct PanickingCapture(Arc<CaptureDrop>);

    impl PanickingCapture {
        fn touch(&self) {
            let _ = &self.0;
        }
    }

    struct CaptureDrop {
        entered: Mutex<Option<futures::channel::oneshot::Sender<()>>>,
        resume: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Drop for CaptureDrop {
        fn drop(&mut self) {
            if let Some(entered) = self.entered.get_mut().unwrap().take() {
                let _ = entered.send(());
            }
            self.resume
                .get_mut()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("parent must release the unused capture");
            panic!("one user capture destructor panic");
        }
    }

    async fn cancel_during_capture_drop() -> (bool, bool) {
        use futures::FutureExt;
        crate::entry::process();
        let root = crate::tests::support::root::TempRoot::new("unused_static_template");
        let options = LeptosOptions::builder()
            .output_name("unused_static_template")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let runtime = Arc::new(StaticRuntime::default());
        let (started_tx, started) = futures::channel::oneshot::channel();
        let (release, released) = futures::channel::oneshot::channel();
        let gate = Arc::new(Mutex::new(Some((started_tx, released))));
        let app = move || {
            let (started, released) = gate.lock().unwrap().take().unwrap();
            Suspend::new(async move {
                let _ = started.send(());
                let _ = released.await;
                "rendered successfully"
            })
        };
        let (cleaned_tx, mut cleaned) = futures::channel::oneshot::channel();
        let cleanup = Arc::new(Mutex::new(Some(cleaned_tx)));
        let context = move || {
            if let Some(cleaned) = cleanup.lock().unwrap().take() {
                on_cleanup(move || {
                    let _ = cleaned.send(());
                });
            }
        };
        let mut first = Box::pin(runtime.render(
            Demand::Request,
            leptos_router::Method::Get,
            options.clone(),
            "/capture".into(),
            app,
            crate::environment::AppContext::new(context),
            Vec::new(),
        ));
        match futures::future::select(first.as_mut(), started).await {
            futures::future::Either::Right((Ok(()), _)) => {}
            _ => panic!("first generation must remain suspended"),
        }
        let (entered_tx, entered) = futures::channel::oneshot::channel();
        let (resume, resume_rx) = std::sync::mpsc::channel();
        let capture = PanickingCapture(Arc::new(CaptureDrop {
            entered: Mutex::new(Some(entered_tx)),
            resume: Mutex::new(resume_rx),
        }));
        let second_runtime = runtime.clone();
        let (mut worker, finished) = WorkerGuard::spawn(1, Some(resume), move || async move {
            let app = move || {
                capture.touch();
                "unused template"
            };
            std::panic::AssertUnwindSafe(second_runtime.render(
                Demand::Request,
                leptos_router::Method::Get,
                options,
                "/capture".into(),
                app,
                crate::environment::AppContext::new(|| {}),
                Vec::new(),
            ))
            .catch_unwind()
            .await
            .is_err()
        });
        entered
            .await
            .expect("joined unused template reaches capture Drop");
        drop(first);
        // The first caller leaves at once; the joined caller, whose unused
        // capture is being destroyed, stays admitted.
        let waiting = runtime
            .snapshot()
            .iter()
            .map(|row| row.callers)
            .sum::<usize>();
        assert_eq!(waiting, 1, "the joined caller waits when the first leaves");
        // One scheduler turn lets the generation task see that a caller
        // still waits before the capture unwinds.
        let mut turned = false;
        poll_fn(|cx| {
            if std::mem::replace(&mut turned, true) {
                std::task::Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        })
        .await;
        worker.resume.release();
        let caught_panic = finished
            .await
            .expect("worker catches the single user panic");
        worker.join();
        let cleanup = ntex::time::timeout(ntex::time::Millis(250), &mut cleaned).await;
        let needs_release = cleanup.is_err();
        let cleaned_before_release = matches!(cleanup, Ok(Ok(())));
        // Even the broken candidate must release the pending render for teardown.
        let _ = release.send(());
        if needs_release {
            ntex::time::timeout(ntex::time::Millis(1000), cleaned)
                .await
                .expect("released fixture generation cleans up")
                .expect("cleanup sends its signal");
        }
        (caught_panic, cleaned_before_release)
    }

    fn bounded_capture_drop() -> (bool, bool) {
        crate::tests::support::runtime::run(|| async {
            ntex::time::timeout(ntex::time::Millis(5000), cancel_during_capture_drop())
                .await
                .expect("capture cancellation scenario must progress")
        })
    }

    /// The render slots of the work a caller arrives at.
    #[derive(Clone, Copy)]
    enum RenderSlots {
        Unlimited,
        One,
    }

    /// A route without regeneration: the only caller of a suspended render
    /// leaves, and a second caller, on another worker, arrives while the
    /// destructor of the abandoned render still runs. Observes how the second
    /// caller is answered and how often its own callbacks rendered.
    async fn arrive_during_abandonment(
        slots: RenderSlots,
    ) -> (Result<&'static str, String>, usize) {
        crate::entry::process();
        let root = crate::tests::support::root::TempRoot::new("abandoned_render_arrival");
        let options = LeptosOptions::builder()
            .output_name("abandoned_render_arrival")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let runtime = Arc::new(StaticRuntime::default());
        let _policy = match slots {
            RenderSlots::Unlimited => None,
            RenderSlots::One => {
                let policy = StaticRoutePolicy::open(
                    &*root,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new().with_renders(1),
                )
                .await
                .unwrap();
                policy.bind([&runtime]).unwrap();
                Some(policy)
            }
        };
        let (started_tx, started) = futures::channel::oneshot::channel();
        let (_release, released) = futures::channel::oneshot::channel::<()>();
        let gate = Arc::new(Mutex::new(Some((started_tx, released))));
        let first_app = move || {
            let gate = gate.lock().unwrap().take();
            Suspend::new(async move {
                if let Some((started, released)) = gate {
                    let _ = started.send(());
                    let _ = released.await;
                }
                "first caller"
            })
        };
        let (entered_tx, entered) = futures::channel::oneshot::channel();
        let (resume, resume_rx) = std::sync::mpsc::channel();
        let cleanup = Arc::new(Mutex::new(Some((entered_tx, resume_rx))));
        let first_context = move || {
            if let Some((entered, resume)) = cleanup.lock().unwrap().take() {
                let resume = Mutex::new(resume);
                on_cleanup(move || {
                    let _ = entered.send(());
                    let resume = resume.lock().unwrap();
                    let _ = resume.recv_timeout(std::time::Duration::from_secs(5));
                });
            }
        };
        let mut first = Box::pin(runtime.render(
            Demand::Request,
            leptos_router::Method::Get,
            options.clone(),
            "/abandoned".into(),
            first_app,
            crate::environment::AppContext::new(first_context),
            Vec::new(),
        ));
        match futures::future::select(first.as_mut(), started).await {
            futures::future::Either::Right((Ok(()), _)) => {}
            _ => panic!("first generation must wait for its release"),
        }
        let abandoned = runtime.snapshot().first().map(|row| row.work).unwrap();
        let rendered = Arc::new(AtomicUsize::new(0));
        let answer = Arc::new(Mutex::new(None));
        let second_runtime = runtime.clone();
        let second_rendered = rendered.clone();
        let second_answer = answer.clone();
        let (mut worker, finished) =
            WorkerGuard::spawn(0, Some(resume.clone()), move || async move {
                entered
                    .await
                    .expect("the abandoned render reaches its destructor");
                let app = move || {
                    second_rendered.fetch_add(1, Ordering::SeqCst);
                    "second caller"
                };
                let mut future = Box::pin(second_runtime.render(
                    Demand::Request,
                    leptos_router::Method::Get,
                    options,
                    "/abandoned".into(),
                    app,
                    crate::environment::AppContext::new(|| {}),
                    Vec::new(),
                ));
                // The destructor resumes once this caller is answered or has
                // joined the work of the abandoned render.
                let mut resume = ResumeOnDrop(Some(resume));
                let result = poll_fn(|cx| {
                    let result = future.as_mut().poll(cx);
                    let joined = second_runtime
                        .snapshot()
                        .iter()
                        .any(|row| row.work == abandoned && row.callers > 0);
                    if result.is_ready() || joined {
                        resume.release();
                    }
                    result
                })
                .await;
                let published = matches!(result, Ok(StaticOutcome::Published));
                *second_answer.lock().unwrap() = Some(match result {
                    Ok(StaticOutcome::Published) => Ok("published"),
                    Ok(StaticOutcome::Inline { .. }) => Ok("inline"),
                    Err(error) => Err(error.to_string()),
                });
                published
            });
        drop(first);
        let _ = finished.await.unwrap();
        worker.join();
        let answer = answer.lock().unwrap().take().unwrap();
        (answer, rendered.load(Ordering::SeqCst))
    }

    fn bounded_abandonment(slots: RenderSlots) -> (Result<&'static str, String>, usize) {
        crate::tests::support::runtime::run(move || async move {
            ntex::time::timeout(ntex::time::Millis(5000), arrive_during_abandonment(slots))
                .await
                .expect("arrival during abandonment must progress")
        })
    }

    fn bounded_eof() -> (bool, usize) {
        crate::tests::support::runtime::run(|| async {
            ntex::time::timeout(ntex::time::Millis(5000), arrive_during_eof())
                .await
                .expect("subscription completion must progress")
        })
    }

    lets_expect! {
        expect(bounded_capture_drop()) as an_unused_template_of_a_joined_caller {
            when its_capture_panics_during_drop {
                to cancels_the_last_waiter_and_cleans_the_generation { equal((true, true)) }
            }
        }
        expect(bounded_eof()) as static_subscription_completion {
            when a_request_arrives_during_eof {
                to completes_the_registered_generation { equal((true, 2usize)) }
            }
        }
        expect(bounded_abandonment(slots)) as a_caller_arriving_while_an_abandoned_render_is_destroyed {
            let slots = RenderSlots::Unlimited;
            to is_rendered_with_its_own_callbacks { equal((Ok("published"), 1)) }
            when the_policy_allows_one_render {
                let slots = RenderSlots::One;
                to is_rendered_with_its_own_callbacks { equal((Ok("published"), 1)) }
            }
        }
        expect(bounded(arrival)) as registration_of_static_waiter {
            let arrival = Arrival::Before;
            to serves_the_remaining_waiter { equal((true, 1usize, true)) }
            when abandoned_task_has_finished {
                let arrival = Arrival::After;
                to starts_a_fresh_generation { equal((true, 2usize, true)) }
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "static_routes/work_specs.rs"]
mod work_specs;

#[cfg(all(test, unix))]
#[path = "static_routes/work_owner_specs.rs"]
mod work_owner_specs;

#[cfg(all(test, unix))]
#[path = "static_routes/report_specs.rs"]
mod report_specs;

#[cfg(test)]
mod case_rule_specs;
#[cfg(all(test, unix))]
mod entry_identity_specs;
#[cfg(test)]
mod record_specs;
#[cfg(all(test, unix))]
mod stamp_specs;
#[cfg(test)]
mod stored_specs;
#[cfg(test)]
mod verified_snapshot_specs;
#[cfg(all(test, unix))]
mod work_key_specs;
