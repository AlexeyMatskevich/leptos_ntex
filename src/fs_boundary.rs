//! Filesystem operations anchored to an opened site directory.

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use or_poisoned::OrPoisoned;
use std::{
    collections::HashMap,
    ffi::OsString,
    fmt, fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
};

/// An opened site root: the directory capability through which the files
/// below the root are opened, the canonical path of the root, and the
/// paths that named the root when it was opened or returned.
#[derive(Debug)]
pub(crate) struct SiteRoot {
    dir: Dir,
    canonical: PathBuf,
    /// The spellings of the root that [`SiteRoot::resolve`] names.
    spellings: Mutex<Vec<PathBuf>>,
}

/// The number of symlinks that [`SiteRoot::resolved`] follows for one
/// path.
const LINKS: usize = 40;

/// The site roots that [`SiteRoot::resolve`] opened, by the path that it
/// was given and by the canonical path of the root. An entry gives its root
/// while an `Arc` of the root lives.
#[derive(Default)]
struct Roots {
    by_configured: HashMap<PathBuf, Weak<SiteRoot>>,
    by_canonical: HashMap<PathBuf, Weak<SiteRoot>>,
}

impl Roots {
    /// The root of the entry of `path` by the path that it was given, while
    /// an `Arc` of the root lives.
    fn kept(&self, path: &Path) -> Option<Arc<SiteRoot>> {
        self.by_configured.get(path).and_then(Weak::upgrade)
    }
}

static ROOTS: LazyLock<Mutex<Roots>> = LazyLock::new(Mutex::default);

/// Where a handler keeps the site root that [`SiteRoot::held`] resolved for
/// it.
pub(crate) type RootCell = OnceLock<Arc<SiteRoot>>;

impl SiteRoot {
    /// The site root at `path`: the root that a call returned for `path`,
    /// while an `Arc` of it lives. Otherwise it canonicalizes `path` and
    /// returns the root whose canonical path that is, while an `Arc` of one
    /// lives, and else opens the directory and returns it as a new root. A
    /// failure keeps nothing. The spellings of a root are its canonical path
    /// and, for each `path` that a call canonicalized to open or return the
    /// root, the path that [`std::path::absolute`] gives for `path`.
    /// Blocking I/O.
    pub(crate) fn resolve(path: &Path) -> io::Result<Arc<Self>> {
        if let Some(root) = ROOTS.lock().or_poisoned().kept(path) {
            return Ok(root);
        }
        #[cfg(test)]
        crate::checkpoint::blocking(
            crate::checkpoint::BlockingStep::SiteRootOpening,
            crate::checkpoint::Key::path(path),
        )?;
        // The directory is opened without the lock, so another call for
        // `path` can return before the lock is taken again.
        let opened = Self::open(path);
        let mut roots = ROOTS.lock().or_poisoned();
        if let Some(root) = roots.kept(path) {
            return Ok(root);
        }
        let opened = opened?;
        roots
            .by_configured
            .retain(|_, root| root.strong_count() > 0);
        roots.by_canonical.retain(|_, root| root.strong_count() > 0);
        let root = match roots
            .by_canonical
            .get(&opened.canonical)
            .and_then(Weak::upgrade)
        {
            Some(root) => {
                let mut spellings = root.spellings.lock().or_poisoned();
                for spelling in opened
                    .spellings
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                {
                    if !spellings.contains(&spelling) {
                        spellings.push(spelling);
                    }
                }
                drop(spellings);
                root
            }
            None => {
                let root = Arc::new(opened);
                roots
                    .by_canonical
                    .insert(root.canonical.clone(), Arc::downgrade(&root));
                root
            }
        };
        roots
            .by_configured
            .insert(path.to_path_buf(), Arc::downgrade(&root));
        Ok(root)
    }

