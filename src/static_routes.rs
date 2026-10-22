//! Static (SSG) route generation and the internal catch-all route used by
//! [`LeptosRoutes`](crate::LeptosRoutes).
//!
//! Hosts [`StaticRouteGenerator`] (which writes every
//! [`SsrMode::Static`](leptos_router::SsrMode) route to disk), the
//! durable response snapshots, regeneration coordination and capability-scoped
//! filesystem operations.

mod generation;
mod policy;
mod scratch;
mod storage;
mod work;

use generation::Generation;
use work::{Admission, Demand, Entry, NotAdmitted, Report, WhileOpen};

use policy::{Permit, PolicyState};
pub use policy::{
    StaticPolicyError, StaticRoutePolicy, StaticStorageError, StaticStorageLimits, StaticWorkLimits,
};

use futures::StreamExt;
use futures::future::LocalBoxFuture;
use leptos::{IntoView, config::LeptosOptions, reactive::owner::Owner};
use leptos_meta::ServerMetaContext;
use leptos_router::{RouteList, static_routes::RegenerationFn};
use ntex::http::{StatusCode, header};
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use or_poisoned::OrPoisoned;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::entry::{Refusal, Reply};
use crate::owner::{Life, Stopped};
use crate::path::{ArtifactPath, RoutePath};
use crate::render::{async_stream_builder, provide_contexts};
use crate::request::Request;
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
    /// The diagnostic lines this runtime has emitted, in order, as
    /// [`StaticRuntime::emit`] writes them.
    #[cfg(test)]
    reports: Mutex<Vec<String>>,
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

    /// The diagnostic lines this runtime has emitted, in order.
    #[cfg(test)]
    pub(super) fn reports(&self) -> Vec<String> {
        self.reports.lock().or_poisoned().clone()
    }
}

/// The result of one completed static render.
#[derive(Clone)]
enum StaticOutcome {
    /// The representation was published to disk and is served from there.
    Published,
    /// An error response is returned as rendered and never published.
    Inline(RenderedError),
}

/// A page whose render set an error status, `4xx` or `5xx`, through
/// `ResponseOptions`: its HTML, that status, and the other fields that the
/// render set. Built only where a render is found to be an error render.
#[derive(Clone)]
pub(crate) struct RenderedError {
    html: String,
    status: StatusCode,
    /// What the render set through `ResponseOptions`, without the status.
    parts: ResponseParts,
}

impl RenderedError {
    /// The error render of `html` with `status`, the status that `parts`
    /// held, and `parts`.
    fn new(html: String, status: StatusCode, mut parts: ResponseParts) -> Self {
        parts.status = None;
        Self {
            html,
            status,
            parts,
        }
    }

    /// The response of the page, with `status` and `Content-Type:
    /// text/html`, and what the render set besides the status.
    pub(crate) fn into_response(self) -> (HttpResponse, ResponseParts) {
        (
            HttpResponse::build(self.status)
                .content_type("text/html")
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
    /// Why the generation stopped, when application code stopped it: the
    /// handler of a cache miss answers such a failure with
    /// [`Refusal::ApplicationPanic`](crate::entry::Refusal::ApplicationPanic).
    stopped: Option<Stopped>,
}

impl Failure {
    /// The failure of a generation that `cause` stopped, with `error`.
    fn stopped(error: StaticPolicyError, cause: Stopped) -> Self {
        Self {
            error,
            stopped: Some(cause),
        }
    }
}

impl<E: Into<StaticPolicyError>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self {
            error: error.into(),
            stopped: None,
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
        StaticPolicyError::Render(format!("{cause} while rendering {}", route.as_str())),
        cause,
    )
}

/// The error of the static generation of `path` by `try_generate` when the
/// branch of the life of its calls into the application in which that
/// generation started stopped before that generation returned to it.
fn generation_stopped(path: &str, cause: Stopped) -> StaticPolicyError {
    StaticPolicyError::Render(format!(
        "try_generate did not wait for the generation of {path}: {cause} in a reactive scope of its calls into the application"
    ))
}

/// The error of each path of a static route whose paths `try_generate` did
/// not resolve because the life of its calls into the application stopped
/// in its call of the `additional_context` callback, or the branch of that
/// life for the route stopped.
fn paths_stopped(cause: Stopped) -> StaticPolicyError {
    StaticPolicyError::Render(format!(
        "the paths of the route were not resolved: {cause} in a reactive scope of the calls of try_generate into the application"
    ))
}

// A render request is distinct from the subscription that may trigger later
// generations. Its factory can move to the worker that owns that subscription;
// the future it creates is polled locally in the life of its render. The
// factory is given the request scope that owns the generation, and the
// request of the render is registered there.
struct RenderTemplate {
    options: LeptosOptions,
    artifact: ArtifactPath,
    render: Box<
        dyn Fn(crate::request::ScopeId) -> futures::future::LocalBoxFuture<'static, RenderedRoute>
            + Send,
    >,
}

// Generation work is keyed by the replaceable publication directory entry,
// never by a symlink target: publication replaces the final entry in its
// physical parent. An existing entry is identified by its stored spelling as
// listed by its parent directory, which the native lookup of the requested
// spelling selects through the entry inode. A missing entry keeps the
// requested spelling. Where the parent demonstrably folds ASCII case, both
// spellings fold so that aliases of one future or replaced entry agree.
// Key lookup is best-effort: filesystem errors here must not prevent the
// renderer from producing an inline error response.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StaticWorkKey {
    entry: PathBuf,
    // The spelling this work publishes under when it differs from the
    // stored spelling after folding: a filesystem may adopt it on replacement.
    published: Option<PathBuf>,
}

impl StaticWorkKey {
    fn keys(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.entry).chain(self.published.as_ref())
    }
}

fn static_work_key(path: &Path) -> StaticWorkKey {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let (Some(name), Some(parent)) = (absolute.file_name(), absolute.parent()) else {
        return StaticWorkKey {
            entry: absolute,
            published: None,
        };
    };
    let namespace = static_namespace(parent);
    let rule = ascii_case_rule(&namespace);
    let stored = stored_entry_name(&namespace, name, rule).unwrap_or_else(|| name.to_os_string());
    let entry = namespace.join(rule.fold(&stored));
    let published = namespace.join(rule.fold(name));
    StaticWorkKey {
        published: (published != entry).then_some(published),
        entry,
    }
}

// A missing suffix must stay anchored to the same absolute parent before and
// after publication creates it.
fn static_namespace(parent: &Path) -> PathBuf {
    // Every failure, not only NotFound, walks back: an inaccessible suffix must
    // still anchor to its existing ancestor.
    let (mut namespace, suffix) =
        crate::fs_boundary::canonicalize_existing_prefix(parent, |_| true)
            .unwrap_or_else(|_| (parent.to_path_buf(), Vec::new()));
    for component in suffix {
        if component == ".." {
            namespace.pop();
        } else if component != "." {
            namespace.push(component);
        }
        // ParentDir can expose an existing alias followed by more missing
        // components. Resolve each exposed prefix before extending it.
        if let Ok(canonical) = namespace.canonicalize() {
            namespace = canonical;
        }
    }
    namespace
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
            CaseRule::Folds => map_ascii_case(name, |byte| byte.to_ascii_lowercase()),
            CaseRule::Distinct | CaseRule::Unknown => name.to_os_string(),
        }
    }
}

fn map_ascii_case(name: &std::ffi::OsStr, map: impl Fn(u8) -> u8) -> std::ffi::OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        std::ffi::OsString::from_vec(name.as_bytes().iter().copied().map(map).collect())
    }
    #[cfg(not(unix))]
    {
        match name.to_str() {
            Some(name) => name
                .chars()
                .map(|char| {
                    u8::try_from(char)
                        .ok()
                        .filter(u8::is_ascii)
                        .map_or(char, |byte| char::from(map(byte)))
                })
                .collect::<String>()
                .into(),
            None => name.to_os_string(),
        }
    }
}

fn has_ascii_letter(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().iter().any(u8::is_ascii_alphabetic)
}

fn swap_ascii_case(name: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    has_ascii_letter(name).then(|| {
        map_ascii_case(name, |byte| {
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

#[cfg(unix)]
type EntryIdentity = (u64, u64);
#[cfg(not(unix))]
type EntryIdentity = (
    fs::FileType,
    u64,
    Option<std::time::SystemTime>,
    Option<std::time::SystemTime>,
);

fn entry_identity(metadata: &fs::Metadata) -> EntryIdentity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    }
    #[cfg(not(unix))]
    {
        (
            metadata.file_type(),
            metadata.len(),
            metadata.modified().ok(),
            metadata.created().ok(),
        )
    }
}

// Hard links share one identity while they remain separate entries.
fn is_single_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.is_dir() || metadata.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        metadata.is_dir()
    }
}

fn ascii_case_rule(namespace: &Path) -> CaseRule {
    let mut dir = namespace.to_path_buf();
    #[cfg(unix)]
    let mut device = None;
    loop {
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    // A mounted root follows the rule of its own volume, not
                    // of the directory that holds its name.
                    if device.is_some_and(|device| device != metadata.dev()) {
                        return CaseRule::Unknown;
                    }
                    device = Some(metadata.dev());
                }
                match observe_case_rule(&dir) {
                    CaseRule::Unknown => {}
                    rule => return rule,
                }
            }
            Ok(_) => return CaseRule::Unknown,
            Err(_) => {}
        }
        if !dir.pop() {
            return CaseRule::Unknown;
        }
    }
}

