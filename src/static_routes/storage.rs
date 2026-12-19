//! Cooperating-process admission for the static publication transaction.

use super::policy::InstallLease;
use crate::fs_boundary::{
    Anchor, FileLock, LockEntryError, LockMode, Opened, Probe, SiteRoot, open_existing_lock_entry,
    open_lock_entry,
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

/// A failure of the storage of static pages.
///
/// The `Display` of [`Io`](Self::Io) writes the text of its `io::Error`, and
/// its `source` is the `source` of that error; matching the variant gives the
/// `io::Error`.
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
    /// A publisher bound to a policy found no control file, or an empty one,
    /// in a site root whose directory has not been removed, as after the file
    /// was removed or its record was truncated. Nothing is published and no
    /// control file is made. Install the policy with
    /// [`StaticRoutePolicy::open`](crate::StaticRoutePolicy::open) before
    /// publishing into that root.
    PolicyNotInstalled,
    /// A publisher must bind the policy that is installed for its
    /// destination; a runtime that starts generating into a site root
    /// without a policy while a running installation by
    /// [`StaticRoutePolicy::open`](crate::StaticRoutePolicy::open) of this
    /// process holds that site root gets this error at that start.
    BindingRequired,
    /// The persistent control record is malformed or has an unknown version.
    InvalidPolicy,
    /// The root identity or overlapping scope cannot be supported.
    UnsupportedRoot,
    /// Bounded storage is not implemented on this platform.
    UnsupportedPlatform,
    /// A filesystem operation failed. The kind of the original error is kept.
    /// Its message is kept too, except where the adapter writes its own:
    /// when a temporary file that an earlier publication left cannot be
    /// removed, the message names the file and ends with the original one;
    /// when the temporary name of a page is taken by an entry that is not a
    /// regular file, the message names the entry instead.
    Io(Arc<io::Error>),
    /// Resource accounting exceeded the range of a u64.
    Overflow,
    /// The metadata record of a page would be longer than the most bytes
    /// that a metadata record holds, so the page is not published.
    MetadataTooLarge {
        /// The most bytes that a metadata record holds.
        limit: u64,
        /// The length of the metadata record of the page.
        required: u64,
    },
}
impl StaticStorageError {
    /// Whether the failure is a capacity condition that later work can clear.
    pub(super) fn is_capacity(&self) -> bool {
        match self {
            Self::LimitExceeded { .. } => true,
            Self::Busy
            | Self::PolicyMismatch
            | Self::PolicyNotInstalled
            | Self::BindingRequired
            | Self::InvalidPolicy
            | Self::UnsupportedRoot
            | Self::UnsupportedPlatform
            | Self::Io(_)
            | Self::Overflow
            | Self::MetadataTooLarge { .. } => false,
        }
    }
}
impl fmt::Display for StaticStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str(
                "another holder has the control file of the static site root that a policy is being installed in",
            ),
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
            Self::PolicyNotInstalled => f.write_str(
                "no static storage policy is installed in the site root of the publication",
            ),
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
            Self::MetadataTooLarge { limit, required } => write!(
                f,
                "static page metadata record of {required} bytes exceeds the limit of {limit} bytes"
            ),
        }
    }
}
impl std::error::Error for StaticStorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => error.source(),
            Self::Busy
            | Self::LimitExceeded { .. }
            | Self::PolicyMismatch
            | Self::PolicyNotInstalled
            | Self::BindingRequired
            | Self::InvalidPolicy
            | Self::UnsupportedRoot
            | Self::UnsupportedPlatform
            | Self::Overflow
            | Self::MetadataTooLarge { .. } => None,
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
            (
                Self::MetadataTooLarge {
                    limit: a,
                    required: b,
                },
                Self::MetadataTooLarge {
                    limit: x,
                    required: y,
                },
            ) => (a, b) == (x, y),
            (Self::Busy, Self::Busy)
            | (Self::PolicyMismatch, Self::PolicyMismatch)
            | (Self::PolicyNotInstalled, Self::PolicyNotInstalled)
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
            LockEntryError::NotRegular => Self::InvalidPolicy,
            LockEntryError::Io(error) => error.into(),
        }
    }
}