    /// [`SiteRoot::resolve`] of `path`, where `precheck` decides first
    /// whether the root may be used, and the directories of `path` that do
    /// not exist are made before the root is resolved. When
    /// [`SiteRoot::resolve`] keeps a root for `path`, `precheck` gets the
    /// canonical path of that root and no names, and this returns that root.
    /// Otherwise `precheck` gets the canonical path and the names after it
    /// that [`canonicalize_existing_prefix`] gives for `path`, taking the
    /// error kind `NotFound` for a name that does not exist. Nothing is
    /// made when that canonicalization or `precheck` fails. Blocking I/O.
    pub(crate) fn resolve_or_create<E: From<io::Error>>(
        path: &Path,
        precheck: impl FnOnce(&Path, &[OsString]) -> Result<(), E>,
    ) -> Result<Arc<Self>, E> {
        let kept = ROOTS.lock().or_poisoned().kept(path);
        if let Some(root) = kept {
            precheck(&root.canonical, &[])?;
            return Ok(root);
        }
        let (existing, missing) =
            canonicalize_existing_prefix(path, |error| error.kind() == io::ErrorKind::NotFound)?;
        precheck(&existing, &missing)?;
        if !missing.is_empty() {
            fs::create_dir_all(path)?;
        }
        Ok(Self::resolve(path)?)
    }

    /// The root in `cell`; when `cell` holds none, [`SiteRoot::resolve`] of
    /// `path`, which `cell` keeps when it succeeds. Blocking I/O.
    pub(crate) fn held(cell: &RootCell, path: &Path) -> io::Result<Arc<Self>> {
        if let Some(root) = cell.get() {
            return Ok(root.clone());
        }
        let root = Self::resolve(path)?;
        Ok(cell.get_or_init(|| root).clone())
    }

    fn open(root: &Path) -> io::Result<Self> {
        let canonical = root.canonicalize()?;
        let dir = Dir::open_ambient_dir(&canonical, ambient_authority())?;
        let mut spellings = vec![canonical.clone()];
        let configured = std::path::absolute(root)?;
        if configured != canonical {
            spellings.push(configured);
        }
        Ok(Self {
            dir,
            canonical,
            spellings: Mutex::new(spellings),
        })
    }

    /// The canonical path of the root, by which the pause points of test
    /// builds name the reads below it.
    #[cfg(test)]
    pub(crate) fn canonical(&self) -> &Path {
        &self.canonical
    }

    /// The directory of the root.
    pub(crate) fn dir(&self) -> &Dir {
        &self.dir
    }

