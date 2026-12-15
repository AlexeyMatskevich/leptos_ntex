//! Target-dependent definitions: the `imp` module.
//!
//! Each item that the `imp` module makes visible to the crate has one
//! definition for Unix targets and one for the others. Which `cfg`
//! predicates the other files under src/ may use is stated by `allowed` in
//! tests/platform_conditionals.rs and held by its specification
//! `the_conditionals_of_the_library_sources`.

use cap_std::fs::Dir;
use std::{fs, io, time::SystemTime};

pub(crate) use imp::*;

/// The access that the open of an entry asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// Reading.
    Read,
    /// Reading and writing.
    ReadWrite,
    /// Reading and writing of an entry that the open makes; the open fails
    /// when the name is taken.
    CreateNew,
}

/// What [`opposite_case`] finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OppositeCase {
    SameEntry,
    OtherOrNone,
    Unknown,
}

/// What `lookup` finds of `name`, which found `found`, under `swapped`:
/// `Unknown` when that lookup fails other than with `NotFound`, or when
/// `name` then does not find `found`.
pub(crate) fn opposite_case<I: PartialEq>(
    name: &std::ffi::OsStr,
    swapped: &OppositeSpelling,
    found: &I,
    lookup: impl Fn(&std::ffi::OsStr) -> io::Result<I>,
) -> OppositeCase {
    let alias = lookup(&swapped.0);
    // The entry must outlive both lookups: a removal in between would
    // make a missing swapped name look like a case-distinct namespace.
    if !lookup(name).is_ok_and(|retained| retained == *found) {
        return OppositeCase::Unknown;
    }
    match alias {
        Ok(alias) if alias == *found => OppositeCase::SameEntry,
        Ok(_) => OppositeCase::OtherOrNone,
        Err(error) if error.kind() == io::ErrorKind::NotFound => OppositeCase::OtherOrNone,
        Err(_) => OppositeCase::Unknown,
    }
}

fn has_ascii_letter(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().iter().any(u8::is_ascii_alphabetic)
}

/// A name under the opposite ASCII case, made only by [`swap_ascii_case`].
pub(crate) struct OppositeSpelling(std::ffi::OsString);

/// `None` when `name` has no ASCII letter.
pub(crate) fn swap_ascii_case(name: &std::ffi::OsStr) -> Option<OppositeSpelling> {
    has_ascii_letter(name).then(|| {
        OppositeSpelling(map_ascii_case(name, |byte| {
            if byte.is_ascii_uppercase() {
                byte.to_ascii_lowercase()
            } else {
                byte.to_ascii_uppercase()
            }
        }))
    })
}

