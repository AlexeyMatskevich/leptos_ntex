//! Opt-in storage and process-local static work admission.

use super::{StaticRuntime, blocking, storage, work::Report};
use crate::fs_boundary::{RootKey, SiteRoot};
use crate::request::RequestAccessError;
use futures::task::AtomicWaker;
use or_poisoned::OrPoisoned;
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    fmt, io,
    path::Path,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

pub use storage::{StaticStorageError, StaticStorageLimits};

/// Optional process-local limits. Clones of one [`StaticRoutePolicy`] share
/// these counters; independently opened policies have independent counters.
///
/// A static generation is governed by the policy bound for the `site_root`
/// of the cache miss or the page of
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// that started it, and by no policy when none is bound for that
/// `site_root`. A caller that joins the generation
/// counts against the policy that governs it, not against the policy its
/// own `site_root` resolves to.
///
/// A limit left at `None` bounds nothing, and no limit bounds a generation
/// that no policy governs. A cache miss of a page that has no generation
/// open starts one for its path, also for a path that the prerendered
/// parameters of its route do not list, unless it is refused. When the
/// route declares regeneration, the generation keeps the regeneration
/// streams that it installs, and the reactive scope of the render that
/// installed them, until the streams end or the generation ends; a render
/// whose status is 4xx or 5xx installs them as a published render does.
/// Such a render is not published and leaves the stored page of its path as
/// it was. When the path has no stored page, or the HTML of its stored page
/// does not match the digest that the metadata of the page records, a
/// request of the path after the render is a cache miss again, which a
/// render of the page answers unless it is refused; when the read of the
/// stored page returns the page, that page answers the requests of the
/// path.
/// [`with_subscriptions`](Self::with_subscriptions) bounds the
/// regeneration streams.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticWorkLimits {
    renders: Option<u64>,
    subscriptions: Option<u64>,
    waiters: Option<u64>,
}

impl StaticWorkLimits {
    /// Creates limits with no numerical defaults.
    pub const fn new() -> Self {
        Self {
            renders: None,
            subscriptions: None,
            waiters: None,
        }
    }
    /// Bounds simultaneous static renders, including their disk publication.
    pub const fn with_renders(mut self, maximum: u64) -> Self {
        self.renders = Some(maximum);
        self
    }
    /// Bounds live regeneration streams, rather than just route subscriptions.
    /// A static generation reserves a unit for each stream its route declares
    /// when it is created, and is not created when they do not fit. The unit
    /// of an installed stream returns when the stream ends; every unit
    /// returns when the generation ends.
    pub const fn with_subscriptions(mut self, maximum: u64) -> Self {
        self.subscriptions = Some(maximum);
        self
    }
    /// Bounds callers awaiting a static render. Cached reads need no permit.
    /// A caller counts against the policy that governs the generation it
    /// starts or joins (see [`StaticWorkLimits`]), from then until the
    /// generation hands it the result or it stops waiting.
    pub const fn with_waiters(mut self, maximum: u64) -> Self {
        self.waiters = Some(maximum);
        self
    }
    /// Returns the active render limit.
    pub const fn renders(self) -> Option<u64> {
        self.renders
    }
    /// Returns the regeneration stream limit.
    pub const fn subscriptions(self) -> Option<u64> {
        self.subscriptions
    }
    /// Returns the pending caller limit.
    pub const fn waiters(self) -> Option<u64> {
        self.waiters
    }
}