    /// The directories of `relative` below the root, other than the last
    /// name, each opened at its path below the root as [`SiteRoot::below`]
    /// runs a step, in order while they exist. The first directory that
    /// does not exist ends the walk: [`Probe::missing`] holds its name and
    /// the names after it. A failure of an open other than `NotFound` ends
    /// the probe with that error. Then each name in [`Probe::missing`] and
    /// the last name of `relative` is looked up in [`Probe::deepest`]
    /// without following a link, and a failure of a lookup other than
    /// `NotFound` ends the probe with that error. Nothing is made.
    pub(crate) fn probe(&self, relative: &crate::path::Relative) -> io::Result<Probe> {
        let names = directories_of(relative)?;
        let last = relative.as_path().file_name().ok_or_else(not_regular)?;
        let mut deepest = self.dir.try_clone()?;
        let mut path = PathBuf::new();
        let mut missing = Vec::new();
        for (index, name) in names.iter().enumerate() {
            match self.below(&path.join(name), |path| self.dir.open_dir(path)) {
                Ok(dir) => {
                    deepest = dir;
                    path.push(name);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    missing = names[index..].to_vec();
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        for name in missing.iter().map(OsString::as_os_str).chain([last]) {
            match deepest.symlink_metadata(name) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Probe {
            deepest,
            path,
            missing,
        })
    }

    /// [`Probe::deepest`] of `probe` and each directory below the root that
    /// holds it, outermost first; none when it is the root. The path of
    /// [`Probe::deepest`] below the root is canonicalized through the
    /// capability as [`SiteRoot::below`] runs a step, and each directory
    /// that a name of the canonical path ends is opened through the
    /// capability.
    pub(crate) fn ancestry(&self, probe: &Probe) -> io::Result<Vec<Dir>> {
        if probe.path.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        let canonical = self.below(&probe.path, |path| self.dir.canonicalize(path))?;
        let mut path = PathBuf::new();
        let mut ancestry = Vec::new();
        for component in canonical.components() {
            if let Component::Normal(name) = component {
                path.push(name);
                ancestry.push(self.dir.open_dir(&path)?);
            }
        }
        Ok(ancestry)
    }

    /// The directory that holds the last name of `relative` and that name:
    /// the directories of `relative` below the root are opened in order,
    /// each at its path below the root as [`SiteRoot::below`] runs a step,
    /// and each is first made by `make` with the directory opened before it
    /// and its name; an error of `make` of the kind
    /// [`io::ErrorKind::AlreadyExists`] is passed over.
    pub(crate) fn destination(
        &self,
        relative: &crate::path::Relative,
        make: impl Fn(&Dir, &Path) -> io::Result<()>,
    ) -> io::Result<(Dir, OsString)> {
        let names = directories_of(relative)?;
        let mut dir = self.dir.try_clone()?;
        let mut path = PathBuf::new();
        for name in &names {
            match make(&dir, Path::new(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            path.push(name);
            dir = self.below(&path, |path| self.dir.open_dir(path))?;
        }
        let name = relative.as_path().file_name().ok_or_else(not_regular)?;
        Ok((dir, name.to_os_string()))
    }

    /// `step` at `path`, a path below the root. When it fails with an error
    /// for which [`escapes`] holds, `step` runs again at the path that
    /// [`SiteRoot::resolved`] gives for `path`; the error of that
    /// resolution is the error of this function.
    fn below<T>(&self, path: &Path, step: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
        match step(path) {
            Err(error) if escapes(&error) => {
                let resolved = self.resolved(path)?;
                step(&resolved)
            }
            result => result,
        }
    }

    /// The path below the root, without symlinks, that `path` names in the
    /// directory of the root. From the root, each name of `path` is looked
    /// up through the capability without following it, below the names
    /// taken before it: a `.` is passed over, a `..` takes back the last
    /// name taken, and a symlink is replaced by its target, which is read
    /// through the capability. A relative target stands in the place of the
    /// symlink. An absolute target that one of the spellings of the root
    /// (see [`SiteRoot::resolve`]) is a prefix of, by components, stands for
    /// the names after the longest such spelling, taken from the root. The
    /// path of the root itself is `.`.
    ///
    /// A `..` when no name is taken, and an absolute target that no
    /// spelling is a prefix of, give an error for which [`escapes`] holds;
    /// more than [`LINKS`] symlinks give the error of
    /// [`crate::platform::too_many_links`]; another error of a lookup or a
    /// read is the error of this function. Blocking I/O.
    fn resolved(&self, path: &Path) -> io::Result<PathBuf> {
        let mut names = Vec::new();
        push_names(&mut names, path);
        let mut resolved = PathBuf::new();
        let mut links = 0;
        while let Some(name) = names.pop() {
            if name == "." {
                continue;
            }
            if name == ".." {
                if !resolved.pop() {
                    return Err(escape());
                }
                continue;
            }
            let entry = resolved.join(&name);
            if !self.dir.symlink_metadata(&entry)?.is_symlink() {
                resolved = entry;
                continue;
            }
            links += 1;
            if links > LINKS {
                return Err(crate::platform::too_many_links());
            }
            let target = self.dir.read_link_contents(&entry)?;
            if target.has_root() {
                resolved.clear();
                push_names(&mut names, &self.spelled(&target)?);
            } else {
                push_names(&mut names, &target);
            }
        }
        if resolved.as_os_str().is_empty() {
            resolved.push(".");
        }
        Ok(resolved)
    }

    /// The names of `target` after the longest spelling of the root that is
    /// a prefix of it, by components; the error for which [`escapes`] holds
    /// when no spelling is.
    fn spelled(&self, target: &Path) -> io::Result<PathBuf> {
        self.spellings
            .lock()
            .or_poisoned()
            .iter()
            .filter_map(|spelling| target.strip_prefix(spelling).ok())
            .min_by_key(|names| names.components().count())
            .map(Path::to_path_buf)
            .ok_or_else(escape)
    }

    /// The regular file that `relative` names below the root.
    ///
    /// The directory of the entry is opened through the capability of the
    /// root, and the entry is looked at without being followed; an entry
    /// that is a symlink stands for its target, which the capability
    /// resolves. These steps run at the path as [`SiteRoot::below`] runs a
    /// step. [`OpenFault::of`] classifies the error of the step that fails.
    pub(crate) fn locate(&self, relative: &crate::path::Relative) -> Result<Located, OpenFault> {
        self.locate_path(relative.as_path())
    }

    /// The regular file `<name>.<extension>` next to the file of `located`,
    /// found as [`SiteRoot::locate`] finds a file.
    pub(crate) fn sibling(&self, located: &Located, extension: &str) -> Result<Located, OpenFault> {
        let mut path = located.entry.clone().into_os_string();
        path.push(".");
        path.push(extension);
        self.locate_path(Path::new(&path))
    }

    fn locate_path(&self, path: &Path) -> Result<Located, OpenFault> {
        self.below(path, |path| self.located(path))
            .map_err(OpenFault::of)
    }

    fn located(&self, path: &Path) -> io::Result<Located> {
        let (dir, name) = self.directory_of(path)?;
        let metadata = dir.symlink_metadata(&name)?;
        let (dir, name, entry) = if metadata.is_symlink() {
            let target = self.dir.canonicalize(path)?;
            let (dir, name) = self.directory_of(&target)?;
            if !dir.symlink_metadata(&name)?.is_file() {
                return Err(not_regular());
            }
            (dir, name, target)
        } else if metadata.is_file() {
            (dir, name, path.to_path_buf())
        } else {
            return Err(not_regular());
        };
        Ok(Located {
            path: self.canonical.join(&entry),
            dir,
            name,
            entry,
        })
    }

    /// The directory that holds the entry `path`, opened through the
    /// capability, and the name of the entry in it. A path without a last
    /// name is the root, which is not a regular file.
    fn directory_of(&self, path: &Path) -> io::Result<(Dir, OsString)> {
        let name = path.file_name().ok_or_else(not_regular)?;
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        Ok((self.dir.open_dir(parent)?, name.to_os_string()))
    }
}

/// What [`SiteRoot::probe`] found of the directories of a path.
pub(crate) struct Probe {
    /// The last directory of the path that exists, or the root.
    pub(crate) deepest: Dir,
    /// The path of [`Probe::deepest`] below the root, as the path names it.
    path: PathBuf,
    /// The names of the directories of the path below
    /// [`Probe::deepest`], in order, that do not exist.
    pub(crate) missing: Vec<OsString>,
}

/// Pushes the names of `path` onto `names` in reverse, so that the first
/// name is popped first.
fn push_names(names: &mut Vec<OsString>, path: &Path) {
    let start = names.len();
    names.extend(path.iter().map(std::ffi::OsStr::to_os_string));
    names[start..].reverse();
}

/// The error of a path that leads out of the site root, for which
/// [`escapes`] holds.
fn escape() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "file escapes site_root")
}

/// The names of `relative` other than the last.
fn directories_of(relative: &crate::path::Relative) -> io::Result<Vec<OsString>> {
    let parent = relative.as_path().parent().ok_or_else(not_regular)?;
    Ok(parent.iter().map(std::ffi::OsStr::to_os_string).collect())
}

/// The identity of a site root by which a static runtime keeps the policy
/// bound for it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RootKey(PathBuf);

impl RootKey {
    /// The key of the site root at `path`: the canonical path of the root
    /// that [`SiteRoot::resolve`] keeps for `path`, while an `Arc` of it
    /// lives; otherwise the path that [`anchored`] gives for `path`, taking
    /// the error kind `NotFound` for a name that does not exist. Another
    /// error of that canonicalization is the error of this function.
    /// Blocking I/O.
    pub(crate) fn of(path: &Path) -> io::Result<Self> {
        if let Some(root) = ROOTS.lock().or_poisoned().kept(path) {
            return Ok(Self::of_root(&root));
        }
        anchored(path, |error| error.kind() == io::ErrorKind::NotFound).map(Self)
    }

    /// The key of `root`: its canonical path.
    pub(crate) fn of_root(root: &SiteRoot) -> Self {
        Self(root.canonical.clone())
    }

    /// The key that [`RootKey::of`] gives, without a kept root, for a path
    /// whose [`canonicalize_existing_prefix`] gives `existing` and `missing`.
    /// Blocking I/O.
    pub(crate) fn of_prefix(existing: &Path, missing: &[OsString]) -> Self {
        Self(anchor_names(existing.to_path_buf(), missing))
    }
}

/// The canonical path of the longest prefix of `path` that
/// [`canonicalize_existing_prefix`] resolves while `retry` accepts the
/// failure, with the names after it appended in order: a `..` removes the
/// last name, and a `.` is skipped. After each name, the path is
/// canonicalized again when it resolves, so a `..` that exposes an
/// existing directory continues from its canonical path.
pub(crate) fn anchored(path: &Path, retry: impl Fn(&io::Error) -> bool) -> io::Result<PathBuf> {
    let (namespace, suffix) = canonicalize_existing_prefix(path, retry)?;
    Ok(anchor_names(namespace, &suffix))
}

/// `namespace` with `names` appended in order, as [`anchored`] appends the
/// names after the canonical prefix.
fn anchor_names(mut namespace: PathBuf, names: &[OsString]) -> PathBuf {
    for component in names {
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

/// A regular file below a site root, as [`SiteRoot::locate`] found it.
pub(crate) struct Located {
    /// The directory that holds the entry, opened through the root.
    dir: Dir,
    /// The name of the entry in `dir`.
    name: OsString,
    /// The path of the entry below the root.
    entry: PathBuf,
    /// `entry` under the canonical path of the root.
    path: PathBuf,
}

impl Located {
    /// Opens the file, as [`Opened::regular`] opens it; [`OpenFault::of`]
    /// classifies its error.
    pub(crate) fn open(&self) -> Result<Opened, OpenFault> {
        Opened::regular(&self.dir, Path::new(&self.name)).map_err(OpenFault::of)
    }

    /// The directory that holds the entry.
    pub(crate) fn dir(&self) -> &Dir {
        &self.dir
    }

    /// The name of the entry in [`Located::dir`].
    pub(crate) fn name(&self) -> &Path {
        Path::new(&self.name)
    }

    /// The path of the entry below the root, under the canonical path of
    /// the root.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Why [`SiteRoot::locate`] or [`Located::open`] gives no file, with the
/// error of the step that failed.
#[derive(Debug)]
pub(crate) enum OpenFault {
    /// An error that [`OpenFault::of`] takes for an absent entry.
    Absent(io::Error),
    /// An error that [`OpenFault::of`] takes for a refused entry.
    Refused(io::Error),
    /// Any other error.
    Failed(io::Error),
}

impl OpenFault {
    /// The fault of `error`. An error of [`not_regular`], and an error for
    /// which [`escapes`] holds, are [`OpenFault::Refused`]. An error of the
    /// kind `NotFound`, `NotADirectory` or `InvalidFilename` is
    /// [`OpenFault::Absent`]. Any other error is [`OpenFault::Failed`].
    pub(crate) fn of(error: io::Error) -> Self {
        if escapes(&error)
            || error
                .get_ref()
                .is_some_and(|inner| inner.is::<NotRegular>())
        {
            return Self::Refused(error);
        }
        match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::InvalidFilename => Self::Absent(error),
            _ => Self::Failed(error),
        }
    }

    /// The error of the step that failed.
    pub(crate) fn into_error(self) -> io::Error {
        match self {
            Self::Absent(error) | Self::Refused(error) | Self::Failed(error) => error,
        }
    }
}

/// Whether `error` is of the kind `PermissionDenied` without an error code
/// of the operating system.
fn escapes(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied && error.raw_os_error().is_none()
}

/// The entry is not a regular file.
#[derive(Debug)]
struct NotRegular;

impl fmt::Display for NotRegular {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a regular file")
    }
}

impl std::error::Error for NotRegular {}

/// The error of an entry that is not a regular file.
fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, NotRegular)
}

/// Canonicalizes the longest prefix of `path` that resolves, popping trailing
/// components while `retry` accepts the failure. Returns the canonical prefix
/// and the popped components in path order. A prefix that empties out
/// resolves the current directory.
pub(crate) fn canonicalize_existing_prefix(
    path: &Path,
    retry: impl Fn(&io::Error) -> bool,
) -> io::Result<(PathBuf, Vec<OsString>)> {
    let mut candidate = path.to_path_buf();
    let mut suffix = Vec::new();
    let canonical = loop {
        let probe = if candidate.as_os_str().is_empty() {
            Path::new(".")
        } else {
            candidate.as_path()
        };
        match probe.canonicalize() {
            Ok(canonical) => break canonical,
            Err(error) if retry(&error) => {
                // file_name() omits `.` and `..`; keep them so that callers can
                // resolve or refuse them against the existing prefix.
                let Some(Component::Normal(_) | Component::CurDir | Component::ParentDir) =
                    candidate.components().next_back()
                else {
                    return Err(error);
                };
                let component = candidate
                    .components()
                    .next_back()
                    .map(|component| component.as_os_str().to_os_string())
                    .ok_or(error)?;
                candidate.pop();
                suffix.push(component);
            }
            Err(error) => return Err(error),
        }
    };
    suffix.reverse();
    Ok((canonical, suffix))
}

/// A regular file opened for reading, with the status of the file that
/// [`Opened::regular`] read when it opened it.
pub(crate) struct Opened {
    pub(crate) file: fs::File,
    pub(crate) metadata: fs::Metadata,
}

impl Opened {
    /// The file at `path` in `dir`, opened for reading, and its status, read
    /// once; the error of [`not_regular`] when that status is not the one of
    /// a regular file.
    pub(crate) fn regular(dir: &Dir, path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        crate::platform::nonblocking(&mut options);
        let file = dir.open_with(path, &options)?.into_std();
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(not_regular());
        }
        Ok(Self { file, metadata })
    }
}

#[cfg(test)]
impl Opened {
    /// `file` with its status now.
    pub(crate) fn of(file: fs::File) -> Self {
        let metadata = file.metadata().unwrap();
        Self { file, metadata }
    }
}

/// The file of [`Opened::regular`].
#[cfg(test)]
pub(crate) fn open_regular(dir: &Dir, path: &Path) -> io::Result<fs::File> {
    Opened::regular(dir, path).map(|opened| opened.file)
}

/// Where a lock or control entry is looked up: through an opened directory
/// capability, or by ambient path when only search permission on the
/// directory is available (for example an ancestor of the site root).
#[derive(Clone, Copy)]
pub(crate) enum Anchor<'a> {
    Capability(&'a Dir),
    Ambient(&'a Path),
}

/// A lock entry could not be opened as a private regular file.
#[derive(Debug)]
pub(crate) enum LockEntryError {
    /// The entry is a symlink, directory, FIFO or other non-regular file.
    NotRegular,
    /// The inode has other names; a lock or record through it would alias them.
    Aliased,
    /// Any other filesystem failure, including a missing entry.
    Io(io::Error),
}
impl From<io::Error> for LockEntryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<LockEntryError> for io::Error {
    fn from(error: LockEntryError) -> Self {
        match error {
            LockEntryError::NotRegular => io::Error::new(
                io::ErrorKind::InvalidData,
                "lock entry is not a regular file",
            ),
            LockEntryError::Aliased => {
                io::Error::new(io::ErrorKind::InvalidData, "lock entry has another name")
            }
            LockEntryError::Io(error) => error,
        }
    }
}
impl LockEntryError {
    pub(crate) fn is_not_found(&self) -> bool {
        matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::NotFound)
    }
}

/// Opens the private regular file `name` used as a lock or control record,
/// creating it when `create` is set. Symlinks are never followed; directories,
/// FIFOs and hard-linked inodes are refused; the descriptor is nonblocking so
/// that a planted special file cannot stall the opener.
pub(crate) fn open_lock_entry(
    anchor: Anchor<'_>,
    name: &Path,
    create: bool,
) -> Result<fs::File, LockEntryError> {
    if create {
        return open_or_make_lock_entry(anchor, name).map(|(file, _)| file);
    }
    if !anchor.is_regular_entry(name)? {
        return Err(LockEntryError::NotRegular);
    }
    checked_lock_file(anchor.open(name, false, false)?)
}

/// [`open_lock_entry`] that creates the entry when it is not there, and
/// whether it created it.
pub(crate) fn open_or_make_lock_entry(
    anchor: Anchor<'_>,
    name: &Path,
) -> Result<(fs::File, bool), LockEntryError> {
    match anchor.open(name, true, true) {
        Ok(file) => return checked_lock_file(file).map(|file| (file, true)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    if !anchor.is_regular_entry(name)? {
        return Err(LockEntryError::NotRegular);
    }
    checked_lock_file(anchor.open(name, true, false)?).map(|file| (file, false))
}

fn checked_lock_file(file: fs::File) -> Result<fs::File, LockEntryError> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(LockEntryError::NotRegular);
    }
    if crate::platform::link_count(&metadata).is_some_and(|links| links != 1) {
        return Err(LockEntryError::Aliased);
    }
    Ok(file)
}

impl Anchor<'_> {
    fn is_regular_entry(self, name: &Path) -> io::Result<bool> {
        Ok(match self {
            Self::Capability(dir) => dir.symlink_metadata(name)?.is_file(),
            Self::Ambient(path) => fs::symlink_metadata(path.join(name))?.is_file(),
        })
    }