fn observe_case_rule(dir: &Path) -> CaseRule {
    let Ok(entries) = fs::read_dir(dir) else {
        return CaseRule::Unknown;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_transient_publication_name(&name) {
            continue;
        }
        let Some(swapped) = swap_ascii_case(&name) else {
            continue;
        };
        let Ok(original) = fs::symlink_metadata(dir.join(&name)) else {
            continue;
        };
        if !is_single_entry(&original) {
            continue;
        }
        let identity = entry_identity(&original);
        let swapped = fs::symlink_metadata(dir.join(swapped));
        // The entry must outlive both lookups: a removal in between would
        // make a missing swapped name look like a case-distinct namespace.
        let Ok(retained) = fs::symlink_metadata(dir.join(&name)) else {
            continue;
        };
        if entry_identity(&retained) != identity {
            continue;
        }
        match swapped {
            Ok(alias) if entry_identity(&alias) == identity => return CaseRule::Folds,
            Ok(_) => return CaseRule::Distinct,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return CaseRule::Distinct,
            Err(_) => continue,
        }
    }
    CaseRule::Unknown
}

// The stored spelling of an existing entry, without following a symlink.
// `None` means the entry is missing or its spelling cannot be observed.
#[cfg(unix)]
fn stored_entry_name(
    dir: &Path,
    name: &std::ffi::OsStr,
    rule: CaseRule,
) -> Option<std::ffi::OsString> {
    use std::os::unix::fs::{DirEntryExt, MetadataExt};
    // A concurrent replacement between the lookup and the listing yields a
    // new identity; the second attempt observes the replaced entry.
    for _ in 0..2 {
        let metadata = fs::symlink_metadata(dir.join(name)).ok()?;
        let identity = entry_identity(&metadata);
        let mut candidates = fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|entry| {
                entry.ino() == metadata.ino()
                    && fs::symlink_metadata(entry.path())
                        .is_ok_and(|listed| entry_identity(&listed) == identity)
            })
            .map(|entry| entry.file_name())
            .collect::<Vec<_>>();
        match candidates.len() {
            0 => continue,
            1 => return candidates.pop(),
            _ => {}
        }
        // Hard links: the requested spelling selects one of the entries.
        if let Some(exact) = candidates.iter().find(|candidate| *candidate == name) {
            return Some(exact.clone());
        }
        let folded = rule.fold(name);
        let mut matching = candidates
            .iter()
            .filter(|candidate| rule.fold(candidate) == folded);
        return match (matching.next(), matching.next()) {
            (Some(candidate), None) => Some(candidate.clone()),
            _ => Some(name.to_os_string()),
        };
    }
    Some(name.to_os_string())
}

#[cfg(not(unix))]
fn stored_entry_name(
    dir: &Path,
    name: &std::ffi::OsStr,
    _rule: CaseRule,
) -> Option<std::ffi::OsString> {
    let metadata = fs::symlink_metadata(dir.join(name)).ok()?;
    if metadata.is_symlink() {
        return Some(name.to_os_string());
    }
    Some(
        dir.join(name)
            .canonicalize()
            .ok()
            .and_then(|canonical| canonical.file_name().map(std::ffi::OsStr::to_os_string))
            .unwrap_or_else(|| name.to_os_string()),
    )
}