/// A static policy could not be installed or a static operation was refused.
///
/// The `Display` of a variant that wraps an error writes the text of that
/// error, and its `source` is the `source` of that error.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum StaticPolicyError {
    /// A failure of the storage of static pages; [`StaticStorageError`]
    /// gives which.
    Storage(StaticStorageError),
    /// A process-local resource has no remaining capacity.
    WorkCapacity {
        /// Resource whose permits are exhausted.
        resource: &'static str,
        /// Configured maximum for this resource.
        limit: u64,
    },
    /// A runtime has started generating into the site root without a policy.
    AlreadyStarted,
    /// A runtime is already bound to a different handle.
    ConflictingPolicy,
    /// The static generation of a page, or the resolution of the paths of a
    /// route, gave the caller no outcome; the text is the message of the
    /// error.
    Render(String),
    /// The adapter writes no listing for the path of the static route, as
    /// the rustdoc of [`generate_route_list`](crate::generate_route_list)
    /// gives. The paths of the route are not resolved.
    UnlistedRoute,
    /// A request scope was not available to the static work;
    /// [`RequestAccessError`] gives which.
    Request(RequestAccessError),
    /// A blocking step of the adapter did not complete: its blocking task
    /// panicked or its thread pool stopped.
    Blocking {
        /// The step, as the message names it.
        step: &'static str,
    },
    /// The resolved path cannot name the file of a static page, or is not
    /// the target of a request.
    InvalidPath,
}

impl StaticPolicyError {
    /// Whether the refusal is a capacity condition that clears on its own
    /// (HTTP 503).
    pub(super) fn is_admission(&self) -> bool {
        match self {
            Self::Storage(error) => error.is_capacity(),
            Self::WorkCapacity { .. } => true,
            Self::AlreadyStarted
            | Self::ConflictingPolicy
            | Self::Render(_)
            | Self::UnlistedRoute
            | Self::Request(_)
            | Self::Blocking { .. }
            | Self::InvalidPath => false,
        }
    }
}
/// A [`StaticPolicyError`] converts from a [`StaticStorageError`]:
///
/// ```no_run
/// use leptos_ntex_unofficial::{StaticPolicyError, StaticStorageError};
/// let _error: StaticPolicyError = StaticStorageError::Busy.into();
/// ```
///
/// and not from a `&str`:
///
/// ```compile_fail
/// use leptos_ntex_unofficial::{StaticPolicyError, StaticStorageError};
/// let _error: StaticPolicyError = "text".into();
/// ```
///
/// or a `String`:
///
/// ```compile_fail
/// use leptos_ntex_unofficial::{StaticPolicyError, StaticStorageError};
/// let _error: StaticPolicyError = String::from("text").into();
/// ```
#[cfg(doctest)]
pub struct PolicyErrorConversions;

impl fmt::Display for StaticPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(error) => error.fmt(f),
            Self::WorkCapacity { resource, limit } => {
                write!(f, "static {resource} capacity exhausted (limit {limit})")
            }
            Self::AlreadyStarted => f.write_str("static runtime has already started"),
            Self::ConflictingPolicy => f.write_str("static runtime already has a different policy"),
            Self::Render(error) => f.write_str(error),
            Self::UnlistedRoute => f.write_str("the adapter writes no listing for the route path"),
            Self::Request(error) => error.fmt(f),
            Self::Blocking { step } => super::Incomplete { step }.fmt(f),
            Self::InvalidPath => f.write_str("invalid static route path"),
        }
    }
}
impl std::error::Error for StaticPolicyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Storage(error) => error.source(),
            Self::Request(error) => error.source(),
            Self::WorkCapacity { .. }
            | Self::AlreadyStarted
            | Self::ConflictingPolicy
            | Self::Render(_)
            | Self::UnlistedRoute
            | Self::Blocking { .. }
            | Self::InvalidPath => None,
        }
    }
}
impl From<StaticStorageError> for StaticPolicyError {
    fn from(value: StaticStorageError) -> Self {
        Self::Storage(value)
    }
}
impl From<super::Incomplete> for StaticPolicyError {
    fn from(incomplete: super::Incomplete) -> Self {
        Self::Blocking {
            step: incomplete.step,
        }
    }
}
impl StaticPolicyError {
    /// The error of static work that `cause` stopped: [`Self::Request`] with
    /// [`RequestAccessError::Closed`] for a closed scope, and [`Self::Render`]
    /// with the message of the place that `panicked` gives for a panic.
    pub(crate) fn stopped(cause: crate::owner::Stopped, panicked: impl FnOnce() -> String) -> Self {
        match cause {
            crate::owner::Stopped::ScopeClosed => Self::Request(RequestAccessError::Closed),
            crate::owner::Stopped::Panicked => Self::Render(panicked()),
        }
    }
}
impl From<crate::entry::NotEntered> for StaticPolicyError {
    fn from(refusal: crate::entry::NotEntered) -> Self {
        match refusal {
            crate::entry::NotEntered::Scope(error) => Self::Request(error),
            crate::entry::NotEntered::Target => Self::InvalidPath,
        }
    }
}