/// The persistent control record: immutable limits plus its [`Version`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    limits: StaticStorageLimits,
    version: Version,
}
/// The mark of one writing of a record by [`Storage::open`], which tells a
/// record written after a loss of the record from the lost one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Installation([u8; 6]);
impl Installation {
    /// A mark from the random keys of the standard hasher, the process and
    /// the time, so that a forked child does not repeat its parent.
    fn mint() -> Self {
        use std::hash::BuildHasher;
        #[allow(
            clippy::disallowed_methods,
            reason = "the time is a part of the mark, so that a forked child does not repeat its parent"
        )]
        let hash = std::hash::RandomState::new()
            .hash_one((std::process::id(), std::time::SystemTime::now()))
            .to_le_bytes();
        let mut mark = [0; 6];
        mark.copy_from_slice(&hash[..6]);
        Self(mark)
    }
}
/// The installation of a record and the publication generation that
/// cooperating processes bump around every managed publication, so that an
/// inventory kept for a version is valid exactly while the record carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Version {
    installation: Installation,
    generation: u64,
}
impl Version {
    fn next(self) -> Result<Self, StaticStorageError> {
        Ok(Self {
            generation: add(self.generation, 1)?,
            ..self
        })
    }
}

fn encode(limits: StaticStorageLimits, installation: Installation) -> [u8; RECORD_LEN] {
    let mut bytes = [0; RECORD_LEN];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[8] = u8::from(limits.logical_file_bytes.is_some());
    bytes[9] = u8::from(limits.namespace_entries.is_some());
    bytes[10..16].copy_from_slice(&installation.0);
    bytes[16..24].copy_from_slice(&limits.logical_file_bytes.unwrap_or(0).to_le_bytes());
    bytes[24..32].copy_from_slice(&limits.namespace_entries.unwrap_or(0).to_le_bytes());
    bytes
}
fn decode(bytes: &[u8]) -> Result<Record, StaticStorageError> {
    if bytes.len() != RECORD_LEN || &bytes[..8] != MAGIC || bytes[8] > 1 || bytes[9] > 1 {
        return Err(StaticStorageError::InvalidPolicy);
    }
    let installation = bytes[10..16]
        .try_into()
        .map(Installation)
        .map_err(|_| StaticStorageError::InvalidPolicy)?;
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
        version: Version {
            installation,
            generation,
        },
    })
}
#[allow(
    clippy::disallowed_methods,
    reason = "the length of the record is read under the lock, after the status that the open read"
)]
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
    let record = read_record(&mut file)?.ok_or(StaticStorageError::PolicyNotInstalled)?;
    Ok(record.version.generation)
}
/// The [`Version`] in the control record of the site root at `root`.
#[cfg(test)]
pub(super) fn version(root: &Path) -> Result<Version, StaticStorageError> {
    let mut file = fs::File::open(root.join(CONTROL))?;
    let record = read_record(&mut file)?.ok_or(StaticStorageError::PolicyNotInstalled)?;
    Ok(record.version)
}
fn write_generation(file: &mut fs::File, generation: u64) -> io::Result<()> {
    // Visibility to cooperating processes goes through the shared page cache;
    // durability is irrelevant, since every process restarts with an empty cache.
    file.seek(SeekFrom::Start(GENERATION_OFFSET))?;
    file.write_all(&generation.to_le_bytes())
}

fn open_control(anchor: Anchor<'_>, create: bool) -> Result<Opened, StaticStorageError> {
    Ok(open_lock_entry(anchor, Path::new(CONTROL), create)?)
}
/// The control file of the site root `dir`, opened without making it and
/// locked exclusively, with its record; `None` when
/// [`open_existing_lock_entry`] gives none or the file is empty.
fn installed_record(dir: &Dir) -> Result<Option<(FileLock, Record)>, StaticStorageError> {
    let opened = open_existing_lock_entry(Anchor::Capability(dir), Path::new(CONTROL))?;
    let Some(entry) = opened else {
        return Ok(None);
    };
    let mut control = FileLock::acquire(entry, LockMode::Exclusive)?;
    Ok(read_record(control.file_mut())?.map(|record| (control, record)))
}

