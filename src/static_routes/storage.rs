//! Cooperating-process admission for the static publication transaction.

use super::policy::{Covered, InstallLease, StaticPolicyError};
use crate::fs_boundary::{
    Anchor, FileLock, LockEntryError, LockError, LockMode, Probe, SiteRoot, open_lock_entry,
};
use cap_std::fs::Dir;
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fmt, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{Arc, Mutex},
};

const CONTROL: &str = ".leptos-static-policy.lock";
const RECORD_LEN: usize = 40;
const GENERATION_OFFSET: u64 = 32;
const MAGIC: &[u8; 8] = b"LNTXST02";

/// Optional bounds for named files and entries below one static site root.
///
/// Logical bytes count each regular file entry, including assets, hard links,
/// old artifacts and crash remnants. They do not measure physical disk blocks
/// or open files that have been unlinked. Entries include files, directories,
/// symlinks and special files; the root directory itself is excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticStorageLimits {
    logical_file_bytes: Option<u64>,
    namespace_entries: Option<u64>,
}
impl StaticStorageLimits {
    /// Creates a policy with no numerical limits.
    pub const fn new() -> Self {
        Self {
            logical_file_bytes: None,
            namespace_entries: None,
        }
    }
    /// Bounds logical named regular-file bytes, including publication staging.
    pub const fn with_logical_file_bytes(mut self, maximum: u64) -> Self {
        self.logical_file_bytes = Some(maximum);
        self
    }
    /// Bounds descendant namespace entries, including locks and staging files.
    pub const fn with_namespace_entries(mut self, maximum: u64) -> Self {
        self.namespace_entries = Some(maximum);
        self
    }
    /// Returns the logical byte limit, if configured.
    pub const fn logical_file_bytes(self) -> Option<u64> {
        self.logical_file_bytes
    }
    /// Returns the namespace entry limit, if configured.
    pub const fn namespace_entries(self) -> Option<u64> {
        self.namespace_entries
    }
}

/// Storage policy validation or publication admission failed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum StaticStorageError {
    /// Another cooperating operation holds an incompatible root lock while a
    /// policy is being installed. Publication waits for such holders instead.
    Busy,
    /// The complete publication peak would exceed a configured bound.
    LimitExceeded {
        /// The bounded resource that would be exceeded.
        resource: &'static str,
        /// The configured maximum.
        limit: u64,
        /// The accounted publication peak.
        required: u64,
    },
    /// This root already has a different immutable policy.
    PolicyMismatch,
    /// A publisher must bind the policy that is installed for its
    /// destination; a runtime that starts generating into a site root
    /// without a policy while that root is the last one that a running
    /// installation by
    /// [`StaticRoutePolicy::open`](crate::StaticRoutePolicy::open) of this
    /// process took gets this error at that start.
    BindingRequired,
    /// The persistent control record is malformed or has an unknown version.
    InvalidPolicy,
    /// The root identity or overlapping scope cannot be supported.
    UnsupportedRoot,
    /// Bounded storage is not implemented on this platform.
    UnsupportedPlatform,
    /// A filesystem operation failed; the original kind and message are kept.
    Io(Arc<io::Error>),
    /// Resource accounting exceeded the range of a u64.
    Overflow,
}
impl StaticStorageError {
    /// Whether the failure is a capacity condition that later work can clear,
    /// rather than a configuration or filesystem fault.
    pub(super) fn is_capacity(&self) -> bool {
        matches!(self, Self::Busy | Self::LimitExceeded { .. })
    }
}
impl fmt::Display for StaticStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("static storage publication is busy"),
            Self::LimitExceeded {
                resource,
                limit,
                required,
            } => write!(
                f,
                "static storage {resource} limit {limit} would require {required}"
            ),
            Self::PolicyMismatch => {
                f.write_str("static storage policy does not match the installed policy")
            }
            Self::BindingRequired => {
                f.write_str("static publication requires the installed storage policy")
            }
            Self::InvalidPolicy => f.write_str("invalid static storage policy record"),
            Self::UnsupportedRoot => f.write_str("unsupported or overlapping static storage root"),
            Self::UnsupportedPlatform => {
                f.write_str("bounded static storage is not implemented on this platform")
            }
            Self::Io(error) => error.fmt(f),
            Self::Overflow => f.write_str("static storage accounting overflow"),
        }
    }
}
impl std::error::Error for StaticStorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(&**error),
            _ => None,
        }
    }
}
impl PartialEq for StaticStorageError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Io(a), Self::Io(b)) => a.kind() == b.kind() && a.to_string() == b.to_string(),
            (
                Self::LimitExceeded {
                    resource: a,
                    limit: b,
                    required: c,
                },
                Self::LimitExceeded {
                    resource: x,
                    limit: y,
                    required: z,
                },
            ) => (a, b, c) == (x, y, z),
            (Self::Busy, Self::Busy)
            | (Self::PolicyMismatch, Self::PolicyMismatch)
            | (Self::BindingRequired, Self::BindingRequired)
            | (Self::InvalidPolicy, Self::InvalidPolicy)
            | (Self::UnsupportedRoot, Self::UnsupportedRoot)
            | (Self::UnsupportedPlatform, Self::UnsupportedPlatform)
            | (Self::Overflow, Self::Overflow) => true,
            _ => false,
        }
    }
}
impl Eq for StaticStorageError {}
impl From<io::Error> for StaticStorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(Arc::new(error))
    }
}
impl From<LockEntryError> for StaticStorageError {
    fn from(error: LockEntryError) -> Self {
        match error {
            // A record must live in a private regular file: writing it through
            // a link would grow every alias at once and could leave this root.
            LockEntryError::NotRegular | LockEntryError::Aliased => Self::InvalidPolicy,
            LockEntryError::Io(error) => error.into(),
        }
    }
}
impl From<LockError> for StaticStorageError {
    fn from(error: LockError) -> Self {
        match error {
            LockError::WouldBlock => Self::Busy,
            LockError::Io(error) => error.into(),
        }
    }
}