#[derive(Debug)]
struct PolicyInner {
    storage: storage::Storage,
    renders: Arc<PermitPool>,
    subscriptions: Arc<PermitPool>,
    waiters: Arc<PermitPool>,
}

/// Shared opt-in limits for one static site root.
///
/// Currently, installing an opt-in storage policy requires Unix.
///
/// Open this once per process and clone it for every application serving the
/// root. Storage limits are persisted and must match in every cooperating
/// process. Work counters are shared only by clones of this handle. Independent
/// and overlapping managed roots are unsupported. Install a policy only while
/// no publisher uses an overlapping, different root. Publishers using exactly
/// the same root are coordinated during installation. Existing artifacts are
/// counted and never evicted.
///
/// Bind listings or their generator before the root starts generating: a
/// binding is scoped to its site root, so one runtime can serve
/// several managed roots. Read hits do not take permits or the root
/// publication lock. Publication uses logical named file bytes, not physical
/// disk usage or application/SSR memory; noncooperating writers are outside the
/// limit contract.
#[derive(Clone, Debug)]
pub struct StaticRoutePolicy(Arc<PolicyInner>);

impl StaticRoutePolicy {
    /// Installs the storage policy into the directory for `root` that the
    /// section "Static routes and deployment" of the crate documentation
    /// names, and validates its immutable storage policy. Missing directories
    /// and the stable control file may be created even if installation
    /// subsequently fails. Existing data is not removed.
    ///
    /// The installation is blocking work. Inside a running ntex System it runs
    /// on a thread other than the one that polls the future. Where no ntex
    /// System runs, it runs on the thread that polls the future, and
    /// `futures::executor::block_on` can await the future there.
    ///
    /// # Errors
    ///
    /// [`StaticPolicyError::AlreadyStarted`] while a runtime of this process
    /// that started generating into the site root of `root` without a policy
    /// lives; [`StaticPolicyError::Storage`] with the error of the storage;
    /// and [`StaticPolicyError::Blocking`] with the message `static policy
    /// installation did not complete: its blocking task panicked or its thread
    /// pool stopped` when a panic unwinds out of the installation, inside a
    /// running ntex System and where no ntex System runs.
    ///
    /// The installation does not wait for the `.leptos-static-policy.lock` of
    /// the site root: when it comes to take that lock while another holder
    /// has it, the error of the storage is [`StaticStorageError::Busy`]. It
    /// comes to that lock only after it has found no such runtime, so
    /// `AlreadyStarted` is returned whether or not another holder has the
    /// lock, and so is the error of a step that precedes the lock.
    pub async fn open(
        root: impl AsRef<Path>,
        storage: StaticStorageLimits,
        work: StaticWorkLimits,
    ) -> Result<Self, StaticPolicyError> {
        let root = root.as_ref().to_path_buf();
        let storage = blocking("static policy installation", move || {
            installed(&root, storage, crate::platform::MANAGED_STORAGE)
        })
        .await??;
        Ok(Self(Arc::new(PolicyInner {
            storage,
            renders: PermitPool::new("renders", work.renders),
            subscriptions: PermitPool::new("subscriptions", work.subscriptions),
            waiters: PermitPool::new("waiters", work.waiters),
        })))
    }

    /// Binds this policy for its site root on every runtime behind `routes`,
    /// or on none of them when one refuses it. An empty `routes` names no
    /// runtime: the call binds nothing and returns `Ok`.
    ///
    /// # Errors
    ///
    /// A runtime where another handle is bound for that root refuses with
    /// [`StaticPolicyError::ConflictingPolicy`], and a runtime that started
    /// generating into that root without a policy refuses with
    /// [`StaticPolicyError::AlreadyStarted`]; the handle that is bound is not
    /// refused, also after the runtime has started generating into the root.
    /// When runtimes behind `routes` refuse it with different errors, the call
    /// returns one of those errors, and which one is unspecified.
    pub fn configure_routes(
        &self,
        routes: &[crate::routes::NtexRouteListing],
    ) -> Result<(), StaticPolicyError> {
        self.bind(routes.iter().map(|route| &route.runtime))
    }