    fn open(self, name: &Path, write: bool, create_new: bool) -> io::Result<fs::File> {
        match self {
            Self::Capability(dir) => {
                let mut options = OpenOptions::new();
                options.read(true).write(write).create_new(create_new);
                crate::platform::unfollowed(&mut options);
                Ok(dir.open_with(name, &options)?.into_std())
            }
            Self::Ambient(path) => {
                let mut options = fs::OpenOptions::new();
                options.read(true).write(write).create_new(create_new);
                crate::platform::unfollowed_by_path(&mut options);
                options.open(path.join(name))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
}

/// A lock acquisition failed.
#[derive(Debug)]
pub(crate) enum LockError {
    /// The lock is held incompatibly and waiting was not requested.
    WouldBlock,
    Io(io::Error),
}

/// An advisory lock whose lease ends explicitly when the guard drops.
///
/// A concurrent fork can retain a reference to this open file description
/// until exec. Closing our descriptor alone would then prolong the lease
/// beyond its logical owner; explicit unlock ends it.
#[derive(Debug)]
pub(crate) struct FileLock {
    file: fs::File,
}
impl FileLock {
    pub(crate) fn acquire(file: fs::File, mode: LockMode, wait: bool) -> Result<Self, LockError> {
        let result = match (mode, wait) {
            (LockMode::Shared, true) => fs4::FileExt::lock_shared(&file),
            (LockMode::Exclusive, true) => fs4::FileExt::lock(&file),
            (LockMode::Shared, false) => try_lock_result(fs4::FileExt::try_lock_shared(&file)),
            (LockMode::Exclusive, false) => try_lock_result(fs4::FileExt::try_lock(&file)),
        };
        match result {
            Ok(()) => Ok(Self { file }),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(LockError::WouldBlock),
            Err(error) => Err(LockError::Io(error)),
        }
    }
    pub(crate) fn file_mut(&mut self) -> &mut fs::File {
        &mut self.file
    }
}
fn try_lock_result(result: Result<(), fs4::TryLockError>) -> io::Result<()> {
    result.map_err(|error| match error {
        fs4::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        fs4::TryLockError::Error(error) => error,
    })
}
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs4::FileExt::unlock(&self.file);
    }
}

/// Opens (creating when `write` is set) and locks a lock entry, waiting for
/// incompatible holders. Writers take the exclusive lease, readers the shared one.
pub(crate) fn lock_entry(dir: &Dir, name: &Path, write: bool) -> io::Result<FileLock> {
    let file = open_lock_entry(Anchor::Capability(dir), name, write)?;
    let mode = if write {
        LockMode::Exclusive
    } else {
        LockMode::Shared
    };
    FileLock::acquire(file, mode, true).map_err(|error| match error {
        LockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        LockError::Io(error) => error,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tests::temp_site_root;
    use lets_expect::lets_expect;

    fn swapped_ancestor() -> (bool, String) {
        let parent = temp_site_root("capability_swap");
        let site = parent.join("site");
        let outside = parent.join("outside");
        fs::create_dir_all(site.join("folder")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(site.join("folder/file"), "INSIDE").unwrap();
        fs::write(outside.join("file"), "OUTSIDE").unwrap();
        let root = SiteRoot::open(&site).unwrap();
        // The resolution through the capability gives the path, the
        // namespace is replaced, and the capability opens that path.
        let relative = root.resolved(Path::new("folder/file")).unwrap();
        fs::rename(site.join("folder"), site.join("old-folder")).unwrap();
        std::os::unix::fs::symlink(&outside, site.join("folder")).unwrap();
        let refused = open_regular(&root.dir, &relative).is_err();
        (refused, fs::read_to_string(outside.join("file")).unwrap())
    }

    #[derive(Clone, Copy)]
    enum Planted {
        Regular,
        Absent,
        Symlink,
        Directory,
        HardLink,
        Fifo,
    }
    fn lock_entry_outcome(planted: Planted, create: bool) -> Result<(), String> {
        let site = temp_site_root("lock_entry");
        let name = Path::new(".probe.lock");
        let path = site.join(name);
        match planted {
            Planted::Regular => fs::write(&path, "").unwrap(),
            Planted::Absent => {}
            Planted::Symlink => {
                fs::write(site.join("target"), "").unwrap();
                std::os::unix::fs::symlink("target", &path).unwrap();
            }
            Planted::Directory => fs::create_dir(&path).unwrap(),
            Planted::HardLink => {
                fs::write(&path, "").unwrap();
                fs::hard_link(&path, site.join("alias")).unwrap();
            }
            Planted::Fifo => assert!(
                std::process::Command::new("mkfifo")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success(),
                "FIFO fixture must be created"
            ),
        }
        let dir = Dir::open_ambient_dir(&*site, ambient_authority()).unwrap();
        open_lock_entry(Anchor::Capability(&dir), name, create)
            .map(|_| ())
            .map_err(|error| match error {
                LockEntryError::NotRegular => "not-regular".to_owned(),
                LockEntryError::Aliased => "aliased".to_owned(),
                LockEntryError::Io(error) => format!("{:?}", error.kind()),
            })
    }

    lets_expect! {
        expect(lock_entry_outcome(planted, create)) as the_lock_entry {
            let planted = Planted::Regular;
            let create = false;
            to opens_the_private_regular_file { equal(Ok(())) }
            when the_entry_is_absent {
                let planted = Planted::Absent;
                to reports_not_found { equal(Err("NotFound".to_owned())) }
                when creation_is_requested { let create = true; to creates_it { equal(Ok(())) } }
            }
            when a_symlink_occupies_the_name {
                let planted = Planted::Symlink;
                to refuses_to_follow_it { equal(Err("not-regular".to_owned())) }
                when creation_is_requested { let create = true; to refuses_to_follow_it { equal(Err("not-regular".to_owned())) } }
            }
            when a_directory_occupies_the_name { let planted = Planted::Directory; to refuses_it { equal(Err("not-regular".to_owned())) } }
            when the_inode_has_another_name { let planted = Planted::HardLink; to refuses_the_alias { equal(Err("aliased".to_owned())) } }
            when a_fifo_occupies_the_name { let planted = Planted::Fifo; to refuses_without_waiting_for_a_writer { equal(Err("not-regular".to_owned())) } }
        }
    }

    lets_expect! {
        expect(swapped_ancestor()) as the_replaced_path_ancestor {
            to does_not_follow_the_new_outside_target { equal((true, "OUTSIDE".to_owned())) }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "fs_boundary_specs.rs"]
mod specs;