/// The persistent control record: immutable limits plus a publication
/// generation that cooperating processes bump around every managed
/// publication, so that a cached inventory is valid exactly while nobody else
/// has published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    limits: StaticStorageLimits,
    generation: u64,
}

fn encode(limits: StaticStorageLimits) -> [u8; RECORD_LEN] {
    let mut bytes = [0; RECORD_LEN];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8] = u8::from(limits.logical_file_bytes.is_some());
    bytes[9] = u8::from(limits.namespace_entries.is_some());
    bytes[16..24].copy_from_slice(&limits.logical_file_bytes.unwrap_or(0).to_le_bytes());
    bytes[24..32].copy_from_slice(&limits.namespace_entries.unwrap_or(0).to_le_bytes());
    bytes
}
fn decode(bytes: &[u8]) -> Result<Record, StaticStorageError> {
    if bytes.len() != RECORD_LEN
        || &bytes[..8] != MAGIC
        || bytes[8] > 1
        || bytes[9] > 1
        || bytes[10..16] != [0; 6]
    {
        return Err(StaticStorageError::InvalidPolicy);
    }
    let field = |range: std::ops::Range<usize>| {
        bytes[range]
            .try_into()
            .map(u64::from_le_bytes)
            .map_err(|_| StaticStorageError::InvalidPolicy)
    };
    let bytes_value = field(16..24)?;
    let entries_value = field(24..32)?;
    let generation = field(32..40)?;
    if (bytes[8] == 0 && bytes_value != 0) || (bytes[9] == 0 && entries_value != 0) {
        return Err(StaticStorageError::InvalidPolicy);
    }
    Ok(Record {
        limits: StaticStorageLimits {
            logical_file_bytes: (bytes[8] == 1).then_some(bytes_value),
            namespace_entries: (bytes[9] == 1).then_some(entries_value),
        },
        generation,
    })
}
fn read_record(file: &mut fs::File) -> Result<Option<Record>, StaticStorageError> {
    match file.metadata()?.len() {
        0 => Ok(None),
        length if length == RECORD_LEN as u64 => {
            file.seek(SeekFrom::Start(0))?;
            let mut bytes = [0; RECORD_LEN];
            file.read_exact(&mut bytes)?;
            decode(&bytes).map(Some)
        }
        _ => Err(StaticStorageError::InvalidPolicy),
    }
}
/// The publication generation in the control record of the site root at
/// `root`.
#[cfg(test)]
pub(super) fn generation(root: &Path) -> Result<u64, StaticStorageError> {
    let mut file = fs::File::open(root.join(CONTROL))?;
    let record = read_record(&mut file)?.ok_or(StaticStorageError::InvalidPolicy)?;
    Ok(record.generation)
}
fn write_generation(file: &mut fs::File, generation: u64) -> io::Result<()> {
    // Visibility to cooperating processes goes through the shared page cache;
    // durability is irrelevant, since every process restarts with an empty cache.
    file.seek(SeekFrom::Start(GENERATION_OFFSET))?;
    file.write_all(&generation.to_le_bytes())
}