    /// Binds this policy for its site root on the runtime of `generator`,
    /// with the outcome that [`configure_routes`](Self::configure_routes)
    /// has for a listing of that runtime.
    ///
    /// # Errors
    ///
    /// Those of [`configure_routes`](Self::configure_routes) for a listing of
    /// that runtime.
    pub fn configure_generator(
        &self,
        generator: &super::StaticRouteGenerator,
    ) -> Result<(), StaticPolicyError> {
        self.bind([&generator.1])
    }

    /// Binds this policy for its site root on each of `runtimes`, or on none
    /// of them when one refuses it.
    pub(super) fn bind<'a>(
        &self,
        runtimes: impl IntoIterator<Item = &'a Arc<StaticRuntime>>,
    ) -> Result<(), StaticPolicyError> {
        let mut runtimes = runtimes.into_iter().collect::<Vec<_>>();
        runtimes.sort_unstable_by_key(|runtime| Arc::as_ptr(runtime));
        runtimes.dedup_by_key(|runtime| Arc::as_ptr(runtime));
        let mut guards = runtimes
            .iter()
            .map(|runtime| {
                #[cfg(test)]
                let _ = crate::checkpoint::blocking(
                    crate::checkpoint::BlockingStep::PolicyRuntimeLocking,
                    crate::checkpoint::Key::address(&***runtime),
                );
                runtime.policy.lock().or_poisoned()
            })
            .collect::<Vec<_>>();
        for guard in &guards {
            guard.check(self)?;
        }
        for guard in &mut guards {
            guard.bind(self);
        }
        Ok(())
    }
    /// The key of the site root this policy governs.
    pub(super) fn key(&self) -> RootKey {
        RootKey::of_root(self.0.storage.root())
    }
    pub(super) fn storage(&self) -> &storage::Storage {
        &self.0.storage
    }
    /// A render slot now, or the refusal; see [`PermitPool::take_or_queue`]
    /// for the slots that return while tickets wait.
    pub(super) fn render(&self) -> Result<Permit, Refusal> {
        self.0.renders.acquire(1)
    }
    /// A render slot now, or a place in the queue for one; `wake` is woken
    /// when the queue hands the place a slot. See
    /// [`PermitPool::take_or_queue`].
    pub(super) fn render_or_queue(&self, wake: &Arc<AtomicWaker>) -> Taken {
        self.0.renders.take_or_queue(wake)
    }
    /// A render slot, once the queue hands one over.
    #[cfg(all(test, unix))]
    pub(super) async fn wait_for_render(&self) -> Permit {
        let wake = Arc::new(AtomicWaker::new());
        let mut ticket = match self.render_or_queue(&wake) {
            Taken::Permit(slot) => return slot,
            Taken::Queued { ticket, .. } => ticket,
            Taken::Refused(refusal) => panic!("no render slot to wait for: {refusal}"),
        };
        std::future::poll_fn(|cx| {
            wake.register(cx.waker());
            ticket
                .redeem()
                .map_or(std::task::Poll::Pending, std::task::Poll::Ready)
        })
        .await
    }
    pub(super) fn subscribe(&self, amount: usize) -> Result<Permit, Refusal> {
        self.0
            .subscriptions
            .acquire(u64::try_from(amount).unwrap_or(u64::MAX))
    }
    pub(super) fn waiter(&self) -> Result<Permit, Refusal> {
        self.0.waiters.acquire(1)
    }
    /// The waiting and stream units in use.
    #[cfg(test)]
    pub(super) fn units_in_use(&self) -> (u64, u64) {
        (self.0.waiters.lock().used, self.0.subscriptions.lock().used)
    }
    /// The render slots in use, including the slots handed to waiting
    /// tickets.
    #[cfg(test)]
    pub(super) fn renders_in_use(&self) -> u64 {
        self.0.renders.lock().used
    }
    /// The pools of the units that [`StaticWorkLimits`] bound, each with the
    /// resource that its refusals name.
    #[cfg(all(test, unix))]
    pub(super) fn work_pools(&self) -> Vec<(&'static str, Arc<PermitPool>)> {
        // Every field is named, so a field added to the policy does not
        // compile until it is listed here; the storage limits are not a work
        // pool.
        let PolicyInner {
            storage: _,
            renders,
            subscriptions,
            waiters,
        } = &*self.0;
        [renders, subscriptions, waiters]
            .into_iter()
            .map(|pool| (pool.resource, pool.clone()))
            .collect()
    }
}