#[cfg(unix)]
mod imp {
    use super::*;
    use or_poisoned::OrPoisoned;
    use std::{
        collections::HashMap,
        ffi::{OsStr, OsString},
        os::unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirEntryExt, MetadataExt},
        },
        path::Path,
        sync::{
            Arc, Mutex, MutexGuard,
            atomic::{AtomicUsize, Ordering},
        },
    };

    /// Whether this target implements the storage of a static route policy.
    pub(crate) const MANAGED_STORAGE: bool = true;

    /// Whether cap-primitives 4.0.3 looks a name up in a directory with
    /// search permission and without read permission on this target: it
    /// opens the directories of a path with `O_PATH` on the targets that
    /// `target_o_path` in its src/rustix/fs/dir_utils.rs names, and for
    /// reading on the others.
    #[cfg(test)]
    pub(crate) const SEARCHES_WITHOUT_READ_PERMISSION: bool = cfg!(any(
        target_os = "android",
        target_os = "emscripten",
        target_os = "freebsd",
        target_os = "fuchsia",
        target_os = "linux",
        target_os = "redox",
    ));

    /// Syncs the directory `dir`, to make the renames and creations of its
    /// entries durable.
    ///
    /// On Linux, `fsync` fails on the handle of a capability that
    /// `Dir::open_ambient_dir` or `Dir::open_dir` returns, because cap-std
    /// opens it with `O_PATH`; the directory is therefore reopened for
    /// reading through the same capability before it is synced.
    pub(crate) fn sync_dir(dir: &Dir) -> io::Result<()> {
        dir.open(".")?.sync_all()
    }

    /// Sets `O_NONBLOCK` on `options`.
    pub(crate) fn nonblocking(options: &mut cap_std::fs::OpenOptions) {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }

    /// The error that an open for reading with `O_NONBLOCK` gives for a
    /// socket: `ENXIO` on Linux and Android.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SOCKET_OPEN_ERROR: rustix::io::Errno = rustix::io::Errno::NXIO;

    /// The error that an open for reading with `O_NONBLOCK` gives for a
    /// socket: `EOPNOTSUPP` on the Unix targets other than Linux and Android.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const SOCKET_OPEN_ERROR: rustix::io::Errno = rustix::io::Errno::OPNOTSUPP;

    /// Whether `error`, of an open for reading with `O_NONBLOCK`, is the one
    /// that the open gives for a socket on this target: `SOCKET_OPEN_ERROR`.
    pub(crate) fn names_no_regular_file(error: &io::Error) -> bool {
        rustix::io::Errno::from_io_error(error) == Some(SOCKET_OPEN_ERROR)
    }

    /// `path`, looked up from `at`, opened as `access` asks by one `openat`
    /// with `O_NOFOLLOW`, `O_NONBLOCK` and `O_CLOEXEC`, so that a symlink at
    /// the last name of `path` is not followed; an entry that the open makes
    /// gets the mode 0o666, less the umask.
    fn open_unfollowed(
        at: impl std::os::fd::AsFd,
        path: &Path,
        access: Access,
    ) -> io::Result<fs::File> {
        use rustix::fs::{Mode, OFlags};
        let (asked, mode) = match access {
            Access::Read => (OFlags::RDONLY, Mode::empty()),
            Access::ReadWrite => (OFlags::RDWR, Mode::empty()),
            Access::CreateNew => (
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
                Mode::from_raw_mode(0o666),
            ),
        };
        let flags = asked | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        Ok(rustix::io::retry_on_intr(|| rustix::fs::openat(&at, path, flags, mode))?.into())
    }

    /// [`open_entry_as`] of `name` for reading.
    pub(crate) fn open_entry(dir: &Dir, name: &OsStr) -> io::Result<fs::File> {
        open_entry_as(dir, name, Access::Read)
    }

    /// The entry `name` of `dir`, opened by [`open_unfollowed`];
    /// `InvalidInput` when `name` is not one normal component.
    pub(crate) fn open_entry_as(dir: &Dir, name: &OsStr, access: Access) -> io::Result<fs::File> {
        if Path::new(name).file_name() != Some(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not the name of an entry",
            ));
        }
        open_unfollowed(dir, Path::new(name), access)
    }

    /// The entry at `path`, opened by [`open_unfollowed`] from the current
    /// directory.
    pub(crate) fn open_entry_by_path(path: &Path, access: Access) -> io::Result<fs::File> {
        open_unfollowed(rustix::fs::CWD, path, access)
    }

    /// What `openat` with `O_NOFOLLOW` gives for a symlink at the name, as
    /// cap-primitives 4.0.3 reads it in src/rustix/fs/open_unchecked.rs:
    /// `ELOOP`.
    #[cfg(not(any(target_os = "freebsd", target_os = "dragonfly", target_os = "netbsd")))]
    const SYMLINK_OPEN_ERROR: rustix::io::Errno = rustix::io::Errno::LOOP;

    /// `EMLINK`, on FreeBSD and DragonFly.
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
    const SYMLINK_OPEN_ERROR: rustix::io::Errno = rustix::io::Errno::MLINK;

    /// `EFTYPE`, on NetBSD.
    #[cfg(target_os = "netbsd")]
    const SYMLINK_OPEN_ERROR: rustix::io::Errno = rustix::io::Errno::FTYPE;

    /// Whether `error` is `SYMLINK_OPEN_ERROR`.
    pub(crate) fn names_a_symlink(error: &io::Error) -> bool {
        rustix::io::Errno::from_io_error(error) == Some(SYMLINK_OPEN_ERROR)
    }

    /// The error `ELOOP`, of too many symlinks in a path.
    pub(crate) fn too_many_links() -> io::Error {
        rustix::io::Errno::LOOP.into()
    }

    /// The number of names of the inode: `Some` with `st_nlink`.
    pub(crate) fn link_count(metadata: &fs::Metadata) -> Option<u64> {
        Some(metadata.nlink())
    }

    /// The device that holds the entry: `Some` with `st_dev`.
    pub(crate) fn device(metadata: &fs::Metadata) -> Option<u64> {
        Some(metadata.dev())
    }

    /// The inode of the file that `metadata` describes: `st_ino`.
    pub(crate) fn inode(metadata: &fs::Metadata) -> u64 {
        metadata.ino()
    }

    /// The object of a file: its device and its inode.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) struct Object {
        device: u64,
        inode: u64,
    }

    /// The object of the file that `metadata` describes: `Some` with
    /// `st_dev` and `st_ino`.
    pub(crate) fn object(metadata: &fs::Metadata) -> Option<Object> {
        Some(Object {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// The object of the file that `metadata`, read through a capability,
    /// describes: `Some` with `st_dev` and `st_ino`.
    pub(crate) fn capability_object(metadata: &cap_std::fs::Metadata) -> Option<Object> {
        use cap_std::fs::MetadataExt;
        Some(Object {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// `Some` with the object of the device `device` and the inode `inode`.
    #[cfg(test)]
    pub(crate) fn object_of(device: u64, inode: u64) -> Option<Object> {
        Some(Object { device, inode })
    }

    /// The device and the inode of a directory entry.
    pub(crate) type EntryIdentity = (u64, u64);

    /// The [`EntryIdentity`] of the entry that `metadata` describes.
    pub(crate) fn entry_identity(metadata: &fs::Metadata) -> EntryIdentity {
        (metadata.dev(), metadata.ino())
    }

    /// The [`EntryIdentity`] of the entry that `metadata`, read through a
    /// capability, describes.
    pub(crate) fn capability_identity(metadata: &cap_std::fs::Metadata) -> EntryIdentity {
        use cap_std::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    }

    /// The number of names of the inode that `metadata`, read through a
    /// capability, describes: `Some` with `st_nlink`.
    pub(crate) fn capability_link_count(metadata: &cap_std::fs::Metadata) -> Option<u64> {
        use cap_std::fs::MetadataExt;
        Some(metadata.nlink())
    }

    /// The device that holds the entry that `metadata`, read through a
    /// capability, describes: `Some` with `st_dev`.
    pub(crate) fn capability_device(metadata: &cap_std::fs::Metadata) -> Option<u64> {
        use cap_std::fs::MetadataExt;
        Some(metadata.dev())
    }

    /// The identity of an opened directory: its device and its inode.
    pub(crate) type DirIdentity = (u64, u64);

    /// The [`DirIdentity`] of `dir`, read from its descriptor.
    pub(crate) fn dir_identity(dir: &Dir, _canonical: &Path) -> io::Result<DirIdentity> {
        use cap_std::fs::MetadataExt;
        let metadata = dir.dir_metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    /// The time of the last change of the status of the file that
    /// `metadata` describes: [`since_the_epoch`] of `st_ctime` and
    /// `st_ctime_nsec`.
    pub(crate) fn changed(metadata: &fs::Metadata) -> Option<SystemTime> {
        since_the_epoch(metadata.ctime(), metadata.ctime_nsec())
    }

    /// The time `seconds` and then `nanos` after the Unix epoch, where a
    /// negative `seconds` counts before it, or `None` when `nanos` is
    /// negative or `SystemTime` cannot represent the time.
    pub(super) fn since_the_epoch(seconds: i64, nanos: i64) -> Option<SystemTime> {
        let nanos = std::time::Duration::from_nanos(u64::try_from(nanos).ok()?);
        let whole = std::time::Duration::from_secs(seconds.unsigned_abs());
        if seconds < 0 {
            SystemTime::UNIX_EPOCH
                .checked_sub(whole)?
                .checked_add(nanos)
        } else {
            SystemTime::UNIX_EPOCH
                .checked_add(whole)?
                .checked_add(nanos)
        }
    }

    /// `name` with `map` applied to each of its bytes.
    pub(crate) fn map_ascii_case(name: &OsStr, map: impl Fn(u8) -> u8) -> OsString {
        OsString::from_vec(name.as_bytes().iter().copied().map(map).collect())
    }

    mod listed {
        use std::ffi::OsString;

        /// The name of an entry as an entry of the listing of its directory
        /// gives it: [`ListedName::of`] is its only constructor.
        #[derive(Clone)]
        pub(crate) struct ListedName(OsString);

        impl ListedName {
            /// The name of `entry`.
            pub(super) fn of(entry: &cap_std::fs::DirEntry) -> Self {
                Self(entry.file_name())
            }

            pub(crate) fn into_name(self) -> OsString {
                self.0
            }

            pub(crate) fn as_os_str(&self) -> &std::ffi::OsStr {
                &self.0
            }
        }
    }

    pub(crate) use listed::ListedName;

    /// What [`stored_entry_name`] keeps of the listings that it read through
    /// this value, within one room in bytes for all their names.
    pub(crate) struct Listings {
        cells: Mutex<HashMap<DirIdentity, Arc<Mutex<Kept>>>>,
        /// The bytes that kept names may still take.
        room: Arc<AtomicUsize>,
    }

    /// The room of [`Listings::default`]: about 200 000 names of 32 bytes, a
    /// bound on what one call keeps whatever the size of its directories.
    const KEPT_NAMES_ROOM: usize = 32 << 20;

    /// An estimate of what a kept name takes besides its bytes on a 64-bit
    /// target: its `OsString`, its table slot and its share of a `Vec`.
    pub(super) const KEPT_NAME_ALLOWANCE: usize = 128;

    impl Default for Listings {
        fn default() -> Self {
            Self::with_room(KEPT_NAMES_ROOM)
        }
    }

    impl Listings {
        /// A value whose kept names take at most `bytes`.
        pub(crate) fn with_room(bytes: usize) -> Self {
            Self {
                cells: Mutex::default(),
                room: Arc::new(AtomicUsize::new(bytes)),
            }
        }

        /// The cell of what this value keeps of `dir`.
        fn of(&self, dir: &Dir) -> Option<Arc<Mutex<Kept>>> {
            let identity = dir_identity(dir, Path::new("")).ok()?;
            Some(Arc::clone(
                self.cells.lock().or_poisoned().entry(identity).or_default(),
            ))
        }
    }

    #[cfg(test)]
    impl Listings {
        /// What this value keeps of the listing of `dir`.
        pub(crate) fn kept(&self, dir: &Dir) -> KeptState {
            let identity = dir_identity(dir, Path::new("")).unwrap();
            let cell = self.cells.lock().or_poisoned().get(&identity).cloned();
            let Some(cell) = cell else {
                return KeptState::Nothing;
            };
            match &*cell.lock().or_poisoned() {
                Kept::Nothing => KeptState::Nothing,
                Kept::Names(kept) => KeptState::Names(kept.0.value.values().map(Vec::len).sum()),
                Kept::Refused => KeptState::Refused,
            }
        }
    }

    /// What a [`Listings`] keeps of a directory.
    #[cfg(test)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum KeptState {
        Nothing,
        Names(usize),
        Refused,
    }

    /// What a [`Listings`] keeps of the listing of one directory.
    #[derive(Default)]
    enum Kept {
        #[default]
        Nothing,
        Names(KeptNames),
        /// No listing is kept: the directory folds case, or its names did
        /// not fit.
        Refused,
    }

    /// Bytes taken of a room until this drops.
    struct Taken {
        bytes: usize,
        room: Arc<AtomicUsize>,
    }

    impl Taken {
        fn take(&mut self, size: usize) -> bool {
            let mut left = self.room.load(Ordering::Relaxed);
            loop {
                let Some(rest) = left.checked_sub(size) else {
                    return false;
                };
                match self.room.compare_exchange_weak(
                    left,
                    rest,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(now) => left = now,
                }
            }
            self.bytes += size;
            true
        }
    }

    impl Drop for Taken {
        fn drop(&mut self) {
            self.room.fetch_add(self.bytes, Ordering::Relaxed);
        }
    }

    /// A value and the bytes it took of a room.
    pub(super) struct Roomed<T> {
        // Fields drop in the order of their declaration: the value before
        // the room gets its bytes back.
        value: T,
        taken: Taken,
    }

    impl<T> Roomed<T> {
        pub(super) fn new(value: T, room: &Arc<AtomicUsize>) -> Self {
            Self {
                value,
                taken: Taken {
                    bytes: 0,
                    room: Arc::clone(room),
                },
            }
        }

        pub(super) fn take(&mut self, size: usize) -> bool {
            self.taken.take(size)
        }
    }

    /// The names of one listing by inode.
    struct KeptNames(Roomed<HashMap<u64, Vec<ListedName>>>);

    impl KeptNames {
        fn new(room: &Arc<AtomicUsize>) -> Self {
            Self(Roomed::new(HashMap::new(), room))
        }

        /// Keeps `name` when the room has its size left; `false` otherwise.
        fn push(&mut self, inode: u64, name: ListedName) -> bool {
            let size = name.as_os_str().len().saturating_add(KEPT_NAME_ALLOWANCE);
            if !self.0.take(size) {
                return false;
            }
            self.0.value.entry(inode).or_default().push(name);
            true
        }

        fn named(&self, inode: u64, name: &OsStr) -> Option<&ListedName> {
            let names = self.0.value.get(&inode)?;
            names.iter().find(|listed| listed.as_os_str() == name)
        }
    }

    /// A listing being kept, and the lock of its cell.
    struct Keeping<'a> {
        cell: MutexGuard<'a, Kept>,
        names: KeptNames,
    }

    impl<'a> Keeping<'a> {
        fn start(mut cell: MutexGuard<'a, Kept>, room: &Arc<AtomicUsize>) -> Self {
            // The former listing gives its room back before the next one
            // takes any.
            *cell = Kept::Nothing;
            Self {
                cell,
                names: KeptNames::new(room),
            }
        }

        fn push(mut self, inode: u64, name: ListedName) -> Option<Self> {
            if self.names.push(inode, name) {
                return Some(self);
            }
            *self.cell = Kept::Refused;
            None
        }

        fn finish(self) {
            let Self { mut cell, names } = self;
            *cell = Kept::Names(names);
        }
    }

    /// What one lookup of [`stored_entry_name`] does with the kept listing.
    enum Plan<'a> {
        /// The kept listing gives this name.
        Hit(ListedName),
        /// The listing is kept, the cell locked through it.
        Keep(Keeping<'a>),
        /// Not kept; may refuse the cell after the listing.
        Probe,
        /// The listing is not kept.
        Pass,
    }

    /// The lock of `cell`, which keeps the listing of `_dir`.
    fn hold<'a>(cell: &'a Mutex<Kept>, _dir: &Dir) -> Option<MutexGuard<'a, Kept>> {
        #[cfg(test)]
        if matches!(cell.try_lock(), Err(std::sync::TryLockError::WouldBlock))
            && let Some(object) = _dir
                .dir_metadata()
                .ok()
                .as_ref()
                .and_then(capability_object)
        {
            crate::checkpoint::blocking(
                crate::checkpoint::BlockingStep::ListingAwaited,
                crate::checkpoint::Key::Object(object),
            )
            .ok()?;
        }
        Some(cell.lock().or_poisoned())
    }

    type KeptCell<'a> = (&'a Listings, Arc<Mutex<Kept>>, OppositeSpelling);

    /// Looks `name` up once the cell is locked.
    fn look_up<'a>(
        dir: &Dir,
        name: &OsStr,
        kept: Option<&'a KeptCell<'_>>,
    ) -> Option<(EntryIdentity, Plan<'a>)> {
        let lookup = || {
            dir.symlink_metadata(name)
                .ok()
                .map(|metadata| capability_identity(&metadata))
        };
        let Some((listings, cell, swapped)) = kept else {
            return Some((lookup()?, Plan::Pass));
        };
        let held = hold(cell, dir)?;
        if matches!(*held, Kept::Refused) {
            drop(held);
            return Some((lookup()?, Plan::Pass));
        }
        let identity = lookup()?;
        let opposite = opposite_case(name, swapped, &identity, |name| {
            dir.symlink_metadata(name)
                .map(|metadata| capability_identity(&metadata))
        });
        let plan = match opposite {
            OppositeCase::OtherOrNone => {
                let (_, inode) = identity;
                if let Kept::Names(kept) = &*held
                    && let Some(remembered) = kept.named(inode, name)
                {
                    return Some((identity, Plan::Hit(remembered.clone())));
                }
                Plan::Keep(Keeping::start(held, &listings.room))
            }
            OppositeCase::SameEntry => Plan::Probe,
            OppositeCase::Unknown => Plan::Pass,
        };
        Some((identity, plan))
    }

    /// The candidates of `identity` in `dir`.
    fn list(
        dir: &Dir,
        identity: EntryIdentity,
        mut keeping: Option<Keeping<'_>>,
    ) -> Option<Vec<ListedName>> {
        #[cfg(test)]
        if let Some(object) = dir.dir_metadata().ok().as_ref().and_then(capability_object) {
            crate::checkpoint::blocking(
                crate::checkpoint::BlockingStep::EntryLookedUp,
                crate::checkpoint::Key::Object(object),
            )
            .ok()?;
            crate::checkpoint::observed(
                crate::checkpoint::Observed::DirectoryListed,
                crate::checkpoint::Key::Object(object),
            );
        }
        let (_, inode) = identity;
        let mut candidates = Vec::new();
        for entry in dir.entries().ok()?.flatten() {
            let entry_inode = entry.ino();
            if entry_inode != inode && keeping.is_none() {
                continue;
            }
            let entry = ListedName::of(&entry);
            if entry_inode == inode
                && dir
                    .symlink_metadata(entry.as_os_str())
                    .is_ok_and(|listed| capability_identity(&listed) == identity)
            {
                candidates.push(entry.clone());
            }
            // A listing that does not fit gives its room back, and the
            // listing goes on for the candidates.
            keeping = keeping.and_then(|keeping| keeping.push(entry_inode, entry));
        }
        if let Some(keeping) = keeping {
            keeping.finish();
        }
        Some(candidates)
    }

    /// The name of the entry `name` of `dir`, without following a symlink,
    /// as the entry of the listing of `dir` gives it whose metadata has the
    /// identity of the metadata of `name`: of several such entries, the one
    /// that is `name`, otherwise the only one whose `fold` is `fold(name)`.
    ///
    /// With `listings`, the name is `name`, without a listing, when the
    /// listing of `dir` kept there gives the inode of `name` under `name`
    /// and [`opposite_case`] of `name`, which needs an ASCII letter, is
    /// `OtherOrNone`. Otherwise, when it is `OtherOrNone`, the listing
    /// replaces the kept one if its names fit the room of `listings`. A
    /// listing that did not fit, or that lacks `name` or its opposite case
    /// when that is `SameEntry` and nothing is kept, ends the keeping of
    /// listings of `dir`.
    ///
    /// `None` when the metadata of `name` or the listing of `dir` does not
    /// read, when after each of two lookups of `name` the listing shows no
    /// entry of the identity that the lookup found, or when of several such
    /// entries none is selected.
    pub(crate) fn stored_entry_name(
        dir: &Dir,
        name: &OsStr,
        fold: impl Fn(&OsStr) -> OsString,
        listings: Option<&Listings>,
    ) -> Option<ListedName> {
        // Without an ASCII letter in `name`, no lookup tells whether `dir`
        // folds case, so no kept listing can give the name.
        let kept = listings
            .zip(swap_ascii_case(name))
            .and_then(|(listings, swapped)| Some((listings, listings.of(dir)?, swapped)));
        // A concurrent replacement between the lookup and the listing yields
        // a new identity; the second attempt observes the replaced entry.
        for _ in 0..2 {
            let (identity, plan) = look_up(dir, name, kept.as_ref())?;
            let (keeping, probe) = match plan {
                Plan::Hit(remembered) => return Some(remembered),
                Plan::Keep(keeping) => (Some(keeping), false),
                Plan::Probe => (None, true),
                Plan::Pass => (None, false),
            };
            let candidates = list(dir, identity, keeping)?;
            if probe
                && let Some((_, cell, swapped)) = &kept
                && !(candidates.iter().any(|listed| listed.as_os_str() == name)
                    && candidates
                        .iter()
                        .any(|listed| listed.as_os_str() == swapped.0))
            {
                let mut kept = hold(cell, dir)?;
                if matches!(*kept, Kept::Nothing) {
                    *kept = Kept::Refused;
                }
            }
            if !candidates.is_empty() {
                return select(candidates, name, &fold);
            }
        }
        None
    }

    /// The name that [`stored_entry_name`] selects of `candidates`.
    fn select(
        mut candidates: Vec<ListedName>,
        name: &OsStr,
        fold: impl Fn(&OsStr) -> OsString,
    ) -> Option<ListedName> {
        if candidates.len() == 1 {
            return candidates.pop();
        }
        // Hard links: the requested spelling selects one of the entries.
        if let Some(exact) = candidates
            .iter()
            .position(|candidate| candidate.as_os_str() == name)
        {
            return Some(candidates.swap_remove(exact));
        }
        let folded = fold(name);
        let mut matching = candidates
            .into_iter()
            .filter(|candidate| fold(candidate.as_os_str()) == folded);
        match (matching.next(), matching.next()) {
            (Some(candidate), None) => Some(candidate),
            _ => None,
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;
    use std::{
        ffi::{OsStr, OsString},
        path::Path,
    };

    /// Whether this target implements the storage of a static route policy.
    pub(crate) const MANAGED_STORAGE: bool = false;

    /// `false`: the specifications that read it are compiled for Unix
    /// targets only.
    #[cfg(test)]
    pub(crate) const SEARCHES_WITHOUT_READ_PERMISSION: bool = false;

    /// Returns `Ok(())` without a system call.
    pub(crate) fn sync_dir(_dir: &Dir) -> io::Result<()> {
        Ok(())
    }

    /// Leaves `options` as they are.
    pub(crate) fn nonblocking(_options: &mut cap_std::fs::OpenOptions) {}

    /// `false`.
    pub(crate) fn names_no_regular_file(_error: &io::Error) -> bool {
        false
    }

    /// The entry `name` of `dir`, opened by [`Dir::open`], which follows a
    /// symlink at `name`.
    pub(crate) fn open_entry(dir: &Dir, name: &OsStr) -> io::Result<fs::File> {
        dir.open(name).map(cap_std::fs::File::into_std)
    }

    /// The entry `name` of `dir`, opened as `access` asks by
    /// [`Dir::open_with`], which follows a symlink at `name`.
    pub(crate) fn open_entry_as(dir: &Dir, name: &OsStr, access: Access) -> io::Result<fs::File> {
        let mut options = cap_std::fs::OpenOptions::new();
        options
            .read(true)
            .write(access != Access::Read)
            .create_new(access == Access::CreateNew);
        Ok(dir.open_with(name, &options)?.into_std())
    }

    /// The entry at `path`, opened as `access` asks by
    /// [`fs::OpenOptions::open`], which follows a symlink at `path`.
    pub(crate) fn open_entry_by_path(path: &Path, access: Access) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .read(true)
            .write(access != Access::Read)
            .create_new(access == Access::CreateNew)
            .open(path)
    }

    /// `false`.
    pub(crate) fn names_a_symlink(_error: &io::Error) -> bool {
        false
    }

    /// An error of the kind `Other`, of too many symlinks in a path.
    pub(crate) fn too_many_links() -> io::Error {
        io::Error::other("too many symbolic links")
    }

    /// `None`.
    pub(crate) fn link_count(_metadata: &fs::Metadata) -> Option<u64> {
        None
    }

    /// `None`.
    pub(crate) fn device(_metadata: &fs::Metadata) -> Option<u64> {
        None
    }

    /// `0`.
    pub(crate) fn inode(_metadata: &fs::Metadata) -> u64 {
        0
    }

    /// The object of a file, of which this target has no value: see
    /// [`object`] and [`capability_object`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) enum Object {}

    /// `None`.
    pub(crate) fn object(_metadata: &fs::Metadata) -> Option<Object> {
        None
    }

    /// `None`.
    pub(crate) fn capability_object(_metadata: &cap_std::fs::Metadata) -> Option<Object> {
        None
    }

    /// `None`.
    #[cfg(test)]
    pub(crate) fn object_of(_device: u64, _inode: u64) -> Option<Object> {
        None
    }

    /// Whether a directory entry is a directory and whether it is a
    /// symlink, its length, its modification time and its creation time.
    pub(crate) type EntryIdentity = (
        bool,
        bool,
        u64,
        Option<std::time::SystemTime>,
        Option<std::time::SystemTime>,
    );

    /// The [`EntryIdentity`] of the entry that `metadata` describes.
    pub(crate) fn entry_identity(metadata: &fs::Metadata) -> EntryIdentity {
        (
            metadata.is_dir(),
            metadata.is_symlink(),
            metadata.len(),
            metadata.modified().ok(),
            metadata.created().ok(),
        )
    }

    /// The [`EntryIdentity`] of the entry that `metadata`, read through a
    /// capability, describes.
    pub(crate) fn capability_identity(metadata: &cap_std::fs::Metadata) -> EntryIdentity {
        (
            metadata.is_dir(),
            metadata.is_symlink(),
            metadata.len(),
            metadata
                .modified()
                .ok()
                .map(cap_std::time::SystemTime::into_std),
            metadata
                .created()
                .ok()
                .map(cap_std::time::SystemTime::into_std),
        )
    }

    /// `None`.
    pub(crate) fn capability_link_count(_metadata: &cap_std::fs::Metadata) -> Option<u64> {
        None
    }

    /// `None`.
    pub(crate) fn capability_device(_metadata: &cap_std::fs::Metadata) -> Option<u64> {
        None
    }

    /// The identity of an opened directory: its canonical path.
    pub(crate) type DirIdentity = std::path::PathBuf;

    /// The [`DirIdentity`] of `dir`, whose canonical path is `canonical`.
    pub(crate) fn dir_identity(_dir: &Dir, canonical: &Path) -> io::Result<DirIdentity> {
        Ok(canonical.to_path_buf())
    }

    /// The creation time of the file that `metadata` describes, when the
    /// platform reports it.
    pub(crate) fn changed(metadata: &fs::Metadata) -> Option<SystemTime> {
        metadata.created().ok()
    }

    /// `name` with `map` applied to each of its characters that is ASCII;
    /// `name` itself when it is not Unicode.
    pub(crate) fn map_ascii_case(name: &OsStr, map: impl Fn(u8) -> u8) -> OsString {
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

    /// A name of an entry from a listing, of which this target has no
    /// value: see [`stored_entry_name`].
    pub(crate) enum ListedName {}

    impl ListedName {
        pub(crate) fn into_name(self) -> OsString {
            match self {}
        }
    }

    /// Holds nothing on this target.
    #[derive(Default)]
    pub(crate) struct Listings;

    /// `None`.
    pub(crate) fn stored_entry_name(
        _dir: &Dir,
        _name: &OsStr,
        _fold: impl Fn(&OsStr) -> OsString,
        _listings: Option<&Listings>,
    ) -> Option<ListedName> {
        None
    }
}

#[cfg(all(test, unix))]
#[path = "platform_entry_name_specs.rs"]
mod entry_name_specs;
#[cfg(test)]
#[path = "platform_specs.rs"]
mod specs;
#[cfg(all(test, unix))]
#[path = "platform_unix_specs.rs"]
mod unix_specs;