fn open_control(anchor: Anchor<'_>, create: bool) -> Result<fs::File, StaticStorageError> {
    Ok(open_lock_entry(anchor, Path::new(CONTROL), create)?)
}
fn lock_control(
    file: fs::File,
    mode: LockMode,
    wait: bool,
) -> Result<FileLock, StaticStorageError> {
    Ok(FileLock::acquire(file, mode, wait)?)
}

/// Whether the directory at `anchor` carries an installed policy record.
/// Only search permission on an ambient ancestor is required.
fn active_policy(anchor: Anchor<'_>) -> Result<bool, StaticStorageError> {
    #[cfg(test)]
    if let Anchor::Ambient(path) = anchor {
        crate::checkpoint::observed(
            crate::checkpoint::Observed::ControlProbedByPath,
            crate::checkpoint::Key::path(path),
        );
    }
    let file = match open_lock_entry(anchor, Path::new(CONTROL), false) {
        Err(error) if error.is_not_found() => return Ok(false),
        result => result?,
    };
    let mut control = lock_control(file, LockMode::Shared, true)?;
    Ok(read_record(control.file_mut())?.is_some())
}
/// Whether any directory above `path` carries a policy.
fn ancestor_policy(path: &Path) -> Result<bool, StaticStorageError> {
    for ancestor in path.ancestors().skip(1) {
        if active_policy(Anchor::Ambient(ancestor))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The `precheck` of [`SiteRoot::resolve_or_create`] for a site root that
/// a policy is installed in or that a publisher without a policy writes
/// into: `overlap` when a directory above the root carries a policy,
/// looked for in `existing`, when `missing` names the directories of the
/// root that do not exist, and in each directory above `existing`. It runs
/// before a directory of the root is made, so a refused root takes no
/// entry inside a managed directory.
fn unmanaged_above(
    existing: &Path,
    missing: &[OsString],
    overlap: StaticStorageError,
) -> Result<(), StaticStorageError> {
    if (!missing.is_empty() && active_policy(Anchor::Ambient(existing))?)
        || ancestor_policy(existing)?
    {
        return Err(overlap);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cached {
    generation: u64,
    usage: Usage,
}
#[derive(Debug)]
struct StorageInner {
    root: Arc<SiteRoot>,
    limits: StaticStorageLimits,
    // The site inventory as of `generation`. Valid while the record still
    // carries that generation, that is while no cooperating process has begun
    // or finished another managed publication.
    cached: Mutex<Option<Cached>>,
}
#[derive(Clone, Debug)]
pub(super) struct Storage(Arc<StorageInner>);
impl Storage {
    /// Installs the policy `limits` into the site root that
    /// [`InstallLease::resolve`] of `lease` gives for `root`.
    pub(super) fn open(
        lease: &mut InstallLease,
        root: &Path,
        limits: StaticStorageLimits,
    ) -> Result<Self, StaticPolicyError> {
        Self::open_on(crate::platform::MANAGED_STORAGE, lease, root, limits)
    }
    /// [`Storage::open`] when `supported` is set; otherwise
    /// [`StaticPolicyError::Storage`] with
    /// [`StaticStorageError::UnsupportedPlatform`], returned before an entry is
    /// created. [`Storage::open`] passes [`crate::platform::MANAGED_STORAGE`].
    fn open_on(
        supported: bool,
        lease: &mut InstallLease,
        path: &Path,
        limits: StaticStorageLimits,
    ) -> Result<Self, StaticPolicyError> {
        #[cfg(test)]
        crate::checkpoint::blocking(
            crate::checkpoint::BlockingStep::PolicyStorageOpening,
            crate::checkpoint::Key::path(path),
        )
        .map_err(StaticStorageError::from)?;
        if !supported {
            return Err(StaticStorageError::UnsupportedPlatform.into());
        }
        let root = lease.resolve(path, |existing, missing| {
            unmanaged_above(existing, missing, StaticStorageError::UnsupportedRoot)
        })?;
        #[cfg(test)]
        crate::checkpoint::blocking(
            crate::checkpoint::BlockingStep::PolicyRootCovered,
            crate::checkpoint::Key::path(path),
        )
        .map_err(StaticStorageError::from)?;
        Ok(Self::install(&root, limits)?)
    }
    /// Installs the policy `limits` into the site root of `root`.
    fn install(
        root: &Covered<'_>,
        limits: StaticStorageLimits,
    ) -> Result<Self, StaticStorageError> {
        let root = root.root().clone();
        let dir = root.dir();
        // Installation must not wait behind a publisher: a stalled lease
        // (for example a descriptor inherited by a fork) would otherwise
        // hang startup silently. Publication itself waits, see coordinate.
        let mut control = lock_control(
            open_control(Anchor::Capability(dir), true)?,
            LockMode::Exclusive,
            false,
        )?;
        let previous = read_record(control.file_mut())?;
        if previous.is_some_and(|previous| previous.limits != limits) {
            return Err(StaticStorageError::PolicyMismatch);
        }
        let mut usage = inventory(dir)?;
        if previous.is_none() {
            usage.bytes = add(usage.bytes, RECORD_LEN as u64)?;
        }
        check_limits(usage, limits)?;
        let generation = match previous {
            Some(previous) => previous.generation,
            None => {
                control.file_mut().write_all(&encode(limits))?;
                control.file_mut().sync_all()?;
                crate::platform::sync_dir(dir)?;
                0
            }
        };
        Ok(Self(Arc::new(StorageInner {
            root,
            limits,
            cached: Mutex::new(Some(Cached { generation, usage })),
        })))
    }
    /// The site root of the policy.
    pub(super) fn root(&self) -> &Arc<SiteRoot> {
        &self.0.root
    }
    pub(super) fn cached(&self, generation: u64) -> Option<Usage> {
        (*self
            .0
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
        .filter(|cached| cached.generation == generation)
        .map(|cached| cached.usage)
    }
    fn remember(&self, cached: Option<Cached>) {
        *self
            .0
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = cached;
    }
}

/// What a change of the site root adds to its inventory and removes from
/// it, counted as [`inventory`] counts entries and bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Effect {
    added: Usage,
    removed: Usage,
}
impl Effect {
    /// No change.
    pub(super) const NONE: Self = Self {
        added: Usage {
            bytes: 0,
            entries: 0,
        },
        removed: Usage {
            bytes: 0,
            entries: 0,
        },
    };
    /// One entry made, with `bytes` bytes.
    pub(super) const fn made(bytes: u64) -> Self {
        Self {
            added: Usage { bytes, entries: 1 },
            ..Self::NONE
        }
    }
    /// `bytes` bytes written into an entry that is there.
    pub(super) const fn written(bytes: u64) -> Self {
        Self {
            added: Usage { bytes, entries: 0 },
            ..Self::NONE
        }
    }
    /// One entry removed, with `bytes` bytes.
    pub(super) const fn removed(bytes: u64) -> Self {
        Self {
            removed: Usage { bytes, entries: 1 },
            ..Self::NONE
        }
    }
    /// This effect and then `other`; `None` past the range of a u64.
    fn and(self, other: Self) -> Option<Self> {
        let sum = |a: Usage, b: Usage| {
            Some(Usage {
                bytes: a.bytes.checked_add(b.bytes)?,
                entries: a.entries.checked_add(b.entries)?,
            })
        };
        Some(Self {
            added: sum(self.added, other.added)?,
            removed: sum(self.removed, other.removed)?,
        })
    }
}

/// The changes that one publication made to its site root, which the
/// operations that make them record.
#[derive(Debug)]
pub(super) struct Ledger(Cell<Option<Effect>>);
impl Ledger {
    /// A ledger of no changes.
    pub(super) fn new() -> Self {
        Self(Cell::new(Some(Effect::NONE)))
    }
    /// Records `result`, the result of an operation that changes the site
    /// root, and returns it: for `Ok`, the effect that `effect` gives for
    /// its value is added to the changes. For `Err`, or when the sum leaves
    /// the range of a u64, the ledger no longer knows the changes, and stays
    /// so.
    pub(super) fn record<T>(
        &self,
        result: io::Result<T>,
        effect: impl FnOnce(&T) -> Effect,
    ) -> io::Result<T> {
        let changes = match &result {
            Ok(value) => self.0.get().and_then(|changes| changes.and(effect(value))),
            Err(_) => None,
        };
        self.0.set(changes);
        result
    }
    /// `base` with the changes; `None` when the ledger does not know them
    /// or the result leaves the range of a u64.
    fn applied_to(&self, base: Usage) -> Option<Usage> {
        let changes = self.0.get()?;
        Some(Usage {
            bytes: base
                .bytes
                .checked_add(changes.added.bytes)?
                .checked_sub(changes.removed.bytes)?,
            entries: base
                .entries
                .checked_add(changes.added.entries)?
                .checked_sub(changes.removed.entries)?,
        })
    }
}

pub(super) struct PublicationGuard {
    // Logical ownership ends explicitly, even if another process inherited an fd.
    control: RefCell<FileLock>,
    root: Arc<SiteRoot>,
    storage: Option<Storage>,
    generation: Cell<u64>,
    // The inventory as of the generation that `coordinate` read, before the
    // publication changed the root.
    base: Cell<Option<Usage>>,
    // Whether the publication moved the generation before it changed the root.
    announced: Cell<bool>,
}
/// Takes the root publication lease of the site root at `root`: exclusive
/// for a bound publisher, whose admission accounts the whole site, shared
/// for an unlimited one. Publication runs on the blocking pool, so
/// incompatible holders are awaited rather than refused; concurrent renders
/// serialize only at their publication step.
///
/// A bound publisher takes the site root that [`SiteRoot::resolve`] gives
/// for `root`, and is refused with [`StaticStorageError::UnsupportedRoot`]
/// unless it is the site root of `storage`. An unlimited one takes the site
/// root that [`SiteRoot::resolve_or_create`] gives for `root`, refused with
/// [`StaticStorageError::BindingRequired`] when a directory above the root
/// carries a policy.
pub(super) fn coordinate(
    root: &Path,
    storage: Option<&Storage>,
) -> Result<PublicationGuard, StaticStorageError> {
    let root = if let Some(storage) = storage {
        // The ancestors of a bound root were checked at installation and
        // cannot become managed afterwards: an ancestor installation finds
        // this root's record.
        let root = SiteRoot::resolve(root)?;
        if !Arc::ptr_eq(&root, storage.root()) {
            return Err(StaticStorageError::UnsupportedRoot);
        }
        root
    } else {
        SiteRoot::resolve_or_create(root, |existing, missing| {
            unmanaged_above(existing, missing, StaticStorageError::BindingRequired)
        })?
    };
    let dir = root.dir();
    let mode = if storage.is_some() {
        LockMode::Exclusive
    } else {
        LockMode::Shared
    };
    let mut control = lock_control(open_control(Anchor::Capability(dir), true)?, mode, true)?;
    let record = read_record(control.file_mut())?;
    let generation = match (storage, record) {
        (Some(storage), Some(record)) if record.limits == storage.0.limits => record.generation,
        (Some(_), _) => return Err(StaticStorageError::PolicyMismatch),
        (None, Some(_)) => return Err(StaticStorageError::BindingRequired),
        (None, None) => 0,
    };
    Ok(PublicationGuard {
        control: RefCell::new(control),
        root,
        storage: storage.cloned(),
        generation: Cell::new(generation),
        base: Cell::new(None),
        announced: Cell::new(false),
    })
}
impl PublicationGuard {
    /// The site root of the publication.
    pub(super) fn site_root(&self) -> &Arc<SiteRoot> {
        &self.root
    }
    #[cfg(test)]
    pub(super) fn dir(&self) -> &Dir {
        self.root.dir()
    }
    #[cfg(test)]
    pub(super) fn control_file(&self) -> fs::File {
        self.control
            .borrow_mut()
            .file_mut()
            .try_clone()
            .expect("control descriptor clone")
    }
    /// Accounts the complete publication peak of `file`, whose directories
    /// `probe` looked up, against the bound limits, over the inventory of
    /// the site root changed by `ledger`, or checks that an unlimited
    /// destination is not managed.
    pub(super) fn admit(
        &self,
        probe: &Probe,
        file: &crate::path::Relative,
        html_bytes: u64,
        metadata_bytes: u64,
        ledger: &Ledger,
    ) -> Result<(), StaticStorageError> {
        // Unlimited publishers need only inspect their destination ancestry
        // inside this root; the root's own ancestors were checked when it was
        // resolved. Managed scans detect an installed descendant policy
        // instead.
        let Some(storage) = &self.storage else {
            for dir in self.root.ancestry(probe)? {
                if active_policy(Anchor::Capability(&dir))? {
                    return Err(StaticStorageError::BindingRequired);
                }
            }
            return Ok(());
        };
        let name = file
            .as_path()
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no name"))?;
        let missing_parents =
            u64::try_from(probe.missing.len()).map_err(|_| StaticStorageError::Overflow)?;
        let dir = &probe.deepest;
        let total = match self.base()?.and_then(|base| ledger.applied_to(base)) {
            Some(usage) => usage,
            None => inventory(self.root.dir())?,
        };
        let mut usage = total;
        usage.bytes = add(add(usage.bytes, html_bytes)?, metadata_bytes)?;
        let name = Path::new(name);
        let mut entries = add(missing_parents, 2)?;
        if missing_parents != 0 {
            // Scratch lock, publication lock and the metadata directory.
            entries = add(entries, 3)?;
        } else {
            entries = add(entries, missing_entry(dir, &super::lock_name(name))?)?;
            entries = add(
                entries,
                missing_entry(dir, Path::new(super::PUBLICATION_LOCK))?,
            )?;
            entries = add(
                entries,
                missing_entry(dir, Path::new(super::METADATA_DIRECTORY))?,
            )?;
        }
        usage.entries = add(usage.entries, entries)?;
        check_limits(usage, storage.0.limits)?;
        // Announce the publication before creating files: a process that
        // crashes here leaves a generation no cache matches, so every
        // cooperating publisher re-scans the remnants.
        if !self.announced.get() {
            self.bump()?;
        }
        Ok(())
    }
    /// The inventory of the site root as of the generation that
    /// [`coordinate`] read: the inventory that the storage keeps at that
    /// generation, or else an inventory of the site root taken at the first
    /// call, which the storage then keeps at that generation. `None` for a
    /// publisher without a policy.
    fn base(&self) -> Result<Option<Usage>, StaticStorageError> {
        let Some(storage) = &self.storage else {
            return Ok(None);
        };
        if let Some(base) = self.base.get() {
            return Ok(Some(base));
        }
        let generation = self.generation.get();
        let base = match storage.cached(generation) {
            Some(usage) => usage,
            None => {
                let usage = inventory(self.root.dir())?;
                storage.remember(Some(Cached { generation, usage }));
                usage
            }
        };
        self.base.set(Some(base));
        Ok(Some(base))
    }
    /// Before the admission of a bound publisher, runs `find`, which must not
    /// change the root, and, when it finds something, announces the publication
    /// as [`PublicationGuard::admit`] does before it creates files, and only
    /// then runs `reclaim` on what `find` found, so a change that `reclaim`
    /// makes is announced as `StorageInner::cached` requires even when
    /// `reclaim` then fails or its process ends before it returns. An unlimited
    /// publisher gets `None` without running either, so a destination of it
    /// inside a directory that a policy manages is refused by its admission,
    /// and the files staged there stay in place.
    pub(super) fn reclaim_before_admission<F, T>(
        &self,
        find: impl FnOnce() -> io::Result<Option<F>>,
        reclaim: impl FnOnce(F) -> io::Result<T>,
    ) -> Result<Option<T>, StaticStorageError> {
        if self.storage.is_none() {
            return Ok(None);
        }
        let Some(found) = find()? else {
            return Ok(None);
        };
        self.base()?;
        self.bump()?;
        let reclaimed = reclaim(found)?;
        Ok(Some(reclaimed))
    }
    fn bump(&self) -> Result<(), StaticStorageError> {
        let next = add(self.generation.get(), 1)?;
        write_generation(self.control.borrow_mut().file_mut(), next)?;
        self.generation.set(next);
        self.announced.set(true);
        Ok(())
    }
    /// Ends the accounting of a publication that moved the generation by
    /// moving it again: the storage keeps at the new generation what
    /// [`Ledger::applied_to`] gives for `ledger` over the inventory that
    /// [`PublicationGuard::base`] took, or no inventory when that gives none
    /// or the generation cannot move again. A publisher without a policy, or
    /// a publication that did not move the generation, changes nothing here.
    pub(super) fn settle(&self, ledger: &Ledger) {
        let Some(storage) = &self.storage else {
            return;
        };
        if !self.announced.get() {
            return;
        }
        let usage = self.base.get().and_then(|base| ledger.applied_to(base));
        let cached = match (usage, self.bump()) {
            (Some(usage), Ok(())) => Some(Cached {
                generation: self.generation.get(),
                usage,
            }),
            _ => None,
        };
        storage.remember(cached);
    }
}
fn missing_entry(dir: &Dir, path: &Path) -> Result<u64, StaticStorageError> {
    match dir.symlink_metadata(path) {
        Ok(_) => Ok(0),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(1),
        Err(error) => Err(error.into()),
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub(super) bytes: u64,
    pub(super) entries: u64,
}
fn add(a: u64, b: u64) -> Result<u64, StaticStorageError> {
    a.checked_add(b).ok_or(StaticStorageError::Overflow)
}
fn check_limits(usage: Usage, limits: StaticStorageLimits) -> Result<(), StaticStorageError> {
    for (resource, required, limit) in [
        ("logical file bytes", usage.bytes, limits.logical_file_bytes),
        ("namespace entries", usage.entries, limits.namespace_entries),
    ] {
        if let Some(limit) = limit
            && required > limit
        {
            return Err(StaticStorageError::LimitExceeded {
                resource,
                limit,
                required,
            });
        }
    }
    Ok(())
}
fn charge(usage: &mut Usage, metadata: &cap_std::fs::Metadata) -> Result<(), StaticStorageError> {
    usage.entries = add(usage.entries, 1)?;
    if metadata.is_file() {
        usage.bytes = add(usage.bytes, metadata.len())?;
    }
    Ok(())
}
/// Every entry below `root`, refusing a managed descendant.
pub(super) fn inventory(root: &Dir) -> Result<Usage, StaticStorageError> {
    #[cfg(test)]
    crate::checkpoint::observed(
        crate::checkpoint::Observed::InventoryTaken,
        crate::checkpoint::Key::address(root),
    );
    let mut usage = Usage::default();
    let mut directories = vec![root.entries()?];
    while let Some(entries) = directories.last_mut() {
        let Some(entry) = entries.next() else {
            directories.pop();
            continue;
        };
        let entry = entry?;
        let metadata = entry.metadata()?;
        charge(&mut usage, &metadata)?;
        if metadata.is_dir() {
            let dir = entry.open_dir()?;
            if active_policy(Anchor::Capability(&dir))? {
                return Err(StaticStorageError::UnsupportedRoot);
            }
            directories.push(dir.entries()?);
        }
    }
    Ok(usage)
}
#[cfg(test)]
#[path = "storage_specs.rs"]
mod specs;