/// The uses of site roots by this process, by the [`RootKey`] of the root:
/// generation that runtimes started into the root without a policy, each
/// counted by an [`UnmanagedLease`], and installations of a policy into it,
/// each counted by an [`InstallLease`]. A root without either use has no
/// entry.
static ROOT_USES: LazyLock<Mutex<HashMap<RootKey, RootUse>>> = LazyLock::new(Mutex::default);

#[derive(Debug, Default)]
struct RootUse {
    unmanaged: usize,
    installing: usize,
}

fn root_uses() -> MutexGuard<'static, HashMap<RootKey, RootUse>> {
    ROOT_USES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends one use of `root` that `count` selects, and the entry of the root
/// with its last use.
fn end_use(root: &RootKey, count: fn(&mut RootUse) -> &mut usize) {
    end_use_in(&mut root_uses(), root, count);
}

/// [`end_use`] in `uses`, the map that [`root_uses`] locked.
#[allow(
    clippy::mutable_key_type,
    reason = "a RootKey hashes and compares by the address of its site root"
)]
fn end_use_in(
    uses: &mut HashMap<RootKey, RootUse>,
    root: &RootKey,
    count: fn(&mut RootUse) -> &mut usize,
) {
    if let Some(entry) = uses.get_mut(root) {
        *count(entry) -= 1;
        if entry.unmanaged == 0 && entry.installing == 0 {
            uses.remove(root);
        }
    }
}

/// A runtime started generating into the site root of its key without a
/// policy. The entry of that runtime for the root holds it, so it ends
/// when the runtime is dropped.
#[derive(Debug)]
struct UnmanagedLease(RootKey);

impl UnmanagedLease {
    /// The lease of `root`, or [`StaticStorageError::BindingRequired`] while
    /// an [`InstallLease`] of `root` lives.
    fn take(root: &RootKey) -> Result<Self, StaticPolicyError> {
        let mut uses = root_uses();
        let entry = uses.entry(root.clone()).or_default();
        if entry.installing != 0 {
            return Err(StaticStorageError::BindingRequired.into());
        }
        entry.unmanaged += 1;
        Ok(Self(root.clone()))
    }
}

impl Drop for UnmanagedLease {
    fn drop(&mut self) {
        end_use(&self.0, |entry| &mut entry.unmanaged);
    }
}

/// An installation of a policy into the site root of its key runs; it
/// ends when it is dropped.
#[derive(Debug)]
pub(super) struct InstallLease(RootKey);

impl InstallLease {
    /// The lease of `root`, or [`StaticPolicyError::AlreadyStarted`] while
    /// an [`UnmanagedLease`] of `root` lives.
    pub(super) fn take(root: &Arc<SiteRoot>) -> Result<Self, StaticPolicyError> {
        let root = RootKey::of_root(root);
        let mut uses = root_uses();
        let entry = uses.entry(root.clone()).or_default();
        if entry.unmanaged != 0 {
            return Err(StaticPolicyError::AlreadyStarted);
        }
        entry.installing += 1;
        Ok(Self(root))
    }

    /// The site root of the lease.
    pub(super) fn root(&self) -> &Arc<SiteRoot> {
        self.0.root()
    }
}

/// The error of [`installed`] inside [`SiteRoot::made`].
struct Installing(StaticPolicyError);