/// Whether the directory at `anchor` is managed by a policy. It opens the
/// control file of the directory without creating it, which gives `false`
/// when the file does not exist, and then takes the shared lock of the
/// opened file with [`FileLock::try_acquire`]: `true` when that gives
/// `None`, and with the lock the result of [`read_record`] for the file,
/// with a record as `true`. Only search permission on an ambient ancestor is
/// required.
fn active_policy(anchor: Anchor<'_>) -> Result<bool, StaticStorageError> {
    #[cfg(test)]
    if let Anchor::Ambient(path) = anchor {
        crate::checkpoint::observed(
            crate::checkpoint::Observed::ControlProbedByPath,
            crate::checkpoint::Key::path(path),
        );
    }
    let entry = match open_lock_entry(anchor, Path::new(CONTROL), false) {
        Err(error) if error.is_not_found() => return Ok(false),
        result => result?,
    };
    let Some(mut control) = FileLock::try_acquire(entry, LockMode::Shared)? else {
        return Ok(true);
    };
    Ok(read_record(control.file_mut())?.is_some())
}
/// Whether [`active_policy`] holds for a directory above `path`.
fn ancestor_policy(path: &Path) -> Result<bool, StaticStorageError> {
    for ancestor in path.ancestors().skip(1) {
        if active_policy(Anchor::Ambient(ancestor))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The `precheck` for a site root that a policy is installed in or that a
/// generation without a policy writes into:
/// `overlap` when [`active_policy`] holds for `existing`, when `missing`
/// names the directories of the root that do not exist, or for a directory
/// above `existing`. It runs before a
/// directory of the root is made, so a refused root takes no entry inside
/// a managed directory.
pub(super) fn unmanaged_above(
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
    version: Version,
    usage: Usage,
}
#[derive(Debug)]
struct StorageInner {
    root: Arc<SiteRoot>,
    limits: StaticStorageLimits,
    // The site inventory as of `version`. Valid while the record still
    // carries that version, that is while no cooperating process has begun
    // or finished another managed publication and the record was not lost.
    cached: Mutex<Option<Cached>>,
}
#[derive(Clone, Debug)]
pub(super) struct Storage(Arc<StorageInner>);
impl Storage {
    /// Installs the policy `limits` into the site root of `lease`.
    pub(super) fn open(
        lease: &InstallLease,
        limits: StaticStorageLimits,
    ) -> Result<Self, StaticStorageError> {
        let root = lease.root().clone();
        let dir = root.directory().dir();
        // Installation must not wait behind a publisher: a stalled lease
        // (for example a descriptor inherited by a fork) would otherwise
        // hang startup silently. Publication itself waits, see coordinate.
        let Some(mut control) = FileLock::try_acquire(
            open_control(Anchor::Capability(dir), true)?,
            LockMode::Exclusive,
        )?
        else {
            return Err(StaticStorageError::Busy);
        };
        let previous = read_record(control.file_mut())?;
        if previous.is_some_and(|previous| previous.limits != limits) {
            return Err(StaticStorageError::PolicyMismatch);
        }
        let control_object = control.object();
        let (mut usage, names) = inventory_naming(dir, control_object)?;
        if previous.is_none() {
            let record = (RECORD_LEN as u64)
                .checked_mul(names)
                .ok_or(StaticStorageError::Overflow)?;
            usage.bytes = add(usage.bytes, record)?;
        }
        check_limits(usage, limits)?;
        let version = match previous {
            Some(previous) => previous.version,
            None => {
                let installation = Installation::mint();
                control
                    .file_mut()
                    .write_all(&encode(limits, installation))?;
                control.file_mut().sync_all()?;
                crate::platform::sync_dir(dir)?;
                Version {
                    installation,
                    generation: 0,
                }
            }
        };
        Ok(Self(Arc::new(StorageInner {
            root,
            limits,
            cached: Mutex::new(Some(Cached { version, usage })),
        })))
    }
    /// The site root of the policy.
    pub(super) fn root(&self) -> &Arc<SiteRoot> {
        &self.0.root
    }
    pub(super) fn cached(&self, version: Version) -> Option<Usage> {
        (*self
            .0
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
        .filter(|cached| cached.version == version)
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
    // `None` for a publisher without a policy.
    managed: Option<Managed>,
}
/// The accounting of a publication by a publisher bound to a policy.
struct Managed {
    storage: Storage,
    // The version that `coordinate` read, as the publication moved it since.
    version: Cell<Version>,
    // The inventory as of the version that `coordinate` read, before the
    // publication changed the root.
    base: Cell<Option<Usage>>,
    // Whether the publication moved the generation before it changed the root.
    announced: Cell<bool>,
}
/// Who publishes into a site root.
#[derive(Clone, Copy)]
pub(super) enum Publisher<'a> {
    /// A publisher bound to the policy whose storage this is; it publishes
    /// into the site root of the policy.
    Bound(&'a Storage),
    /// A publisher without a policy, which publishes into this site root.
    Unbound(&'a Arc<SiteRoot>),
}

/// Takes the root publication lease of the site root of `publisher`:
/// exclusive for a bound publisher, whose admission accounts the whole
/// site, shared for an unlimited one. Publication runs on the blocking
/// pool, so the lease is taken with [`FileLock::acquire`] rather than
/// [`FileLock::try_acquire`]; concurrent renders serialize only at their
/// publication step.
///
/// An unlimited publisher is refused with
/// [`StaticStorageError::BindingRequired`] when its site root or a directory
/// above it carries a policy. A bound publisher is refused with
/// [`StaticStorageError::PolicyMismatch`] when the record of its site root
/// carries another policy, and with
/// [`StaticStorageError::PolicyNotInstalled`] when [`installed_record`]
/// gives none for its site root.
pub(super) fn coordinate(publisher: Publisher<'_>) -> Result<PublicationGuard, StaticStorageError> {
    let (root, storage) = match publisher {
        // The ancestors of a bound root were checked at installation and
        // cannot become managed afterwards: an ancestor installation finds
        // this root's record.
        Publisher::Bound(storage) => (storage.root().clone(), Some(storage)),
        Publisher::Unbound(root) => {
            unmanaged_above(
                root.directory().canonical(),
                &[],
                StaticStorageError::BindingRequired,
            )?;
            (root.clone(), None)
        }
    };
    let dir = root.directory().dir();
    let (control, managed) = match storage {
        Some(storage) => {
            let Some((control, record)) = installed_record(dir)? else {
                return Err(StaticStorageError::PolicyNotInstalled);
            };
            if record.limits != storage.0.limits {
                return Err(StaticStorageError::PolicyMismatch);
            }
            let managed = Managed {
                storage: storage.clone(),
                version: Cell::new(record.version),
                base: Cell::new(None),
                announced: Cell::new(false),
            };
            (control, Some(managed))
        }
        None => {
            let mut control = FileLock::acquire(
                open_control(Anchor::Capability(dir), true)?,
                LockMode::Shared,
            )?;
            if read_record(control.file_mut())?.is_some() {
                return Err(StaticStorageError::BindingRequired);
            }
            (control, None)
        }
    };
    Ok(PublicationGuard {
        control: RefCell::new(control),
        root,
        managed,
    })
}
impl PublicationGuard {
    /// The directory of the site root of the publication.
    pub(super) fn site_root(&self) -> &crate::fs_boundary::Directory {
        self.root.directory()
    }
    #[cfg(test)]
    pub(super) fn dir(&self) -> &Dir {
        self.root.directory().dir()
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
        probe: &Probe<'_>,
        file: &crate::path::Relative,
        html_bytes: u64,
        metadata_bytes: u64,
        ledger: &Ledger,
    ) -> Result<(), StaticStorageError> {
        // Unlimited publishers need only inspect their destination ancestry
        // inside this root; the root's own ancestors were checked when it was
        // resolved. Managed scans detect an installed descendant policy
        // instead.
        let Some(managed) = &self.managed else {
            for dir in self.root.directory().ancestry(probe)? {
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
        let total = match ledger.applied_to(self.base(managed)?) {
            Some(usage) => usage,
            None => inventory(self.root.directory().dir())?,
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
        check_limits(usage, managed.storage.0.limits)?;
        // Announce the publication before creating files: a process that
        // crashes here leaves a generation no cache matches, so every
        // cooperating publisher re-scans the remnants.
        if !managed.announced.get() {
            self.bump(managed)?;
        }
        Ok(())
    }
    /// The inventory of the site root as of the version that [`coordinate`]
    /// read: the inventory that the storage keeps at that version, or else
    /// an inventory of the site root taken at the first call, which the
    /// storage then keeps at that version.
    fn base(&self, managed: &Managed) -> Result<Usage, StaticStorageError> {
        if let Some(base) = managed.base.get() {
            return Ok(base);
        }
        let version = managed.version.get();
        let base = match managed.storage.cached(version) {
            Some(usage) => usage,
            None => {
                let usage = inventory(self.root.directory().dir())?;
                managed.storage.remember(Some(Cached { version, usage }));
                usage
            }
        };
        managed.base.set(Some(base));
        Ok(base)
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
        let Some(managed) = &self.managed else {
            return Ok(None);
        };
        let Some(found) = find()? else {
            return Ok(None);
        };
        self.base(managed)?;
        self.bump(managed)?;
        let reclaimed = reclaim(found)?;
        Ok(Some(reclaimed))
    }
    fn bump(&self, managed: &Managed) -> Result<(), StaticStorageError> {
        let next = managed.version.get().next()?;
        write_generation(self.control.borrow_mut().file_mut(), next.generation)?;
        managed.version.set(next);
        managed.announced.set(true);
        Ok(())
    }
    /// Ends the accounting of a publication that moved the generation by
    /// moving it again: the storage keeps at the new generation what
    /// [`Ledger::applied_to`] gives for `ledger` over the inventory that
    /// [`PublicationGuard::base`] took, or no inventory when that gives none
    /// or the generation cannot move again. A publisher without a policy, or
    /// a publication that did not move the generation, changes nothing here.
    pub(super) fn settle(&self, ledger: &Ledger) {
        let Some(managed) = &self.managed else {
            return;
        };
        if !managed.announced.get() {
            return;
        }
        let usage = managed.base.get().and_then(|base| ledger.applied_to(base));
        let cached = match (usage, self.bump(managed)) {
            (Some(usage), Ok(())) => Some(Cached {
                version: managed.version.get(),
                usage,
            }),
            _ => None,
        };
        managed.storage.remember(cached);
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
/// Every entry below `root`, refusing a managed descendant. The scan looks
/// up the status of each entry that a listing names, and opens and lists an
/// entry whose status is a directory; when [`unless_gone`] gives `None` for
/// one of these steps, the scan leaves the steps after it out for that entry
/// and goes on with the next one. An entry counts once its status is found.
pub(super) fn inventory(root: &Dir) -> Result<Usage, StaticStorageError> {
    inventory_naming(root, None).map(|(usage, _)| usage)
}
/// [`inventory`] of `root`, and the number of the entries below it that are
/// regular files whose [`crate::platform::capability_object`] is `object`
/// when `object` is `Some`, or `0`.
fn inventory_naming(
    root: &Dir,
    object: Option<crate::platform::Object>,
) -> Result<(Usage, u64), StaticStorageError> {
    #[cfg(test)]
    crate::checkpoint::observed_directory(crate::checkpoint::Observed::InventoryTaken, root);
    let mut usage = Usage::default();
    let mut names = 0u64;
    let mut directories = vec![root.entries()?];
    while let Some(entries) = directories.last_mut() {
        let Some(entry) = entries.next() else {
            directories.pop();
            continue;
        };
        let entry = entry?;
        #[cfg(test)]
        inventory_step(crate::checkpoint::InventoryStep::Status, &entry)?;
        let Some(metadata) = unless_gone(entry.metadata())? else {
            continue;
        };
        charge(&mut usage, &metadata)?;
        if metadata.is_file()
            && object.is_some()
            && crate::platform::capability_object(&metadata) == object
        {
            names = add(names, 1)?;
        }
        if metadata.is_dir() {
            #[cfg(test)]
            inventory_step(crate::checkpoint::InventoryStep::Open, &entry)?;
            let Some(dir) = unless_gone(entry.open_dir())? else {
                continue;
            };
            if active_policy(Anchor::Capability(&dir))? {
                return Err(StaticStorageError::UnsupportedRoot);
            }
            #[cfg(test)]
            inventory_step(crate::checkpoint::InventoryStep::Listing, &entry)?;
            let Some(entries) = unless_gone(dir.entries())? else {
                continue;
            };
            directories.push(entries);
        }
    }
    Ok((usage, names))
}
/// The result of `step`, a step of [`inventory_naming`] on an entry that
/// the listing of its directory named, with `None` for an error of the kind
/// `NotFound` or `NotADirectory`.
fn unless_gone<T>(step: io::Result<T>) -> io::Result<Option<T>> {
    match step {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
/// Passes `step` of [`inventory_naming`] on `entry`, keyed by its name.
#[cfg(test)]
fn inventory_step(
    step: crate::checkpoint::InventoryStep,
    entry: &cap_std::fs::DirEntry,
) -> io::Result<()> {
    crate::checkpoint::blocking(
        crate::checkpoint::BlockingStep::Inventory(step),
        crate::checkpoint::Key::path(Path::new(&entry.file_name())),
    )
}
#[cfg(test)]
#[path = "storage_specs.rs"]
mod specs;