impl StaticRuntime {
    async fn render<IV: IntoView + 'static>(
        self: &Arc<Self>,
        demand: Demand,
        options: LeptosOptions,
        artifact: ArtifactPath,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: impl Fn() + Clone + Send + 'static,
        regenerate: Vec<RegenerationFn>,
    ) -> StaticResult {
        let path: Arc<str> = artifact.route().as_str().into();
        let policy = self
            .policy
            .lock()
            .or_poisoned()
            .start(Path::new(&*options.site_root));
        let key = Path::new(&*options.site_root).join(artifact.file().as_path());
        let key = match blocking("static work key lookup", move || static_work_key(&key)).await {
            Ok(key) => key,
            Err(error) => return Err(self.not_admitted(&path, NotAdmitted::Fault(error)).into()),
        };
        let route = artifact.route().clone();
        let callbacks = RenderTemplate {
            options,
            artifact,
            render: Box::new(move |owner| {
                Box::pin(StaticRouteGenerator::render_route(
                    route.clone(),
                    owner,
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
            owner: crate::request::executor_scope(),
            callbacks,
        };
        // Callbacks a work does not use are destroyed here, after `admit`
        // returns and outside the locks of the work.
        match self.admit(entry) {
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
                let task = WhileOpen::new(seat, |seat| {
                    let started_in = Life::current();
                    async move {
                        let _started_in = started_in;
                        Generation::new(seat, policy, regenerate, callbacks)
                            .run()
                            .await
                    }
                });
                // `crate::owner::spawn` says what becomes of a task that it
                // refuses.
                let _refused = crate::owner::spawn(Box::pin(task), None);
                caller.await
            }
            Admission::Joined { caller, unused } => {
                drop(unused);
                caller.await
            }
            Admission::Refused { refusal, unused } => {
                drop(unused);
                Err(self.not_admitted(&path, refusal).into())
            }
            Admission::Unowned { error, unused } => {
                drop(unused);
                Err(self.not_admitted(&path, NotAdmitted::NoScope(error)).into())
            }
        }
    }
}

/// Allows generating prerendered static HTML for every [`SsrMode::Static`](leptos_router::SsrMode)
/// route in the application.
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
/// do not survive process exit. A pre-build process, like a serving one, needs
/// an active request scope from [`RequestRuntime`](crate::RequestRuntime) or
/// [`RequestScope`](crate::RequestScope); the errors of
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
    /// Number of initial paths whose render completed successfully.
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
    /// Number of paths completed before or alongside the failures.
    pub fn completed(&self) -> usize {
        self.completed
    }
    /// Typed failures, each a path paired with its [`StaticPolicyError`]. The
    /// path is a resolved static path or, for a static route whose paths were
    /// not resolved, each path of the route as
    /// [`NtexRouteListing::path`](crate::NtexRouteListing::path) gives it.
    pub fn failures(&self) -> &[(String, StaticPolicyError)] {
        &self.failures
    }
}
impl std::fmt::Display for StaticGenerationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} static generation failures after {} completed paths",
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
    /// owns; the synthetic request of the render is registered in `owner`.
    pub(crate) async fn render_route<IV: IntoView + 'static>(
        route: RoutePath,
        owner: crate::request::ScopeId,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: impl Fn() + Clone + Send + 'static,
    ) -> RenderedRoute {
        let (meta_context, meta_output) = ServerMetaContext::new();
        let mock_req = crate::synthetic::static_render_request(&route)
            .map_err(|refusal| StaticPolicyError::Render(refusal.to_string()))?;
        // The synthetic request is registered in the scope that owns the
        // generation, not in a scope opened after it, so closing such a scope
        // does not close the request while the generation renders.
        let request = Request::try_new_in(owner, &mock_req)
            .map_err(|error| StaticPolicyError::Render(error.to_string()))?;
        drop(mock_req);
        let additional_context = {
            let add_context = additional_context.clone();
            move || {
                let res_options = ResponseOptions::default();
                provide_contexts(request.clone(), &meta_context, &res_options);
                add_context();
            }
        };

        let (life, stream) = Life::rendering(
            app_fn.clone(),
            additional_context,
            async_stream_builder,
            false,
        );
        let shared = life
            .shared_context()
            .expect("build_response creates its root Owner with a shared context");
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
        Self::with_runtime(routes, app_fn, additional_context, StaticRuntime::shared())
    }

    pub(crate) fn with_runtime<IV: IntoView + 'static>(
        routes: &RouteList,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
        additional_context: impl Fn() + Clone + Send + 'static,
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
                    let managed = runtime
                        .policy
                        .lock()
                        .or_poisoned()
                        .start(Path::new(&*options.site_root))
                        .is_some();
                    Box::pin(async move {
                        let life = Life::over(owner);
                        // The life is new, so it runs the callback. When the
                        // callback panics, no route resolves its paths.
                        let context = life.enter(additional_context.clone());
                        let mut initial = Vec::new();
                        let mut report = StaticGenerationReport::default();
                        let mut failures = Vec::new();
                        for route in routes.into_inner() {
                            if route.static_route().is_none() {
                                continue;
                            }
                            let regenerate = route.regenerate().to_vec();
                            let template = route.path().to_vec();
                            // The paths of the route are resolved, and its
                            // pages started, in a branch of the life, which a
                            // panic there stops alone.
                            let route_life = life.branch();
                            let resolved = match context {
                                Ok(()) => route_life.work(route.into_static_paths()).await,
                                Err(cause) => Err(cause),
                            };
                            let paths = match resolved {
                                Ok(Some(paths)) => paths,
                                Ok(None) => continue,
                                Err(cause) => {
                                    let error = paths_stopped(cause);
                                    failures.extend(
                                        crate::routes::listing_paths(template)
                                            .into_iter()
                                            .map(|path| (path, error.clone())),
                                    );
                                    continue;
                                }
                            };
                            for path in paths {
                                let path = path.to_string();
                                let render = match ArtifactPath::parse(&path) {
                                    Ok(artifact) => {
                                        // Its generation starts in the branch.
                                        let render = route_life.work(runtime.render(
                                            Demand::Startup,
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
                                    Err(_) => futures::future::Either::Right(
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

    /// Binds this generator to a shared policy before its runtime starts.
    pub fn with_static_policy(self, policy: StaticRoutePolicy) -> Result<Self, StaticPolicyError> {
        policy.bind(&self.1)?;
        Ok(self)
    }

    /// Renders the static paths that the prerendered parameters of each static
    /// route resolve to into the site root and returns typed partial failures.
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
    /// Each path is rendered in the request scope active on this thread, as a
    /// served request is: run the generation on a System built with
    /// [`RequestRuntime`](crate::RequestRuntime), or open a
    /// [`RequestScope`](crate::RequestScope) on this thread before calling this
    /// method, in a serving process and in a separate pre-build process alike.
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
    /// its [`failures`](StaticGenerationError::failures) lists them. Without an
    /// active request scope on this thread, a path whose page has no generation
    /// open is listed and not published, and the missing scope is also reported
    /// on stderr, at most once per process. A resolved path that cannot name
    /// the file of a static page, such as one whose last segment is `index`, is
    /// listed without being rendered or published; its error does not say what
    /// makes the path invalid. When a panic stops a reactive scope in which
    /// this method calls the application, the documentation of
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
fn error_status(response: &ResponseOptions) -> Option<StatusCode> {
    let status = response.0.read().or_poisoned().status;
    status.filter(|status| status.is_client_error() || status.is_server_error())
}

/// The file under `options.site_root` that the page of `path` is stored in,
/// as [`ArtifactPath::parse`] names it; for specifications.
#[cfg(test)]
fn static_path(options: &LeptosOptions, path: &str) -> Option<PathBuf> {
    let artifact = ArtifactPath::parse(path).ok()?;
    Some(Path::new(&*options.site_root).join(artifact.file().as_path()))
}

#[cfg(test)]
fn validate_static_parent(root: &Path, file_path: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    crate::fs_boundary::SiteRoot::open(root)?.parent(file_path, true)?;
    Ok(())
}

#[cfg(test)]
fn validate_static_file(root: &Path, file_path: &Path) -> Option<PathBuf> {
    let root = crate::fs_boundary::SiteRoot::open(root).ok()?;
    root.open_file(file_path).ok()?;
    root.canonical_file(file_path).ok()
}

#[cfg(test)]
fn write_file_atomic(file_path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = file_path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let root = crate::fs_boundary::SiteRoot::open(parent)?;
    let (dir, name) = root.parent(file_path, false)?;
    let scratch = scratch::ScratchLock::acquire(dir, &name)?;
    scratch.stage(scratch::Part::Html, contents)?.publish()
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

/// Opens the metadata paired with `name`. `None` means the HTML was published
/// without metadata (an artifact of an older publisher); a metadata entry or
/// metadata directory that exists but cannot be read is a damaged artifact,
/// never a metadata-free one.
fn open_static_metadata(dir: &cap_std::fs::Dir, name: &Path) -> io::Result<Option<fs::File>> {
    let entry = metadata_name(name);
    let error = match crate::fs_boundary::open_regular(dir, &entry) {
        Ok(file) => return Ok(Some(file)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            error
        }
        Err(error) => return Err(error),
    };
    // A failed lookup through a symlink does not prove that its namespace
    // entry is absent. Inspect the entries without following links.
    if dir.symlink_metadata(&entry).is_ok() {
        return Err(damaged_metadata_error(error));
    }
    match dir.symlink_metadata(METADATA_DIRECTORY) {
        Err(lookup) if lookup.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(lookup) => Err(lookup),
        Ok(parent) if parent.is_dir() => Ok(None),
        Ok(parent) if parent.is_symlink() => match dir.metadata(METADATA_DIRECTORY) {
            Ok(resolved) if resolved.is_dir() => Ok(None),
            Ok(_) => Err(damaged_metadata_error(error)),
            Err(resolve) => Err(damaged_metadata_error(resolve)),
        },
        Ok(_) => Err(damaged_metadata_error(error)),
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
/// The digest check is a pure function of the two files' bytes, and a file's
/// identity (device, inode, length, change and modification times) pins those
/// bytes: publication replaces inodes, and any in-place edit moves the
/// change time. A repeated hit on unchanged identities therefore reuses the
/// verified parts instead of hashing the body and parsing the metadata again.
mod verified {
    use super::*;
    use std::collections::HashMap;

    #[cfg(test)]
    static DIGESTS: std::sync::LazyLock<Mutex<HashMap<PathBuf, u64>>> =
        std::sync::LazyLock::new(Mutex::default);
    #[cfg(test)]
    pub(super) fn record_digest(canonical: &Path) {
        *DIGESTS
            .lock()
            .or_poisoned()
            .entry(canonical.to_path_buf())
            .or_default() += 1;
    }
    #[cfg(test)]
    pub(super) fn digests(canonical: &Path) -> u64 {
        DIGESTS
            .lock()
            .or_poisoned()
            .get(canonical)
            .copied()
            .unwrap_or(0)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) struct Identity {
        device: u64,
        inode: u64,
        length: u64,
        changed: (i64, i64),
        modified: (i64, i64),
    }

    pub(super) fn identity(file: &fs::File) -> io::Result<Option<Identity>> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata()?;
            Ok(Some(Identity {
                device: metadata.dev(),
                inode: metadata.ino(),
                length: metadata.len(),
                changed: (metadata.ctime(), metadata.ctime_nsec()),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
            }))
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(None)
        }
    }

    struct Entry {
        html: Identity,
        metadata: Identity,
        parts: ResponseParts,
    }

    const CAPACITY: usize = 4096;
    static ENTRIES: std::sync::LazyLock<Mutex<HashMap<PathBuf, Entry>>> =
        std::sync::LazyLock::new(Mutex::default);

    pub(super) fn lookup(
        canonical: &Path,
        html: Identity,
        metadata: Identity,
    ) -> Option<ResponseParts> {
        ENTRIES
            .lock()
            .or_poisoned()
            .get(canonical)
            .filter(|entry| entry.html == html && entry.metadata == metadata)
            .map(|entry| entry.parts.clone())
    }

    pub(super) fn remember(
        canonical: &Path,
        html: Identity,
        metadata: Identity,
        parts: &ResponseParts,
    ) {
        let mut entries = ENTRIES.lock().or_poisoned();
        if entries.len() >= CAPACITY && !entries.contains_key(canonical) {
            entries.clear();
        }
        entries.insert(
            canonical.to_path_buf(),
            Entry {
                html,
                metadata,
                parts: parts.clone(),
            },
        );
    }
}

fn read_paired_static_file(
    root: &Path,
    file_path: &Path,
) -> io::Result<(ntex_files::NamedFile, Option<ResponseParts>)> {
    #[cfg(test)]
    test_hooks::before_read(file_path)?;
    let root = crate::fs_boundary::SiteRoot::open(root)?;
    let canonical = root.canonical_file(file_path)?;
    let (dir, name) = root.parent(&canonical, false)?;
    let lock = match publication_lock(&dir, false) {
        Ok(lock) => Some(lock),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let lockless = lock.is_none();
    let pin_snapshot = |lockless: bool| -> io::Result<(fs::File, Option<fs::File>)> {
        // Open HTML first: absence of metadata then identifies a pinned legacy
        // generation, since publishers always commit metadata before HTML.
        let file = crate::fs_boundary::open_regular(&dir, &name)?;
        #[cfg(test)]
        if lockless {
            test_hooks::after_lockless_pin(file_path)?;
        }
        #[cfg(not(test))]
        let _ = lockless;
        let metadata = open_static_metadata(&dir, &name)?;
        Ok((file, metadata))
    };
    let pinned = pin_snapshot(lockless);
    // Publishers replace both inodes. Once their handles are pinned together,
    // neither JSON parsing nor hashing needs to hold the directory read lock.
    drop(lock);
    let legacy = pinned
        .as_ref()
        .is_ok_and(|(_, metadata)| metadata.is_none());
    #[cfg(test)]
    if legacy {
        test_hooks::after_legacy_classification(file_path)?;
    }
    let mut snapshot = pinned.and_then(|pinned| parse_static_snapshot(&canonical, pinned));
    if lockless && !legacy {
        #[cfg(test)]
        test_hooks::after_lockless_validation(file_path)?;
        // Even a failed snapshot can overlap the first publisher. Recheck and
        // reopen both formats under its lock before returning that failure.
        match publication_lock(&dir, false) {
            Ok(lock) => {
                let pinned = pin_snapshot(false);
                drop(lock);
                snapshot = pinned.and_then(|pinned| parse_static_snapshot(&canonical, pinned));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let (file, parts) = snapshot?;
    Ok((ntex_files::NamedFile::from_file(file, canonical)?, parts))
}

fn parse_static_snapshot(
    canonical: &Path,
    (mut file, metadata): (fs::File, Option<fs::File>),
) -> io::Result<(fs::File, Option<ResponseParts>)> {
    let Some(metadata) = metadata else {
        return Ok((file, None));
    };
    let identities = match (verified::identity(&file)?, verified::identity(&metadata)?) {
        (Some(html), Some(metadata)) => Some((html, metadata)),
        _ => None,
    };
    if let Some((html, metadata)) = identities
        && let Some(parts) = verified::lookup(canonical, html, metadata)
    {
        return Ok((file, Some(parts)));
    }
    let (version, digest, status, headers): StoredResponse =
        serde_json::from_reader(std::io::BufReader::new(metadata))?;
    #[cfg(test)]
    verified::record_digest(canonical);
    if version != 1 || digest != body_digest(&mut file)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "inconsistent static representation",
        ));
    }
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
            header::HeaderValue::from_bytes(&value).map_err(io::Error::other)?,
        );
    }
    if let Some((html, metadata)) = identities {
        verified::remember(canonical, html, metadata, &parts);
    }
    Ok((file, Some(parts)))
}

#[cfg(test)]
async fn write_static_route(
    options: &LeptosOptions,
    response_options: Option<ResponseOptions>,
    path: &str,
    html: String,
) -> io::Result<()> {
    let artifact = ArtifactPath::parse(path)
        .map_err(|refusal| io::Error::other(format!("{path:?} is refused: {refusal:?}")))?;
    write_static_route_managed(options, response_options, artifact, html, None, None)
        .await
        .map_err(|error| match error {
            StaticPolicyError::Storage(StaticStorageError::Io(error)) => {
                io::Error::new(error.kind(), error.to_string())
            }
            other => io::Error::other(other),
        })
}

async fn write_static_route_managed(
    options: &LeptosOptions,
    response_options: Option<ResponseOptions>,
    artifact: ArtifactPath,
    html: String,
    policy: Option<StaticRoutePolicy>,
    render_permit: Option<Permit>,
) -> Result<(), StaticPolicyError> {
    use sha2::Digest;
    let snapshot = response_options
        .map(|options| options.0.read().or_poisoned().clone())
        .unwrap_or_default();
    let file_path = Path::new(&*options.site_root).join(artifact.file().as_path());
    let root_path = PathBuf::from(&*options.site_root);
    blocking("static page publication", move || {
        // The blocking operation owns its render permit even if its async
        // caller is canceled. Root coordination covers all staging and cleanup.
        let _render_permit = render_permit;
        let coordination =
            storage::coordinate(&root_path, policy.as_ref().map(StaticRoutePolicy::storage))?;
        let root = coordination.site_root()?;
        #[cfg(test)]
        test_hooks::before_digest(&file_path)?;
        let digest = format!("{:x}", sha2::Sha256::digest(html.as_bytes()));
        let headers = snapshot
            .headers
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
            .collect::<Vec<_>>();
        let metadata: StoredResponse = (
            1,
            digest,
            snapshot.status.map(|status| status.as_u16()),
            headers,
        );
        let metadata_bytes = serde_json::to_vec(&metadata).map_err(io::Error::other)?;
        let reclaimed = coordination.reclaim_before_admission(
            || scratch::ScratchLock::find_staged_files(&root, &file_path),
            |(dir, name)| scratch::ScratchLock::acquire(dir, &name),
        )?;
        coordination.admit(&file_path, html.len() as u64, metadata_bytes.len() as u64)?;
        let scratch = match reclaimed {
            Some(scratch) => scratch,
            None => {
                let (dir, name) = root.parent(&file_path, true)?;
                scratch::ScratchLock::acquire(dir, &name)?
            }
        };
        let dir = scratch.dir();
        let staged_html = scratch.stage(scratch::Part::Html, html.as_bytes())?;
        let staged_metadata = scratch.stage(scratch::Part::Metadata, &metadata_bytes)?;
        let _publication = publication_lock(dir, true)?;
        dir.create_dir_all(METADATA_DIRECTORY)?;
        staged_metadata.publish()?;
        #[cfg(unix)]
        crate::fs_boundary::sync_dir(&dir.open_dir(METADATA_DIRECTORY)?)?;
        #[cfg(test)]
        test_hooks::after_metadata(&file_path)?;
        staged_html.publish()?;
        #[cfg(unix)]
        crate::fs_boundary::sync_dir(dir)?;
        coordination.commit();
        Ok::<_, StaticStorageError>(())
    })
    .await??;
    Ok(())
}

/// Runs `work` through [`ntex::rt::spawn_blocking`]; when that reports that
/// `work` did not complete, the error names `step`.
pub(crate) async fn blocking<T: Send + 'static>(
    step: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, StaticPolicyError> {
    ntex::rt::spawn_blocking(work).await.map_err(|_| {
        StaticPolicyError::Render(format!(
            "{step} did not complete: its blocking task panicked or its thread pool stopped"
        ))
    })
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use super::*;
    use std::{
        collections::HashMap,
        sync::{LazyLock, atomic::AtomicUsize},
        task::{Poll, Waker},
    };
    struct MissBarrier {
        arrived: AtomicUsize,
        waiters: Mutex<Vec<Waker>>,
    }
    static MISSES: LazyLock<Mutex<HashMap<PathBuf, Arc<MissBarrier>>>> =
        LazyLock::new(Mutex::default);
    pub(crate) struct MissRegistration(PathBuf);
    impl Drop for MissRegistration {
        fn drop(&mut self) {
            MISSES.lock().or_poisoned().remove(&self.0);
        }
    }
    pub(crate) fn two_misses(root: PathBuf) -> MissRegistration {
        MISSES.lock().or_poisoned().insert(
            root.clone(),
            Arc::new(MissBarrier {
                arrived: AtomicUsize::new(0),
                waiters: Mutex::new(Vec::new()),
            }),
        );
        MissRegistration(root)
    }
    /// The payloads with which the generation task of a page under each site
    /// root panics once a render of the page returned to it.
    static RENDER_RETURNS: LazyLock<Mutex<HashMap<PathBuf, &'static str>>> =
        LazyLock::new(Mutex::default);
    pub(crate) struct RenderReturnRegistration(PathBuf);
    impl Drop for RenderReturnRegistration {
        fn drop(&mut self) {
            RENDER_RETURNS.lock().or_poisoned().remove(&self.0);
        }
    }
    /// Makes the generation task of the next page under `root` whose render
    /// returns panic with `payload`, without the panic hook, while the result
    /// is held: a panic in the task outside the reactive scopes of the
    /// application.
    pub(crate) fn panic_once_a_render_returns(
        root: PathBuf,
        payload: &'static str,
    ) -> RenderReturnRegistration {
        RENDER_RETURNS
            .lock()
            .or_poisoned()
            .insert(root.clone(), payload);
        RenderReturnRegistration(root)
    }
    pub(super) fn render_returned(root: &Path) {
        let payload = RENDER_RETURNS.lock().or_poisoned().remove(root);
        if let Some(payload) = payload {
            std::panic::resume_unwind(Box::new(payload));
        }
    }
    pub(super) async fn after_miss(root: &Path) {
        let barrier = MISSES.lock().or_poisoned().get(root).cloned();
        if let Some(barrier) = barrier {
            if barrier.arrived.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                let waiters = std::mem::take(&mut *barrier.waiters.lock().or_poisoned());
                for waiter in waiters {
                    waiter.wake();
                }
            }
            futures::future::poll_fn(|cx| {
                let mut waiters = barrier.waiters.lock().or_poisoned();
                if barrier.arrived.load(Ordering::SeqCst) >= 2 {
                    Poll::Ready(())
                } else {
                    waiters.push(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await;
        }
    }
    type PublicationHook = Box<dyn FnOnce() -> io::Result<()> + Send>;
    static READS: LazyLock<Mutex<HashMap<PathBuf, std::collections::VecDeque<PublicationHook>>>> =
        LazyLock::new(Mutex::default);
    /// Removes the hooks of [`on_reads`] that did not run.
    #[cfg(unix)]
    pub(super) struct ReadsRegistration(PathBuf);
    #[cfg(unix)]
    impl Drop for ReadsRegistration {
        fn drop(&mut self) {
            let hooks = READS.lock().or_poisoned().remove(&self.0);
            drop(hooks);
        }
    }
    /// Runs `hooks` in order, one at the start of each of the next reads of
    /// the stored page `path`, until the registration is dropped.
    #[cfg(unix)]
    pub(super) fn on_reads(path: PathBuf, hooks: Vec<PublicationHook>) -> ReadsRegistration {
        READS
            .lock()
            .or_poisoned()
            .insert(path.clone(), hooks.into());
        ReadsRegistration(path)
    }
    pub(super) fn before_read(path: &Path) -> io::Result<()> {
        let hook = READS
            .lock()
            .or_poisoned()
            .get_mut(path)
            .and_then(std::collections::VecDeque::pop_front);
        hook.map_or(Ok(()), |hook| hook())
    }
    static LOCKLESS_PIN: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    static LOCKLESS_VALIDATION: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    #[cfg(unix)]
    pub(super) fn on_lockless_pin(path: PathBuf, hook: PublicationHook) {
        LOCKLESS_PIN.lock().or_poisoned().insert(path, hook);
    }
    pub(super) fn after_lockless_pin(path: &Path) -> io::Result<()> {
        let hook = LOCKLESS_PIN.lock().or_poisoned().remove(path);
        hook.map_or(Ok(()), |hook| hook())
    }
    #[cfg(unix)]
    pub(super) fn on_lockless_validation(path: PathBuf, hook: PublicationHook) {
        LOCKLESS_VALIDATION.lock().or_poisoned().insert(path, hook);
    }
    pub(super) fn after_lockless_validation(path: &Path) -> io::Result<()> {
        let hook = LOCKLESS_VALIDATION.lock().or_poisoned().remove(path);
        hook.map_or(Ok(()), |hook| hook())
    }
    #[cfg(unix)]
    pub(super) struct LocklessHookRegistration(pub PathBuf);
    #[cfg(unix)]
    impl Drop for LocklessHookRegistration {
        fn drop(&mut self) {
            LOCKLESS_PIN.lock().or_poisoned().remove(&self.0);
            LOCKLESS_VALIDATION.lock().or_poisoned().remove(&self.0);
            PUBLICATION.lock().or_poisoned().remove(&self.0);
        }
    }
    static DIGEST: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    pub(super) struct DigestRegistration(PathBuf);
    impl Drop for DigestRegistration {
        fn drop(&mut self) {
            DIGEST.lock().or_poisoned().remove(&self.0);
        }
    }
    pub(super) fn on_digest(path: PathBuf, hook: PublicationHook) -> DigestRegistration {
        DIGEST.lock().or_poisoned().insert(path.clone(), hook);
        DigestRegistration(path)
    }
    pub(super) fn before_digest(path: &Path) -> io::Result<()> {
        let hook = DIGEST.lock().or_poisoned().remove(path);
        if let Some(hook) = hook {
            hook()?;
        }
        Ok(())
    }
    static PUBLICATION: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    static LEGACY_READ: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    #[must_use]
    pub(crate) struct HookRegistration {
        path: PathBuf,
        hooks: &'static Mutex<HashMap<PathBuf, PublicationHook>>,
    }
    impl Drop for HookRegistration {
        fn drop(&mut self) {
            let hook = self.hooks.lock().or_poisoned().remove(&self.path);
            drop(hook);
        }
    }
    fn register(
        hooks: &'static Mutex<HashMap<PathBuf, PublicationHook>>,
        path: PathBuf,
        hook: PublicationHook,
    ) -> HookRegistration {
        hooks.lock().or_poisoned().insert(path.clone(), hook);
        HookRegistration { path, hooks }
    }
    pub(super) fn on_legacy_read(path: PathBuf, hook: PublicationHook) -> HookRegistration {
        register(&LEGACY_READ, path, hook)
    }
    pub(super) fn after_legacy_classification(path: &Path) -> io::Result<()> {
        let hook = LEGACY_READ.lock().or_poisoned().remove(path);
        if let Some(hook) = hook {
            hook()?;
        }
        Ok(())
    }
    pub(crate) fn on_publication(path: PathBuf, hook: PublicationHook) -> HookRegistration {
        register(&PUBLICATION, path, hook)
    }
    static REOPEN: LazyLock<Mutex<HashMap<PathBuf, PublicationHook>>> =
        LazyLock::new(Mutex::default);
    pub(crate) fn on_reopen(path: PathBuf, hook: PublicationHook) -> HookRegistration {
        register(&REOPEN, path, hook)
    }
    pub(super) fn before_reopen(path: &Path) -> io::Result<()> {
        let hook = REOPEN.lock().or_poisoned().remove(path);
        hook.map_or(Ok(()), |hook| hook())
    }
    pub(super) fn after_metadata(path: &Path) -> io::Result<()> {
        let hook = PUBLICATION.lock().or_poisoned().remove(path);
        if let Some(hook) = hook {
            hook()?;
        }
        Ok(())
    }
}

pub(crate) fn handle_static_route<IV, Err>(
    method: leptos_router::Method,
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    regenerate: Vec<RegenerationFn>,
    runtime: Arc<StaticRuntime>,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    crate::entry::process();
    crate::request::check_registration_scope();
    let handler = move |req: HttpRequest, payload| {
        let app_fn = app_fn.clone();
        let additional_context = additional_context.clone();
        let regenerate = regenerate.clone();
        let runtime = runtime.clone();
        let reply = async move {
            let options = match crate::entry::options(&req) {
                Ok(options) => options,
                Err(refusal) => return Reply::refused(refusal, None),
            };
            let requested = req.uri().path();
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
            let file_path = root.join(artifact.file().as_path());
            let page: Arc<str> = artifact.route().as_str().into();
            let mut stored =
                open_static_response(&runtime, &page, root.clone(), file_path.clone()).await;
            if !matches!(stored, Stored::Page(..)) {
                #[cfg(test)]
                test_hooks::after_miss(&root).await;
                let rendered = runtime
                    .render(
                        Demand::Request,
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
                        stopped: Some(Stopped::Panicked),
                        ..
                    }) => return Reply::refused(Refusal::ApplicationPanic, None),
                    Err(Failure {
                        error: err,
                        stopped: None,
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
                        test_hooks::before_reopen(&root).expect("reopen hook failed");
                        stored = open_static_response(&runtime, &page, root, file_path).await;
                    }
                }
            }
            let (file, parts) = match stored {
                Stored::Page(file, parts) => (*file, parts),
                // The page that the generation published is gone.
                Stored::Absent => {
                    runtime.emit(&Report::Unserved {
                        path: page,
                        error: "static representation unavailable after publication".to_owned(),
                    });
                    return Reply::refused(Refusal::StaticUnavailable, None);
                }
                // `open_static_response` reported the read.
                Stored::Unreadable(_) => return Reply::refused(Refusal::StaticUnavailable, None),
            };
            crate::files::serve(file, crate::files::Coding::NotNegotiated, &req, parts)
        };
        async move {
            let reply = reply.await;
            drop(payload);
            reply
        }
    };
    let route = crate::entry::route::<Err, _, _>(handler);
    match method {
        leptos_router::Method::Get => {
            route.guard(ntex::web::guard::Any(ntex::web::guard::Get()).or(ntex::web::guard::Head()))
        }
        leptos_router::Method::Post => route.guard(ntex::web::guard::Post()),
        leptos_router::Method::Put => route.guard(ntex::web::guard::Put()),
        leptos_router::Method::Delete => route.guard(ntex::web::guard::Delete()),
        leptos_router::Method::Patch => route.guard(ntex::web::guard::Patch()),
    }
}

/// What a read of the stored page of a static route found.
pub(super) enum Stored {
    /// The page, with the response parts stored with it.
    Page(Box<ntex_files::NamedFile>, Option<ResponseParts>),
    /// No file of the page is stored.
    Absent,
    /// The read failed, or its blocking task did not complete; the error
    /// says which.
    Unreadable(String),
}

/// Reads the stored page in `path` under `root` in a blocking task, as a
/// cache hit reads it.
pub(super) async fn read_stored(root: PathBuf, path: PathBuf) -> Stored {
    match blocking("static page read", move || {
        read_paired_static_file(&root, &path)
    })
    .await
    {
        Ok(Ok((file, parts))) => Stored::Page(Box::new(file), parts),
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => Stored::Absent,
        Ok(Err(error)) => Stored::Unreadable(error.to_string()),
        Err(error) => Stored::Unreadable(error.to_string()),
    }
}

/// The stored page of `page` in `path` under `root`, read for a request as
/// [`read_stored`] reads it. A read that finds the page
/// [`Stored::Unreadable`] is reported here, once for each read; an absent
/// page is not, since the request decides what its absence means.
async fn open_static_response(
    runtime: &StaticRuntime,
    page: &Arc<str>,
    root: PathBuf,
    path: PathBuf,
) -> Stored {
    let stored = read_stored(root, path).await;
    if let Stored::Unreadable(error) = &stored {
        runtime.emit(&Report::Unserved {
            path: page.clone(),
            error: error.clone(),
        });
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos::prelude::Owner;
    use lets_expect::lets_expect;

    /// Whether `name` is a hidden entry of static publication other than its
    /// lock files and metadata directory, such as a staged file.
    fn is_stray_entry(name: &std::ffi::OsStr) -> bool {
        let name = name.to_string_lossy();
        name.starts_with(".leptos-") && !name.ends_with(".lock") && name != METADATA_DIRECTORY
    }

    async fn cancelled_initial_render(survivor: bool) -> (usize, usize, bool) {
        use crate::tests::temp_site_root;
        use leptos::prelude::{Suspend, on_cleanup};
        use std::sync::atomic::AtomicUsize;
        crate::entry::process();
        let root = temp_site_root("static_cancellation");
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
            options.clone(),
            "/pending".into(),
            app_fn.clone(),
            context.clone(),
            Vec::new(),
        ));
        match futures::future::select(first.as_mut(), started_rx).await {
            futures::future::Either::Right((Ok(()), _)) => {}
            _ => panic!("renderer must suspend before cancellation"),
        }
        let mut second = Box::pin(runtime.render(
            Demand::Request,
            options,
            "/pending".into(),
            app_fn,
            context,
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
        expect(crate::tests::run_ntex(cancelled_initial_render(survivor))) as the_pending_static_render {
            let survivor = false;
            to releases_the_owner_when_its_last_waiter_leaves { equal((0_usize, 1_usize, true)) }
            when another_waiter_remains {
                let survivor = true;
                to completes_for_the_survivor_before_cleanup { equal((0_usize, 1_usize, true)) }
            }
        }
    }

    use crate::tests::{run_ntex, temp_site_root};

    type FilenamePublication = Result<(String, Option<StatusCode>, Vec<Vec<u8>>, usize), String>;

    async fn publish_fitting_filename(segment: String) -> FilenamePublication {
        use std::io::Read;
        let root = temp_site_root("fitting_static_filename");
        let options = LeptosOptions::builder()
            .output_name("fitting_static_filename")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let file_name = format!("{segment}.html");
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        response.append_header(header::SET_COOKIE, header::HeaderValue::from_static("a=1"));
        response.append_header(header::SET_COOKIE, header::HeaderValue::from_static("b=2"));
        write_static_route(
            &options,
            Some(response),
            &format!("/{segment}"),
            "complete-long-name-body".into(),
        )
        .await
        .map_err(|error| format!("publication failed: {error}"))?;
        let (mut file, parts) = read_paired_static_file(&root, &root.join(file_name))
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
        expect(run_ntex(publish_fitting_filename(segment))) as static_publication_with_fitting_names {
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
        let root = temp_site_root("durable_publication");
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
        write_static_route(&options, response, "/page", "published-body".into())
            .await
            .unwrap();
        let (mut file, parts) = read_paired_static_file(&root, &root.join("page.html")).unwrap();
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
        expect(run_ntex(published_response(captured))) as the_durable_static_response {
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

    #[derive(Debug)]
    struct AtomicObservation {
        result: Result<(), io::ErrorKind>,
        body: Option<String>,
        directory: bool,
        leftovers: usize,
    }
    fn atomic_publication(directory: bool) -> AtomicObservation {
        let root = temp_site_root("atomic_contract");
        let target = root.join("page.html");
        if directory {
            fs::create_dir(&target).unwrap();
        } else {
            fs::write(&target, "previous body").unwrap();
        }
        let result = write_file_atomic(&target, b"new complete body").map_err(|err| err.kind());
        let body = fs::read_to_string(&target).ok();
        let leftovers = fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| is_stray_entry(&entry.file_name()))
            .count();
        AtomicObservation {
            result,
            body,
            directory: target.is_dir(),
            leftovers,
        }
    }
    lets_expect! {
        expect(atomic_publication(directory)) as atomic_replacement {
            let directory = false;
            to replaces_the_whole_body { have(result) be_ok, have(body) equal(Some("new complete body".to_owned())) }
            to removes_the_temporary_file { have(leftovers) equal(0_usize) }
            when the_destination_is_a_directory {
                let directory = true;
                to preserves_the_directory_on_failure { have(result) be_err, have(directory) be_true, have(leftovers) equal(0_usize) }
            }
        }
    }

    fn parent_validation(no_parent: bool) -> Result<(), io::ErrorKind> {
        let root = temp_site_root("parent_validation");
        let path = if no_parent {
            PathBuf::from("/")
        } else {
            root.join("nested/new/page.html")
        };
        validate_static_parent(&root, &path).map_err(|err| err.kind())
    }
    lets_expect! {
        expect(parent_validation(no_parent)) as the_static_parent_validation {
            let no_parent = false;
            to creates_parents_inside_the_root { be_ok }
            when the_path_has_no_parent {
                let no_parent = true;
                to returns_invalid_input { be_err_and equal(io::ErrorKind::InvalidInput) }
            }
        }
    }

    #[derive(Clone, Copy)]
    enum MissingPart {
        None,
        File,
        Root,
        Directory,
    }
    fn validated_file(kind: MissingPart) -> bool {
        let parent = temp_site_root("file_validation");
        let root = parent.join("site");
        let file = root.join("page.html");
        if !matches!(kind, MissingPart::Root) {
            fs::create_dir(&root).unwrap();
        }
        match kind {
            MissingPart::None => fs::write(&file, "hello").unwrap(),
            MissingPart::Directory => fs::create_dir(&file).unwrap(),
            _ => {}
        }
        validate_static_file(&root, &file).is_some()
    }
    lets_expect! {
        expect(validated_file(kind)) as the_openable_static_file {
            let kind = MissingPart::None;
            to accepts_a_regular_file_inside_root { be_true }
            when the_file_is_missing { let kind = MissingPart::File; to is_a_miss { be_false } }
            when the_root_is_missing { let kind = MissingPart::Root; to is_a_miss { be_false } }
            when the_target_is_a_directory { let kind = MissingPart::Directory; to is_a_miss { be_false } }
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::io::Read;

        #[derive(Debug)]
        struct EscapeObservation {
            error: io::ErrorKind,
            created_outside: bool,
            opened_outside: bool,
        }
        fn escaped_parent() -> EscapeObservation {
            let parent = temp_site_root("parent_escape_contract");
            let root = parent.join("site");
            let outside = parent.join("outside");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("secret.html"), "SECRET").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
            let error = validate_static_parent(&root, &root.join("escape/new/deep/page.html"))
                .unwrap_err()
                .kind();
            EscapeObservation {
                error,
                created_outside: outside.join("new").exists(),
                opened_outside: validate_static_file(&root, &root.join("escape/secret.html"))
                    .is_some(),
            }
        }
        lets_expect! {
            expect(escaped_parent()) as the_external_symlink_boundary {
                to returns_a_permission_error { have(error) equal(io::ErrorKind::PermissionDenied) }
                to performs_no_outside_directory_creation { have(created_outside) be_false }
                to does_not_open_the_outside_file { have(opened_outside) be_false }
            }
        }

        async fn alias_pair(nested: bool) -> (String, Option<StatusCode>) {
            let parent = temp_site_root("paired_alias_contract");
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
            write_static_route(&first, Some(response), first_path, "epoch-one".into())
                .await
                .unwrap();
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            write_static_route(&second, Some(response), "/page", "epoch-two".into())
                .await
                .unwrap();
            let (mut file, parts) =
                read_paired_static_file(&root, &static_path(&first, first_path).unwrap()).unwrap();
            let mut html = String::new();
            file.read_to_string(&mut html).unwrap();
            (html, parts.and_then(|parts| parts.status))
        }
        lets_expect! {
            expect(run_ntex(alias_pair(nested))) as the_physical_artifact_identity {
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
        let root = temp_site_root("controlled_publication");
        let options = LeptosOptions::builder()
            .output_name("controlled_publication")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        write_static_route(&options, Some(response), "/page", "old-body".into())
            .await
            .unwrap();
        let path = root.join("page.html");
        let mut lock_blocked = false;
        let mut incomplete_rejected = false;
        if interrupt {
            let _publication = test_hooks::on_publication(
                path.clone(),
                Box::new(|| {
                    Err(io::Error::other(
                        "controlled interruption after metadata publication",
                    ))
                }),
            );
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            let result =
                write_static_route(&options, Some(response), "/page", "new-body".into()).await;
            assert!(
                result.is_err(),
                "the injected publication interruption must be reached"
            );
            incomplete_rejected = read_paired_static_file(&root, &path)
                .is_err_and(|error| error.kind() == io::ErrorKind::InvalidData);
        } else {
            let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let _publication = test_hooks::on_publication(
                path.clone(),
                Box::new(move || {
                    let _ = entered_tx.send(());
                    release_rx.recv().map_err(io::Error::other)
                }),
            );
            let options = options.clone();
            let writer = ntex::rt::spawn(async move {
                let response = ResponseOptions::default();
                response.set_status(StatusCode::ACCEPTED);
                write_static_route(&options, Some(response), "/page", "new-body".into()).await
            });
            let writer = match futures::future::select(Box::pin(entered_rx), Box::pin(writer)).await
            {
                futures::future::Either::Left((Ok(()), writer)) => writer,
                futures::future::Either::Left((Err(error), _)) => {
                    panic!("publication hook ended: {error}")
                }
                futures::future::Either::Right((result, _)) => {
                    panic!("writer ended before publication hook: {result:?}")
                }
            };
            let site = crate::fs_boundary::SiteRoot::open(&root).unwrap();
            let (parent, _) = site.parent(&path, false).unwrap();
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
            write_static_route(&options, Some(response), "/page", "new-body".into())
                .await
                .unwrap();
        }
        let (mut file, parts) = read_paired_static_file(&root, &path).unwrap();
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
        expect(run_ntex(publication_interleaving(interrupt))) as the_controlled_static_commit {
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

    async fn legacy_transition() -> (String, Option<StatusCode>) {
        use std::io::Read;
        let root = temp_site_root("legacy_transition");
        let options = LeptosOptions::builder()
            .output_name("legacy_transition")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let path = root.join("page.html");
        fs::write(&path, "legacy-body").unwrap();
        let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let _legacy = test_hooks::on_legacy_read(
            path.clone(),
            Box::new(move || {
                let _ = entered_tx.send(());
                release_rx.recv().map_err(io::Error::other)
            }),
        );
        let reading_root = root.clone();
        let reader = ntex::rt::spawn_blocking(move || {
            let (mut file, parts) = read_paired_static_file(&reading_root, &path).unwrap();
            let mut body = String::new();
            file.read_to_string(&mut body).unwrap();
            (body, parts.and_then(|parts| parts.status))
        });
        let reader = match futures::future::select(Box::pin(entered_rx), Box::pin(reader)).await {
            futures::future::Either::Left((Ok(()), reader)) => reader,
            futures::future::Either::Left((Err(error), _)) => panic!("legacy hook ended: {error}"),
            futures::future::Either::Right((result, _)) => {
                panic!("reader ended before legacy hook: {result:?}")
            }
        };
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        write_static_route(&options, Some(response), "/page", "new-body".into())
            .await
            .unwrap();
        release_tx.send(()).unwrap();
        reader.await.unwrap()
    }
    lets_expect! {
        expect(run_ntex(legacy_transition())) as the_legacy_to_generated_transition {
            to keeps_the_opened_legacy_generation { equal(("legacy-body".to_owned(), None)) }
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

    struct ReleaseWriter(Option<std::sync::mpsc::Sender<()>>);
    impl Drop for ReleaseWriter {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }

    async fn first_writer_during_read(changed_body: bool) -> Result<Observation, String> {
        let new_body = if changed_body {
            "new-body"
        } else {
            "same-body"
        };
        let root = crate::tests::temp_site_root("static_first_writer");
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
        write_static_route(&options, Some(response), &route, "same-body".into())
            .await
            .unwrap();
        let old_inode = fs::metadata(&path).unwrap().ino();
        fs::remove_file(root.join(PUBLICATION_LOCK)).unwrap();

        let (pinned_tx, pinned_rx) = futures::channel::oneshot::channel();
        let (continue_read_tx, continue_read_rx) = std::sync::mpsc::channel();
        test_hooks::on_lockless_pin(
            path.clone(),
            Box::new(move || {
                pinned_tx
                    .send(())
                    .map_err(|_| io::Error::other("pin receiver ended"))?;
                continue_read_rx
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)
            }),
        );
        let (validated_tx, validated_rx) = futures::channel::oneshot::channel();
        test_hooks::on_lockless_validation(
            path.clone(),
            Box::new(move || {
                validated_tx
                    .send(())
                    .map_err(|_| io::Error::other("validation receiver ended"))
            }),
        );
        let (metadata_tx, metadata_rx) = futures::channel::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = ReleaseWriter(Some(release_tx));
        let _publication = test_hooks::on_publication(
            path.clone(),
            Box::new(move || {
                metadata_tx
                    .send(())
                    .map_err(|_| io::Error::other("metadata receiver ended"))?;
                release_rx
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)
            }),
        );
        let reader = ntex::rt::spawn_blocking({
            let root = root.clone();
            let path = path.clone();
            move || read_paired_static_file(&root, &path)
        });
        let _hooks = test_hooks::LocklessHookRegistration(path.clone());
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
            write_static_route(&options, Some(response), &route, new_body.into()).await
        });
        let writer = match futures::future::select(Box::pin(metadata_rx), Box::pin(writer)).await {
            futures::future::Either::Left((Ok(()), writer)) => writer,
            futures::future::Either::Left((Err(error), _)) => {
                return Err(format!("metadata notification ended: {error}"));
            }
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
        let site = crate::fs_boundary::SiteRoot::open(&root).unwrap();
        let (dir, _) = site.parent(&path, false).unwrap();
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
        drop(release);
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
        crate::tests::run_ntex(async move {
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
mod verified_snapshot_specs {
    use super::*;
    use crate::tests::{run_ntex, temp_site_root};
    use lets_expect::*;

    #[derive(Clone, Copy)]
    enum Change {
        None,
        RewriteInPlace,
        Republish,
    }
    type Observation = (u64, u64, Result<Option<StatusCode>, io::ErrorKind>);
    async fn repeated_reads(change: Change) -> Observation {
        let root = temp_site_root("verified_snapshot");
        let options = LeptosOptions::builder()
            .output_name("verified_snapshot")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        write_static_route(&options, Some(response), "/page", "same-length-body".into())
            .await
            .unwrap();
        let path = root.join("page.html");
        let canonical = path.canonicalize().unwrap();
        read_paired_static_file(&root, &path).unwrap();
        let first = verified::digests(&canonical);
        match change {
            Change::None => {}
            Change::RewriteInPlace => fs::write(&path, "SAME-LENGTH-BODY").unwrap(),
            Change::Republish => {
                let response = ResponseOptions::default();
                response.set_status(StatusCode::ACCEPTED);
                write_static_route(&options, Some(response), "/page", "another-body".into())
                    .await
                    .unwrap();
            }
        }
        let second = read_paired_static_file(&root, &path)
            .map(|(_, parts)| parts.and_then(|parts| parts.status))
            .map_err(|error| error.kind());
        (first, verified::digests(&canonical) - first, second)
    }
    lets_expect! {
        expect(run_ntex(repeated_reads(change))) as the_repeated_static_read {
            let change = Change::None;
            to reuses_the_verified_snapshot_without_hashing_again { equal((1, 0, Ok(Some(StatusCode::CREATED)))) }
            when the_html_bytes_change_in_place {
                let change = Change::RewriteInPlace;
                to verifies_again_and_rejects_the_torn_pair { equal((1, 1, Err(io::ErrorKind::InvalidData))) }
            }
            when the_pair_is_republished {
                let change = Change::Republish;
                to verifies_the_new_pair_once { equal((1, 1, Ok(Some(StatusCode::ACCEPTED)))) }
            }
        }
    }
}

#[cfg(test)]
mod digest_specs {
    use super::*;
    use crate::tests::{run_ntex, temp_site_root};
    use lets_expect::*;
    use std::io::Read;

    struct ReleaseDigest(Option<std::sync::mpsc::Sender<()>>);
    impl Drop for ReleaseDigest {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }
    type Snapshot = (String, Option<StatusCode>, Option<String>);

    async fn read_during_digest(another_route: bool) -> Option<Snapshot> {
        let root = temp_site_root("static_digest_reader");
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
        write_static_route(&options, Some(old.clone()), "/a", "old-body".into())
            .await
            .unwrap();
        let reader_route = if another_route {
            let writer_bucket = lock_name(Path::new("a.html"));
            let name = (0..1024)
                .map(|index| PathBuf::from(format!("page-{index}.html")))
                .find(|name| lock_name(name) == writer_bucket)
                .expect("fixture must find a different route sharing the scratch bucket");
            let route = format!("/{}", name.file_stem().unwrap().to_string_lossy());
            write_static_route(&options, Some(old), &route, "old-body".into())
                .await
                .unwrap();
            route
        } else {
            "/a".to_owned()
        };
        let reader_path = static_path(&options, &reader_route).unwrap();
        let (entered_tx, entered_rx) = futures::channel::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = ReleaseDigest(Some(release_tx));
        let _registration = test_hooks::on_digest(
            root.join("a.html"),
            Box::new(move || {
                entered_tx
                    .send(())
                    .map_err(|_| io::Error::other("digest observer ended"))?;
                release_rx.recv().map_err(io::Error::other)
            }),
        );
        let writer_root = root.clone();
        let writer = ntex::rt::spawn(async move {
            let _root = writer_root;
            let response = ResponseOptions::default();
            response.set_status(StatusCode::ACCEPTED);
            write_static_route(&options, Some(response), "/a", "new-body".into()).await
        });
        ntex::time::timeout(ntex::time::Millis(5000), entered_rx)
            .await
            .expect("writer must reach the digest step")
            .expect("writer must notify the digest observer");
        let reader_root = root.clone();
        let observed = ntex::rt::spawn_blocking(move || -> io::Result<Option<Snapshot>> {
            let site = crate::fs_boundary::SiteRoot::open(&reader_root)?;
            let (dir, _) = site.parent(&reader_path, false)?;
            let shared = crate::fs_boundary::open_regular(&dir, Path::new(PUBLICATION_LOCK))?;
            match fs4::FileExt::try_lock_shared(&shared) {
                Ok(()) => {}
                Err(fs4::TryLockError::WouldBlock) => return Ok(None),
                Err(error) => return Err(io::Error::other(error)),
            }
            // The writer stays at the channel barrier until this real read
            // finishes; checking availability alone would not prove the pair.
            let (mut file, parts) = read_paired_static_file(&reader_root, &reader_path)?;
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
        drop(release);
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
        expect(run_ntex(read_during_digest(another_route))) as reader_during_static_digest {
            let another_route = false;
            to reads_the_complete_previous_representation { read_previous_static_representation }
            when another_route_shares_the_lock_bucket {
                let another_route = true;
                to reads_the_complete_previous_representation { read_previous_static_representation }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod hook_cleanup_specs {
    use super::*;
    use crate::tests::{run_ntex, temp_site_root};
    use lets_expect::*;
    use std::os::unix::fs::PermissionsExt;
    #[derive(Debug, PartialEq)]
    struct Retention {
        operation_failed: bool,
        receiver_pending: bool,
        root_retained: bool,
        cleared_root_removed: bool,
    }
    struct RestorePermissions(PathBuf);
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }
    async fn failed_before_hook(writer: bool) -> Retention {
        let root = temp_site_root("hook_failure_retention");
        let path = root.join("page.html");
        let root_path = root.to_path_buf();
        let (sender, mut receiver) = futures::channel::oneshot::channel::<()>();
        let retained = root.clone();
        let hook: Box<dyn FnOnce() -> io::Result<()> + Send> = Box::new(move || {
            drop(sender);
            drop(retained);
            Ok(())
        });
        let registration = if writer {
            test_hooks::on_publication(path.clone(), hook)
        } else {
            test_hooks::on_legacy_read(path.clone(), hook)
        };
        let operation_failed = if writer {
            let restore = RestorePermissions(root_path.clone());
            fs::set_permissions(&root_path, fs::Permissions::from_mode(0o555)).unwrap();
            let options = LeptosOptions::builder()
                .output_name("hooks")
                .site_root(root_path.to_string_lossy().into_owned())
                .build();
            let result = write_static_route(&options, None, "/page", "public body".into()).await;
            drop(restore);
            result.is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
        } else {
            read_paired_static_file(&root_path, &path)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        };
        drop(registration);
        let receiver_pending = matches!(receiver.try_recv(), Ok(None));
        drop(root);
        let root_retained = root_path.exists();
        if writer {
            test_hooks::after_metadata(&path).unwrap();
        } else {
            test_hooks::after_legacy_classification(&path).unwrap();
        }
        Retention {
            operation_failed,
            receiver_pending,
            root_retained,
            cleared_root_removed: !root_path.exists(),
        }
    }
    lets_expect! {
        expect(run_ntex(failed_before_hook(writer))) as the_unreached_hook_resources {
            let writer = true;
            to releases_unused_resources_after_the_writer_has_failed { equal(Retention { operation_failed: true, receiver_pending: false, root_retained: false, cleared_root_removed: true }) }
            when the_reader_fails_before_legacy_classification { let writer = false; to releases_unused_resources_after_the_reader_has_failed { equal(Retention { operation_failed: true, receiver_pending: false, root_retained: false, cleared_root_removed: true }) } }
        }
    }
}

#[cfg(test)]
mod metadata_directory_specs {
    use super::*;
    use crate::tests::{run_ntex, temp_site_root};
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
        let root = temp_site_root("long_artifact_identity");
        let options = LeptosOptions::builder()
            .output_name("long_identity")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let segment = format!("P{}", "a".repeat(249));
        let first = format!("/{segment}");
        let response = ResponseOptions::default();
        response.set_status(StatusCode::CREATED);
        write_static_route(&options, Some(response), &first, "first-body".into())
            .await
            .map_err(|error| error.to_string())?;
        let read_path = match alias {
            Alias::Exact => root.join(format!("{segment}.html")),
            Alias::Encoded => static_path(&options, &format!("/%50{}", "a".repeat(249))).unwrap(),
            Alias::DifferentName => {
                let second = format!("/Q{}", "a".repeat(249));
                let response = ResponseOptions::default();
                response.set_status(StatusCode::ACCEPTED);
                write_static_route(&options, Some(response), &second, "second-body".into())
                    .await
                    .map_err(|error| error.to_string())?;
                static_path(&options, &second).unwrap()
            }
        };
        let (mut file, parts) =
            read_paired_static_file(&root, &read_path).map_err(|error| error.to_string())?;
        let mut body = String::new();
        file.read_to_string(&mut body).unwrap();
        let metadata_count = fs::read_dir(root.join(METADATA_DIRECTORY))
            .map_err(|error| error.to_string())?
            .count();
        Ok((body, parts.and_then(|p| p.status), metadata_count))
    }
    lets_expect! {
        expect(run_ntex(publication_identity(alias))) as the_long_artifact_identity {
            let alias = Alias::Exact;
            to reads_the_published_snapshot { equal(Ok(("first-body".into(), Some(StatusCode::CREATED), 1))) }
            when the_url_uses_percent_encoding { let alias = Alias::Encoded; to reads_the_same_snapshot { equal(Ok(("first-body".into(), Some(StatusCode::CREATED), 1))) } }
            when another_long_filename_is_published { let alias = Alias::DifferentName; to keeps_the_snapshots_distinct { equal(Ok(("second-body".into(), Some(StatusCode::ACCEPTED), 2))) } }
        }
    }
}

#[cfg(test)]
mod unused_hook_scope_specs {
    use super::*;
    use crate::tests::temp_site_root;
    use lets_expect::*;
    #[derive(Clone, Copy)]
    enum Stage {
        Publication,
        Legacy,
        Reopen,
    }
    fn released_on_exit(stage: Stage, unwind: bool) -> (bool, bool) {
        let root = temp_site_root("unused_hook_scope");
        let path = root.to_path_buf();
        let callback_root = root.clone();
        let hook: Box<dyn FnOnce() -> io::Result<()> + Send> = Box::new(move || {
            drop(callback_root);
            Ok(())
        });
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _registration = match stage {
                Stage::Publication => test_hooks::on_publication(path.clone(), hook),
                Stage::Legacy => test_hooks::on_legacy_read(path.clone(), hook),
                Stage::Reopen => test_hooks::on_reopen(path.clone(), hook),
            };
            if unwind {
                panic!("controlled fixture unwind before callback");
            }
        }));
        drop(root);
        let released = !path.exists();
        // Ensure a failed mutation cannot leave resources in the process registry.
        match stage {
            Stage::Publication => test_hooks::after_metadata(&path).unwrap(),
            Stage::Legacy => test_hooks::after_legacy_classification(&path).unwrap(),
            Stage::Reopen => test_hooks::before_reopen(&path).unwrap(),
        }
        (outcome.is_err(), released)
    }
    lets_expect! {
        expect(released_on_exit(stage, unwind)) as unused_static_hook_scope {
            let stage = Stage::Publication;
            let unwind = false;
            to releases_callback_captures { equal((false, true)) }
            when the_scope_unwinds { let unwind = true; to releases_callback_captures { equal((true, true)) } }
            when the_hook_precedes_a_legacy_read {
                let stage = Stage::Legacy;
                to releases_callback_captures { equal((false, true)) }
                when the_scope_unwinds { let unwind = true; to releases_callback_captures { equal((true, true)) } }
            }
            when the_hook_precedes_regenerated_file_reopen {
                let stage = Stage::Reopen;
                to releases_callback_captures { equal((false, true)) }
                when the_scope_unwinds { let unwind = true; to releases_callback_captures { equal((true, true)) } }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod publication_namespace_specs {
    use super::*;
    use crate::tests::{run_ntex, temp_site_root};
    use lets_expect::*;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[derive(Clone, Copy)]
    enum Names {
        ShortCase,
        LongCase,
        #[cfg(target_os = "macos")]
        Unicode,
        #[cfg(target_os = "macos")]
        ShortThenLong,
        #[cfg(target_os = "macos")]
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
                #[cfg(target_os = "macos")]
                Self::Unicode => ("é".repeat(125), "e\u{301}".repeat(125)),
                #[cfg(target_os = "macos")]
                Self::ShortThenLong => ("é".repeat(110), "e\u{301}".repeat(110)),
                #[cfg(target_os = "macos")]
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
        let (mut file, parts) =
            read_paired_static_file(root, &root.join(format!("{segment}.html")))?;
        let mut body = String::new();
        file.read_to_string(&mut body)?;
        Ok((body, parts.and_then(|parts| parts.status)))
    }
    async fn publish(options: &LeptosOptions, segment: &str, first: bool) -> io::Result<()> {
        let response = ResponseOptions::default();
        response.set_status(if first {
            StatusCode::CREATED
        } else {
            StatusCode::ACCEPTED
        });
        write_static_route(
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
        let root = temp_site_root("publication_namespace");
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
        expect(run_ntex(successive_publications(names))) as successive_static_publications {
            let names = Names::ShortCase;
            to preserves_the_filesystems_name_identity { equal(Ok(())) }
            when the_names_need_bounded_metadata {
                let names = Names::LongCase;
                to preserves_the_filesystems_name_identity { equal(Ok(())) }
            }
        }
    }
    #[cfg(target_os = "macos")]
    lets_expect! {
        expect(run_ntex(successive_publications(names))) as unicode_static_publications {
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
        let root = temp_site_root("static_symlink_replacement");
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
        expect(run_ntex(replace_symlink(hard_link))) as publishing_over_a_final_symlink {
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
    use crate::tests::{run_ntex, temp_site_root};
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
            test_hooks::on_publication(
                path.clone(),
                Box::new(|| {
                    emit("metadata");
                    let mut line = String::new();
                    let read = std::io::stdin().read_line(&mut line)?;
                    if read == 0 {
                        return Err(io::Error::other(
                            "parent ended before releasing publication",
                        ));
                    }
                    Ok(())
                }),
            )
        });
        let probe_root = root.clone();
        let _digest = (!paused).then(|| {
            test_hooks::on_digest(
                path,
                Box::new(move || {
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
                }),
            )
        });
        let options = LeptosOptions::builder()
            .output_name("publication_process")
            .site_root(root)
            .build();
        emit("ready");
        run_ntex(async move {
            let response = ResponseOptions::default();
            response.set_status(if paused {
                StatusCode::CREATED
            } else {
                StatusCode::ACCEPTED
            });
            write_static_route(
                &options,
                Some(response),
                &format!("/{segment}"),
                if paused { "first-body" } else { "second-body" }.into(),
            )
            .await
        })?;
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
        let root = temp_site_root("publication_process");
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
            run_ntex(
                async move { write_static_route(&options, None, &route, "old-body".into()).await },
            )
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
            let (mut file, parts) =
                read_paired_static_file(&root, &root.join(format!("{segment}.html")))?;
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
        let root = temp_site_root("publication_killed");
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
            run_ntex(
                async move { write_static_route(&options, None, &route, "old-body".into()).await },
            )
            .map_err(|error| error.to_string())?;
        }
        let mut killed = Worker::start(&root, &segment, true);
        killed.event("ready");
        // The paused publisher has staged its HTML and published its metadata.
        killed.event("metadata");
        let next = Worker::start(&root, &segment, false);
        next.event("ready");
        // Its digest hook reports before it waits for the scratch lock.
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
                let result = crate::tests::run_ntex_expecting_panics(panics, async move {
                    match futures::future::select(Box::pin(task()), cancelled).await {
                        futures::future::Either::Left((result, _)) => result,
                        futures::future::Either::Right(_) => false,
                    }
                });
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
        let root = crate::tests::temp_site_root("waiter_registration");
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
            options.clone(),
            "/waiter".into(),
            app.clone(),
            context.clone(),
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
                    options,
                    "/waiter".into(),
                    app,
                    context,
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
        crate::tests::run_ntex(async move {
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
        let root = crate::tests::temp_site_root("subscription_completion");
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
                    second_options,
                    "/eof".into(),
                    second_app,
                    || {},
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
                    options,
                    "/eof".into(),
                    app,
                    || {},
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
        let root = crate::tests::temp_site_root("unused_static_template");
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
            options.clone(),
            "/capture".into(),
            app,
            context,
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
                options,
                "/capture".into(),
                app,
                || {},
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
        crate::tests::run_ntex(async {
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
        let root = crate::tests::temp_site_root("abandoned_render_arrival");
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
                policy.bind(&runtime).unwrap();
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
            options.clone(),
            "/abandoned".into(),
            first_app,
            first_context,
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
                    options,
                    "/abandoned".into(),
                    app,
                    || {},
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
        crate::tests::run_ntex(async move {
            ntex::time::timeout(ntex::time::Millis(5000), arrive_during_abandonment(slots))
                .await
                .expect("arrival during abandonment must progress")
        })
    }

    fn bounded_eof() -> (bool, usize) {
        crate::tests::run_ntex(async {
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
#[cfg(all(test, unix))]
mod work_key_specs;