impl From<io::Error> for Installing {
    fn from(error: io::Error) -> Self {
        Self(StaticStorageError::from(error).into())
    }
}

/// Installs the storage policy `limits` into the site root that
/// [`SiteRoot::made`] gives for `root`, with the [`InstallLease`] of that
/// root as its claim, and with a precheck that refuses with
/// [`StaticStorageError::UnsupportedPlatform`] when `supported` is not set
/// and otherwise runs `storage::unmanaged_above` with
/// [`StaticStorageError::UnsupportedRoot`]. [`StaticRoutePolicy::open`]
/// passes [`crate::platform::MANAGED_STORAGE`]. Blocking I/O.
pub(super) fn installed(
    root: &Path,
    limits: StaticStorageLimits,
    supported: bool,
) -> Result<storage::Storage, StaticPolicyError> {
    let (_, lease) = SiteRoot::made(
        root,
        |existing, missing| {
            if !supported {
                return Err(Installing(StaticStorageError::UnsupportedPlatform.into()));
            }
            storage::unmanaged_above(existing, missing, StaticStorageError::UnsupportedRoot)
                .map_err(|error| Installing(error.into()))
        },
        |root| InstallLease::take(root).map_err(Installing),
    )
    .map_err(|Installing(error)| error)?;
    #[cfg(test)]
    crate::checkpoint::blocking(
        crate::checkpoint::BlockingStep::PolicyStorageOpening,
        crate::checkpoint::Key::path(root),
    )
    .map_err(StaticStorageError::from)?;
    Ok(storage::Storage::open(&lease, limits)?)
}

impl Drop for InstallLease {
    fn drop(&mut self) {
        end_use(&self.0, |entry| &mut entry.installing);
    }
}

/// What one runtime holds for the site roots it has an entry for, keyed by
/// the [`RootKey`] of the root: the policy bound for the root, or the lease
/// of generation into it without a policy. Two applications or tests that
/// share a runtime but publish into different roots never observe each
/// other's entries.
#[derive(Debug, Default)]
pub(super) struct PolicyState {
    roots: HashMap<RootKey, RootState>,
}

/// What a runtime holds for a site root that it has an entry for.
#[derive(Debug)]
enum RootState {
    /// The policy bound for the root.
    Bound(StaticRoutePolicy),
    /// The runtime started generating into the root without a policy.
    Unmanaged(#[allow(dead_code, reason = "held for its drop")] UnmanagedLease),
}
impl PolicyState {
    fn check(&self, policy: &StaticRoutePolicy) -> Result<(), StaticPolicyError> {
        match self.roots.get(&policy.key()) {
            None => Ok(()),
            Some(RootState::Bound(current)) if Arc::ptr_eq(&current.0, &policy.0) => Ok(()),
            Some(RootState::Bound(_)) => Err(StaticPolicyError::ConflictingPolicy),
            Some(RootState::Unmanaged(_)) => Err(StaticPolicyError::AlreadyStarted),
        }
    }
    fn bind(&mut self, policy: &StaticRoutePolicy) {
        self.roots
            .insert(policy.key(), RootState::Bound(policy.clone()));
    }
    /// The policy bound for the site root of `root`, for generation into it.
    /// For a root without an entry, takes the [`UnmanagedLease`] of `root`;
    /// when that is refused, the error is the refusal and no entry is left.
    pub(super) fn start(
        &mut self,
        root: &RootKey,
    ) -> Result<Option<StaticRoutePolicy>, StaticPolicyError> {
        let state = match self.roots.entry(root.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(RootState::Unmanaged(UnmanagedLease::take(root)?)),
        };
        Ok(match state {
            RootState::Bound(policy) => Some(policy.clone()),
            RootState::Unmanaged(_) => None,
        })
    }
}

/// The units of a pool in use and the tickets that wait for one, in the
/// order of [`PermitPool::take_or_queue`].
#[derive(Debug, Default)]
struct PoolState {
    /// Units taken, including the units handed to tickets.
    used: u64,
    /// The number of the next ticket.
    next: u64,
    /// The tickets that wait for a unit, in the order they queued.
    queue: VecDeque<Queued>,
    /// The tickets handed a unit that they have not redeemed yet.
    granted: Vec<u64>,
    /// An episode of refusals is open, as [`Refusal`] says.
    refusing: bool,
}

#[derive(Debug)]
struct Queued {
    ticket: u64,
    wake: Arc<AtomicWaker>,
}

impl PoolState {
    /// Returns `amount` units in the order of [`PermitPool::take_or_queue`].
    /// The wakers of the tickets handed a unit come back, to be woken once
    /// the pool lock is released.
    fn give_back(&mut self, amount: u64) -> Vec<Arc<AtomicWaker>> {
        let mut handed = Vec::new();
        let mut left = amount;
        while left > 0 {
            let Some(next) = self.queue.pop_front() else {
                break;
            };
            self.granted.push(next.ticket);
            handed.push(next.wake);
            left -= 1;
        }
        if left > 0 {
            self.refusing = false;
        }
        self.used = self.used.saturating_sub(left);
        handed
    }
}

#[derive(Debug)]
pub(super) struct PermitPool {
    resource: &'static str,
    limit: Option<u64>,
    state: Mutex<PoolState>,
}
impl PermitPool {
    fn new(resource: &'static str, limit: Option<u64>) -> Arc<Self> {
        Arc::new(Self {
            resource,
            limit,
            state: Mutex::new(PoolState::default()),
        })
    }
    /// Refuses a unit; the refusal opens an episode when none is open.
    fn refuse(&self, state: &mut PoolState) -> Refusal {
        Refusal {
            resource: self.resource,
            limit: self.limit.unwrap_or(u64::MAX),
            opens_episode: !std::mem::replace(&mut state.refusing, true),
        }
    }
    /// A poisoned lock is used as it is: a pool keeps admitting and counting
    /// its units after a thread panicked while it held the lock.
    fn lock(&self) -> MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Takes `amount` units, or nothing when that many are not free.
    fn take(self: &Arc<Self>, state: &mut PoolState, amount: u64) -> Option<Permit> {
        let next = state.used.checked_add(amount)?;
        if self.limit.is_some_and(|limit| next > limit) {
            return None;
        }
        state.used = next;
        Some(Permit {
            pool: self.clone(),
            amount,
        })
    }
    /// Takes `amount` units now, or refuses.
    fn acquire(self: &Arc<Self>, amount: u64) -> Result<Permit, Refusal> {
        let mut state = self.lock();
        self.take(&mut state, amount)
            .ok_or_else(|| self.refuse(&mut state))
    }
    /// One unit of this pool, if one is left.
    #[cfg(all(test, unix))]
    pub(super) fn acquire_one(self: &Arc<Self>) -> Result<Permit, Refusal> {
        self.acquire(1)
    }
    /// Takes one unit now, or queues a ticket for one when no unit is free; one
    /// acquisition of the pool lock decides which. A pool whose limit is zero
    /// refuses instead: it has no unit to wait for. Queueing refuses nobody;
    /// [`Ticket::redeem_or_refuse`] says whom a queued ticket refuses.
    ///
    /// Units go to waiting tickets in the order the tickets queued: a unit
    /// that returns while a ticket waits is handed to the ticket that has
    /// waited longest and stays in use, and a unit that returns while no
    /// ticket waits is freed. So while a ticket waits no unit is free. A
    /// ticket keeps its place until it is dropped, and returns its unit if
    /// it is dropped after the unit was handed to it.
    fn take_or_queue(self: &Arc<Self>, wake: &Arc<AtomicWaker>) -> Taken {
        let mut state = self.lock();
        match self.take(&mut state, 1) {
            Some(permit) => Taken::Permit(permit),
            None if self.limit == Some(0) => Taken::Refused(self.refuse(&mut state)),
            None => {
                let ticket = state.next;
                state.next = state.next.wrapping_add(1);
                state.queue.push_back(Queued {
                    ticket,
                    wake: wake.clone(),
                });
                Taken::Queued {
                    ticket: Ticket {
                        pool: self.clone(),
                        number: ticket,
                    },
                }
            }
        }
    }
}

/// What [`PermitPool::take_or_queue`] gave.
#[derive(Debug)]
pub(super) enum Taken {
    Permit(Permit),
    /// No unit was free: `ticket` holds a place in the queue.
    Queued {
        ticket: Ticket,
    },
    Refused(Refusal),
}

/// A unit a pool refused a caller: what the caller receives, and whether the
/// refusal opens an episode of refusals. An episode opens with the first
/// refusal while none is open and closes when a unit returns to the pool and
/// is not handed to a waiting ticket, so each episode is reported once. A
/// ticket that queues refuses nobody and opens no episode.
#[derive(Debug)]
pub(super) struct Refusal {
    resource: &'static str,
    limit: u64,
    opens_episode: bool,
}

impl Refusal {
    /// What the refused caller receives.
    pub(super) fn error(&self) -> StaticPolicyError {
        StaticPolicyError::WorkCapacity {
            resource: self.resource,
            limit: self.limit,
        }
    }
    /// The report of the episode this refusal opens, if it opens one.
    pub(super) fn report(&self) -> Option<Report> {
        self.opens_episode.then_some(Report::CapacityExhausted {
            resource: self.resource,
            limit: self.limit,
        })
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error().fmt(f)
    }
}

/// A place in the queue of a pool. Dropping it leaves the queue, or returns
/// the unit the queue handed it.
#[derive(Debug)]
pub(super) struct Ticket {
    pool: Arc<PermitPool>,
    number: u64,
}

impl Ticket {
    /// The unit, once the queue has handed this ticket one; the ticket is
    /// spent then, and dropping it returns nothing.
    pub(super) fn redeem(&mut self) -> Option<Permit> {
        let mut state = self.pool.lock();
        self.take_granted(&mut state)
    }
    /// The unit, once the queue has handed this ticket one, as
    /// [`Ticket::redeem`] takes it; until then, the refusal of a caller that
    /// does not wait while this ticket does, since no unit of the pool is
    /// free then. One acquisition of the pool lock decides which, so a
    /// ticket handed a unit refuses nobody and opens no episode.
    pub(super) fn redeem_or_refuse(&mut self) -> Result<Permit, Refusal> {
        let mut state = self.pool.lock();
        self.take_granted(&mut state)
            .ok_or_else(|| self.pool.refuse(&mut state))
    }
    fn take_granted(&self, state: &mut PoolState) -> Option<Permit> {
        let granted = state
            .granted
            .iter()
            .position(|&ticket| ticket == self.number)?;
        state.granted.swap_remove(granted);
        Some(Permit {
            pool: self.pool.clone(),
            amount: 1,
        })
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let wakes = {
            let mut state = self.pool.lock();
            match state
                .granted
                .iter()
                .position(|&ticket| ticket == self.number)
            {
                Some(granted) => {
                    state.granted.swap_remove(granted);
                    state.give_back(1)
                }
                None => {
                    state.queue.retain(|queued| queued.ticket != self.number);
                    Vec::new()
                }
            }
        };
        for wake in wakes {
            wake.wake();
        }
    }
}

#[derive(Debug)]
pub(super) struct Permit {
    pool: Arc<PermitPool>,
    amount: u64,
}
impl Permit {
    /// Splits off one unit, if any is left.
    pub(super) fn take_one(&mut self) -> Option<Self> {
        self.split(1)
    }
    /// Returns every unit beyond `units` to the pool.
    pub(super) fn keep(&mut self, units: u64) {
        drop(self.split(self.amount.saturating_sub(units)));
    }
    /// Splits off `amount` units, if that many are left.
    fn split(&mut self, amount: u64) -> Option<Self> {
        self.amount = self.amount.checked_sub(amount)?;
        Some(Self {
            pool: self.pool.clone(),
            amount,
        })
    }
}
impl Drop for Permit {
    /// Returns the units by [`PoolState::give_back`].
    fn drop(&mut self) {
        let wakes = self.pool.lock().give_back(self.amount);
        for wake in wakes {
            wake.wake();
        }
    }
}

#[cfg(test)]
#[path = "policy_specs.rs"]
mod specs;
