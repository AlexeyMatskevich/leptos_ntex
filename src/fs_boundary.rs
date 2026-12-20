//! Filesystem operations anchored to an opened directory.

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use or_poisoned::OrPoisoned;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::OsString,
    fmt, fs,
    hash::{Hash, Hasher},
    io,
    marker::PhantomData,
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
};

/// A directory opened through a capability: the capability through which
/// the files below it are opened, its canonical path, and the paths that
/// named it when it was opened. Which directory it holds is what the
/// function that opened it says.
#[derive(Debug)]
pub(crate) struct Directory {
    dir: Dir,
    canonical: PathBuf,
    /// The spellings of the directory that [`Directory::spelled`] reads.
    spellings: Mutex<Vec<PathBuf>>,
    /// Lock entries kept open by reads.
    kept: KeptLocks,
}

/// The site root that a `site_root` path names, as [`SiteRoot::of_with`]
/// opened it: the [`Directory`] of the root.
#[derive(Debug)]
pub(crate) struct SiteRoot {
    directory: Directory,
}

/// The number of symlinks that [`Directory::traced`] follows for one
/// path.
const LINKS: usize = 40;

/// The site roots that [`SiteRoot::of_with`] opened, by the path that
/// named them and by the [`crate::platform::DirIdentity`] of their
/// directory. An entry gives its root while an `Arc` of the root lives.
///
/// The lock of [`ROOTS`] is taken before the lock of the uses of site roots
/// by static policies, and never while that lock is held; nothing under it
/// reads or changes the file system.
#[derive(Default)]
struct Roots {
    by_configured: HashMap<PathBuf, Weak<SiteRoot>>,
    by_identity: HashMap<crate::platform::DirIdentity, Weak<SiteRoot>>,
}

impl Roots {
    /// The root of the entry of `path` by the path that named it, while an
    /// `Arc` of the root lives.
    fn kept(&self, path: &Path) -> Option<Arc<SiteRoot>> {
        self.by_configured.get(path).and_then(Weak::upgrade)
    }

    /// The root that `path` names after `directory`, with `identity`, was
    /// opened for it: the root of `path` while one lives; otherwise the
    /// root of `identity` while one lives, which takes the spellings of
    /// `directory`; otherwise a new root of `directory`. The root becomes
    /// the root of `path`.
    fn register(
        &mut self,
        path: &Path,
        directory: Directory,
        identity: crate::platform::DirIdentity,
    ) -> Arc<SiteRoot> {
        if let Some(root) = self.kept(path) {
            return root;
        }
        self.by_configured.retain(|_, root| root.strong_count() > 0);
        self.by_identity.retain(|_, root| root.strong_count() > 0);
        let root = match self.by_identity.get(&identity).and_then(Weak::upgrade) {
            Some(root) => {
                root.directory.adopt(directory);
                root
            }
            None => {
                let root = Arc::new(SiteRoot { directory });
                self.by_identity.insert(identity, Arc::downgrade(&root));
                root
            }
        };
        self.by_configured
            .insert(path.to_path_buf(), Arc::downgrade(&root));
        root
    }
}

static ROOTS: LazyLock<Mutex<Roots>> = LazyLock::new(Mutex::default);

/// Where a handler keeps the site root that [`SiteRoot::held`] opened for
/// it.
pub(crate) type RootCell = OnceLock<Arc<SiteRoot>>;

/// What [`SiteRoot::of_with`] found for a path: the site root that the
/// path names, with what the claim took for it, or the [`Place`] of a root
/// whose directory does not exist.
pub(crate) enum Resolution<T = ()> {
    Open(Arc<SiteRoot>, T),
    Missing(Place),
}

impl SiteRoot {
    /// The site root that `path` names, and what `claim` takes for it.
    ///
    /// While an `Arc` of the root that a call returned for `path` lives,
    /// that root. Otherwise [`Place::of`] of `path`: when its missing names
    /// are not empty, [`Resolution::Missing`] with it, and nothing is kept;
    /// otherwise the directory of the place is opened, and the root of
    /// `path` is the root of another path whose directory has the identity
    /// of that directory, while an `Arc` of one lives, or else a new root
    /// of the directory. When the place or the open fails, the
    /// root that a call returned for `path` meanwhile is the root, while an
    /// `Arc` of it lives, and otherwise the error is the error of this
    /// function and nothing is kept.
    ///
    /// `claim` runs once, for the root that this returns, under the lock
    /// under which the root becomes the root of `path`; its error is the
    /// error of this function. The spellings of a root are the canonical
    /// path of its directory and, for each path that names it, the path
    /// that [`std::path::absolute`] gives for that path. Blocking I/O.
    pub(crate) fn of_with<T, E: From<io::Error>>(
        path: &Path,
        claim: impl Fn(&Arc<Self>) -> Result<T, E>,
    ) -> Result<Resolution<T>, E> {
        {
            let roots = ROOTS.lock().or_poisoned();
            if let Some(root) = roots.kept(path) {
                let claimed = claim(&root)?;
                return Ok(Resolution::Open(root, claimed));
            }
        }
        let opened = Place::of(path).and_then(|place| {
            if !place.missing.is_empty() {
                return Ok(Err(place));
            }
            #[cfg(test)]
            crate::checkpoint::blocking(
                crate::checkpoint::BlockingStep::SiteRootOpening,
                crate::checkpoint::Key::path(path),
            )?;
            Directory::opened(&place.existing, path).map(Ok)
        });
        match opened {
            Ok(Ok(opened)) => {
                let (root, claimed) = settle(path, Ok(opened), &claim)?;
                Ok(Resolution::Open(root, claimed))
            }
            Ok(Err(place)) => {
                let roots = ROOTS.lock().or_poisoned();
                match roots.kept(path) {
                    Some(root) => {
                        let claimed = claim(&root)?;
                        Ok(Resolution::Open(root, claimed))
                    }
                    None => Ok(Resolution::Missing(place)),
                }
            }
            Err(error) => {
                let (root, claimed) = settle(path, Err(error), &claim)?;
                Ok(Resolution::Open(root, claimed))
            }
        }
    }

    /// [`SiteRoot::of_with`] of `path` with a claim that takes nothing.
    /// Blocking I/O.
    pub(crate) fn of(path: &Path) -> io::Result<Resolution> {
        Self::of_with(path, |_| Ok::<_, io::Error>(()))
    }

    /// The site root that `path` names, made when its directory does not
    /// exist, and what `claim` takes for it: for
    /// [`Resolution::Open`] of [`SiteRoot::of_with`] of `path` and `claim`,
    /// that root after `precheck` of the canonical path of its directory
    /// and no names; for [`Resolution::Missing`], [`Place::make`] of that
    /// place with `precheck` and `claim`. An error of `precheck` drops what
    /// `claim` took. Blocking I/O.
    pub(crate) fn made<T, E: From<io::Error>>(
        path: &Path,
        precheck: impl FnOnce(&Path, &[OsString]) -> Result<(), E>,
        claim: impl Fn(&Arc<Self>) -> Result<T, E>,
    ) -> Result<(Arc<Self>, T), E> {
        match Self::of_with(path, &claim)? {
            Resolution::Open(root, claimed) => {
                precheck(&root.directory.canonical, &[])?;
                Ok((root, claimed))
            }
            Resolution::Missing(place) => place.make(precheck, claim),
        }
    }

    /// The root in `cell`; when `cell` holds none, [`SiteRoot::of`] of
    /// `path`, whose root `cell` keeps. Blocking I/O.
    pub(crate) fn held(cell: &RootCell, path: &Path) -> io::Result<Resolution> {
        if let Some(root) = cell.get() {
            return Ok(Resolution::Open(root.clone(), ()));
        }
        Ok(match Self::of(path)? {
            Resolution::Open(root, ()) => Resolution::Open(cell.get_or_init(|| root).clone(), ()),
            missing @ Resolution::Missing(_) => missing,
        })
    }

    /// The site root whose directory has `identity`, while an `Arc` of it
    /// lives.
    pub(crate) fn living(identity: &crate::platform::DirIdentity) -> Option<Arc<Self>> {
        ROOTS
            .lock()
            .or_poisoned()
            .by_identity
            .get(identity)
            .and_then(Weak::upgrade)
    }

    /// The directory of the root.
    pub(crate) fn directory(&self) -> &Directory {
        &self.directory
    }
}

/// The root of `path` under the lock of [`ROOTS`]: the root of `path`
/// while one lives, otherwise [`Roots::register`] of what `opened` opened,
/// whose error is the error of this function; and `claim` of that root,
/// under the same lock.
fn settle<T, E: From<io::Error>>(
    path: &Path,
    opened: io::Result<(Directory, crate::platform::DirIdentity)>,
    claim: impl Fn(&Arc<SiteRoot>) -> Result<T, E>,
) -> Result<(Arc<SiteRoot>, T), E> {
    let mut roots = ROOTS.lock().or_poisoned();
    let root = match roots.kept(path) {
        Some(root) => root,
        None => {
            let (directory, identity) = opened?;
            roots.register(path, directory, identity)
        }
    };
    let claimed = claim(&root)?;
    Ok((root, claimed))
}

#[cfg(test)]
impl SiteRoot {
    /// The site root at `path` for a specification: the root of
    /// [`Resolution::Open`] of [`SiteRoot::of`] of `path`, and the error of
    /// the kind `NotFound` for [`Resolution::Missing`]. Blocking I/O.
    pub(crate) fn existing(path: &Path) -> io::Result<Arc<Self>> {
        match Self::of(path)? {
            Resolution::Open(root, ()) => Ok(root),
            Resolution::Missing(_) => Err(io::ErrorKind::NotFound.into()),
        }
    }
}

/// Where the directory of a site root that does not exist would be: the
/// canonical path of the longest prefix of the path that exists, and the
/// names after it, which do not exist.
#[derive(Debug)]
pub(crate) struct Place {
    existing: PathBuf,
    missing: Vec<OsString>,
    /// The path for which this place was found.
    configured: PathBuf,
}

impl Place {
    /// The place that `path` names: [`canonicalize_existing_prefix`] of
    /// `path`, taking the error kind `NotFound` for a name that does not
    /// exist, and the names after that prefix applied to it in order: a
    /// `..` removes the last name, a `.` is skipped, and after each name
    /// the path is canonicalized again when it resolves. Of the path that
    /// this gives, [`canonicalize_existing_prefix`] again gives the
    /// existing prefix and the missing names. Another error of a
    /// canonicalization is the error of this function. Blocking I/O.
    #[allow(
        clippy::disallowed_methods,
        reason = "the place of a site_root path is where the path is resolved into a site root"
    )]
    fn of(path: &Path) -> io::Result<Self> {
        let not_found = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
        let (existing, names) = canonicalize_existing_prefix(path, not_found)?;
        let mut anchored = existing;
        for name in &names {
            if name == ".." {
                anchored.pop();
            } else if name != "." {
                anchored.push(name);
            }
            // A `..` can expose an existing directory followed by more
            // names; each exposed prefix is resolved before it is extended.
            if let Ok(canonical) = anchored.canonicalize() {
                anchored = canonical;
            }
        }
        let (existing, missing) = canonicalize_existing_prefix(&anchored, not_found)?;
        Ok(Self {
            existing,
            missing,
            configured: path.to_path_buf(),
        })
    }

    /// The path of the directory of the place.
    fn path(&self) -> PathBuf {
        let mut path = self.existing.clone();
        path.extend(&self.missing);
        path
    }

    /// Makes the directory of the place and returns its site root, with
    /// what `claim` takes for it. `precheck` gets the existing prefix and
    /// the missing names first, and nothing is made when it fails; then the
    /// missing directories are made, and the directory is opened and
    /// becomes the root of the path of the place as [`SiteRoot::of_with`]
    /// says, with `claim` under the same lock. Blocking I/O.
    #[allow(
        clippy::disallowed_methods,
        reason = "the directory of a site root that does not exist is made here"
    )]
    pub(crate) fn make<T, E: From<io::Error>>(
        self,
        precheck: impl FnOnce(&Path, &[OsString]) -> Result<(), E>,
        claim: impl Fn(&Arc<SiteRoot>) -> Result<T, E>,
    ) -> Result<(Arc<SiteRoot>, T), E> {
        precheck(&self.existing, &self.missing)?;
        let path = self.path();
        fs::create_dir_all(&path)?;
        #[cfg(test)]
        crate::checkpoint::blocking(
            crate::checkpoint::BlockingStep::SiteRootOpening,
            crate::checkpoint::Key::path(&self.configured),
        )?;
        settle(
            &self.configured,
            Directory::opened(&path, &self.configured),
            claim,
        )
    }

    /// The error of the lookup of the names of the page file `file` when
    /// its kind is `InvalidFilename`; `None` when the lookup succeeds or
    /// fails with an error of another kind. Each name of `file` in order is
    /// looked up, without following a link, in the existing prefix of the
    /// place, opened with ambient authority; a lookup that fails with the
    /// kind `NotFound` goes on to the next name, and a lookup that fails
    /// with another kind ends the lookup with its error. `None` also when
    /// the existing prefix is not opened. Blocking I/O.
    #[allow(
        clippy::disallowed_methods,
        reason = "the names of a page are looked up on the volume of a site root that does not exist"
    )]
    pub(crate) fn unstorable(&self, file: &crate::path::Relative) -> Option<io::Error> {
        let dir = Dir::open_ambient_dir(&self.existing, ambient_authority()).ok()?;
        let looked_up =
            file.as_path()
                .iter()
                .try_for_each(|name| match dir.symlink_metadata(name) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    looked_up => looked_up.map(drop),
                });
        match looked_up {
            Err(error) if error.kind() == io::ErrorKind::InvalidFilename => Some(error),
            Ok(()) | Err(_) => None,
        }
    }
}

/// Where the route of a package directory keeps the directory that
/// [`Directory::held`] opened for it.
pub(crate) type DirectoryCell = OnceLock<Arc<Directory>>;

impl Directory {
    /// The directory at `at`, opened: its canonical path, and the
    /// capability of the directory at that path, opened with ambient
    /// authority. Its spellings are the canonical path and the path that
    /// [`std::path::absolute`] gives for `configured`. With the
    /// [`crate::platform::DirIdentity`] of the opened directory. Blocking
    /// I/O.
    #[allow(
        clippy::disallowed_methods,
        reason = "a directory is opened here from the path that names it"
    )]
    fn opened(at: &Path, configured: &Path) -> io::Result<(Self, crate::platform::DirIdentity)> {
        let canonical = at.canonicalize()?;
        let dir = Dir::open_ambient_dir(&canonical, ambient_authority())?;
        let identity = crate::platform::dir_identity(&dir, &canonical)?;
        let mut spellings = vec![canonical.clone()];
        let configured = std::path::absolute(configured)?;
        if configured != canonical {
            spellings.push(configured);
        }
        let directory = Self {
            dir,
            canonical,
            spellings: Mutex::new(spellings),
            kept: KeptLocks::new(KEPT_LOCKS),
        };
        Ok((directory, identity))
    }

    /// Adds the spellings of `other` that this directory does not have.
    fn adopt(&self, other: Self) {
        let mut spellings = self.spellings.lock().or_poisoned();
        for spelling in other
            .spellings
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            if !spellings.contains(&spelling) {
                spellings.push(spelling);
            }
        }
    }

    /// The package directory at `path`: the directory in `cell`; when
    /// `cell` holds none, the directory at `path`, opened, which `cell`
    /// keeps. A failure keeps nothing. Blocking I/O.
    pub(crate) fn held(cell: &DirectoryCell, path: &Path) -> io::Result<Arc<Self>> {
        if let Some(directory) = cell.get() {
            return Ok(directory.clone());
        }
        let (directory, _) = Self::opened(path, path)?;
        Ok(cell.get_or_init(|| Arc::new(directory)).clone())
    }

    /// The canonical path of the directory.
    pub(crate) fn canonical(&self) -> &Path {
        &self.canonical
    }

    /// The capability of the directory.
    pub(crate) fn dir(&self) -> &Dir {
        &self.dir
    }

    /// The directories of `relative` below the root, other than the last
    /// name, each opened at its path below the root as [`Directory::below`]
    /// runs a step, in order while they exist. The first directory that
    /// does not exist ends the walk: [`Probe::missing`] holds its name and
    /// the names after it. A failure of an open other than `NotFound` ends
    /// the probe with that error. Then each name in [`Probe::missing`] and
    /// the last name of `relative` is looked up in [`Probe::deepest`]
    /// without following a link, and a failure of a lookup other than
    /// `NotFound` ends the probe with that error. Nothing is made.
    pub(crate) fn probe(&self, relative: &crate::path::Relative) -> io::Result<Probe<'_>> {
        let names = directories_of(relative)?;
        let last = relative.as_path().file_name().ok_or_else(not_regular)?;
        let mut deepest = Reached::Root(&self.dir);
        let mut path = PathBuf::new();
        let mut missing = Vec::new();
        for (index, name) in names.iter().enumerate() {
            match self.open_dir_below(&path.join(name)) {
                Ok(dir) => {
                    deepest = Reached::Opened(dir);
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
    /// holds it, outermost first; none when it is the root. The canonical
    /// path of [`Probe::deepest`] below the root is the one that
    /// [`Directory::canonical_below`] gives for its path, and each directory
    /// that a name of the canonical path ends is opened through the
    /// capability.
    pub(crate) fn ancestry(&self, probe: &Probe<'_>) -> io::Result<Vec<Dir>> {
        self.lineage(probe)
            .map(|lineage| lineage.into_iter().map(|(_, dir)| dir).collect())
    }

    /// [`Directory::ancestry`] of `probe`, each directory with the name
    /// that ends it in the canonical path.
    pub(crate) fn lineage(&self, probe: &Probe<'_>) -> io::Result<Vec<(OsString, Dir)>> {
        if probe.path.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        let (canonical, _) = self.canonical_below(&probe.path)?;
        let mut path = PathBuf::new();
        let mut lineage = Vec::new();
        for component in canonical.components() {
            if let Component::Normal(name) = component {
                path.push(name);
                lineage.push((name.to_os_string(), self.dir.open_dir(&path)?));
            }
        }
        Ok(lineage)
    }

    /// The directory that holds the last name of `relative` and that name:
    /// the directories of `relative` below the root are opened in order,
    /// each at its path below the root as [`Directory::below`] runs a step,
    /// and each is first made by `make` with the directory opened before it
    /// and its name; an error of `make` of the kind
    /// [`io::ErrorKind::AlreadyExists`] is passed over.
    pub(crate) fn destination(
        &self,
        relative: &crate::path::Relative,
        make: impl Fn(&Dir, &Path) -> io::Result<()>,
    ) -> io::Result<(Reached<'_>, OsString)> {
        let names = directories_of(relative)?;
        let mut dir = Reached::Root(&self.dir);
        let mut path = PathBuf::new();
        for name in &names {
            match make(&dir, Path::new(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            path.push(name);
            dir = Reached::Opened(self.open_dir_below(&path)?);
        }
        let name = relative.as_path().file_name().ok_or_else(not_regular)?;
        Ok((dir, name.to_os_string()))
    }

    /// The regular file that `relative` names below the root.
    ///
    /// The entry is looked at in [`Directory::directory_of`] without being
    /// followed; an entry that is a symlink stands for the
    /// canonical path that [`Directory::canonical_below`] gives for
    /// `relative`, and is not a regular file unless the metadata that it
    /// gives is the one of a regular file. [`OpenFault::of`] classifies the
    /// error of the step that fails. [`Directory::read`] is its entry.
    fn locate(&self, relative: &crate::path::Relative) -> Result<Located<'_>, OpenFault> {
        self.locate_path(relative.as_path(), Rc::default())
    }

    /// What `read` gives for the file that [`Directory::locate`] finds for
    /// `relative`. When `read` called [`Located::look_again`] of that file
    /// or of a [`Directory::sibling`] of it, as [`Located::open`] does when
    /// it fails and [`Located::beside`] when it gets no entry in a
    /// directory without a name, what `read` gave is dropped, and this is
    /// what `read` gives for the file of a second locate.
    pub(crate) fn read<T>(
        &self,
        relative: &crate::path::Relative,
        read: impl Fn(&Located<'_>) -> T,
    ) -> Result<T, OpenFault> {
        let (value, again) = self.attempt(relative, &read)?;
        if !again {
            return Ok(value);
        }
        drop(value);
        Ok(self.attempt(relative, &read)?.0)
    }

    /// What `read` gives for the file that [`Directory::locate`] finds for
    /// `relative`, and whether it called [`Located::look_again`].
    fn attempt<T>(
        &self,
        relative: &crate::path::Relative,
        read: &impl Fn(&Located<'_>) -> T,
    ) -> Result<(T, bool), OpenFault> {
        let located = self.locate(relative)?;
        let value = read(&located);
        let again = located.again.get();
        Ok((value, again))
    }

    /// The regular file `<name>.<extension>` next to the file of `located`,
    /// found as [`Directory::locate`] finds a file, in the read of
    /// `located`.
    pub(crate) fn sibling(
        &self,
        located: &Located<'_>,
        extension: &str,
    ) -> Result<Located<'_>, OpenFault> {
        let mut path = located.entry.clone().into_os_string();
        path.push(".");
        path.push(extension);
        self.locate_path(Path::new(&path), located.again.clone())
    }

    fn locate_path(&self, path: &Path, again: Rc<Cell<bool>>) -> Result<Located<'_>, OpenFault> {
        self.located(path, again).map_err(OpenFault::of)
    }

    fn located(&self, path: &Path, again: Rc<Cell<bool>>) -> io::Result<Located<'_>> {
        let (dir, name, entry) = self.directory_of(path)?;
        let metadata = dir.symlink_metadata(&name)?;
        let (dir, name, entry) = if metadata.is_symlink() {
            let (target, followed) = self.canonical_below(path)?;
            if !followed.is_file() {
                return Err(not_regular());
            }
            self.directory_of(&target)?
        } else if metadata.is_file() {
            (dir, name, entry)
        } else {
            return Err(not_regular());
        };
        #[cfg(test)]
        crate::checkpoint::blocking(
            crate::checkpoint::BlockingStep::EntryLocated,
            crate::checkpoint::Key::path(&self.canonical.join(path)),
        )?;
        Ok(Located {
            path: self.canonical.join(&entry),
            root: self,
            dir,
            name,
            entry,
            again,
        })
    }

    /// The directory that holds the entry `path`, as
    /// [`Directory::named_dir_below`] opens and names it, or the root for a
    /// parent that is empty or `.`, the name of the entry in it, and the
    /// path of the entry below the root: the name under the path that names
    /// the directory, or the name alone when that path is `.`. A path
    /// without a last name is the root, which is not a regular file.
    fn directory_of(&self, path: &Path) -> io::Result<(Reached<'_>, OsString, PathBuf)> {
        let name = path.file_name().ok_or_else(not_regular)?;
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() && parent != Path::new(".") => parent,
            _ => {
                return Ok((
                    Reached::Root(&self.dir),
                    name.to_os_string(),
                    PathBuf::from(name),
                ));
            }
        };
        let (dir, named) = self.named_dir_below(parent)?;
        let entry = if named == Path::new(".") {
            PathBuf::from(name)
        } else {
            named.join(name)
        };
        Ok((Reached::Opened(dir), name.to_os_string(), entry))
    }
}

/// The steps that run at a path below the root of a [`Directory`] and the
/// paths that [`Directory::traced`] makes for them.
mod beneath {
    use super::{Directory, LINKS, escape, escapes};
    use cap_std::fs::{Dir, Metadata};
    use or_poisoned::OrPoisoned;
    use std::{
        ffi::OsString,
        io,
        path::{Component, Path, PathBuf},
    };

    impl Directory {
        /// [`Dir::open_dir`] of the capability of the root at `path`, a path
        /// below the root, as [`Directory::below`] runs a step.
        pub(super) fn open_dir_below(&self, path: &Path) -> io::Result<Dir> {
            self.below(path, |path| self.dir.open_dir(path))
        }

        /// [`Directory::open_dir_below`] of `path`, and the path below the
        /// root that names the directory: `path` when the step at `path`
        /// opens it, and otherwise the path that [`Directory::named`] gives
        /// for the path at which the step opens it.
        pub(super) fn named_dir_below(&self, path: &Path) -> io::Result<(Dir, PathBuf)> {
            self.below(path, |at| {
                let dir = self.dir.open_dir(at)?;
                #[cfg(test)]
                crate::checkpoint::observed(
                    crate::checkpoint::Observed::DirectoryOpened,
                    crate::checkpoint::Key::address(self),
                );
                let named = if at == path {
                    path.to_path_buf()
                } else {
                    self.named(at)?
                };
                Ok((dir, named))
            })
        }

        /// The canonical path below the root of what `path`, a path below
        /// the root, names, and the metadata of what it names: as
        /// [`Directory::below`] runs a step, [`Dir::metadata`] of the
        /// capability of the root at the path, whose error is the error of
        /// the step, then [`Directory::named`] of the same path.
        pub(super) fn canonical_below(&self, path: &Path) -> io::Result<(PathBuf, Metadata)> {
            self.below(path, |path| {
                let followed = self.dir.metadata(path)?;
                Ok((self.named(path)?, followed))
            })
        }

        /// The path that [`Directory::traced`] gives for `path`, a path at
        /// which a step of [`Directory::below`] has reached what it names.
        fn named(&self, path: &Path) -> io::Result<PathBuf> {
            self.traced(path).map(|(names, _)| names)
        }

        /// `step` at `path`, a path below the root; when it fails with an
        /// error for which [`escapes`] holds, `step` at the path that
        /// [`Directory::resolved`] gives for `path`, whose error is then the
        /// error of this function. Blocking I/O.
        fn below<T>(&self, path: &Path, step: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
            match step(path) {
                Err(error) if escapes(&error) => step(&self.resolved(path)?),
                result => result,
            }
        }

        /// The path that [`Directory::traced`] gives for `path`, followed by
        /// the text of the [`End`] that it gives.
        fn resolved(&self, path: &Path) -> io::Result<PathBuf> {
            let (resolved, end) = self.traced(path)?;
            let mut resolved = resolved.into_os_string();
            resolved.push(end.text());
            Ok(resolved.into())
        }

        /// The path below the root, without symlinks, that `path` names in
        /// the directory of the root, `.` for the root, and the strongest
        /// [`End`] of `path` and of the targets that stand in the place of
        /// its last component.
        ///
        /// From the root, each component of `path` is looked up through the
        /// capability without following it, below the names that the
        /// components before it reached: after a lookup that finds no
        /// symlink, a name is taken, a `.` is passed over, and a `..` takes
        /// back the last name taken.
        /// A symlink is replaced by its target, read through the capability.
        /// A relative target stands in the place of the symlink. An absolute
        /// target that one of the spellings of the root (see
        /// [`Directory::opened`]) is a prefix of, by components, stands for
        /// the names after the longest such spelling, taken from the root.
        ///
        /// The error of a lookup or a read is the error of this function;
        /// an absolute target that no spelling is a prefix of, and a root or
        /// a prefix among the components, give an error for which
        /// [`escapes`] holds, and more than [`LINKS`] symlinks give the error
        /// of [`crate::platform::too_many_links`]. Blocking I/O.
        fn traced(&self, path: &Path) -> io::Result<(PathBuf, End)> {
            let mut names = Vec::new();
            push_names(&mut names, path)?;
            let mut end = End::of(path);
            let mut resolved = PathBuf::new();
            let mut links = 0;
            while let Some(name) = names.pop() {
                let entry = resolved.join(name.as_path());
                let metadata = self.dir.symlink_metadata(&entry)?;
                if metadata.is_symlink() {
                    links += 1;
                    if links > LINKS {
                        return Err(crate::platform::too_many_links());
                    }
                    let target = self.dir.read_link_contents(&entry)?;
                    if names.is_empty() {
                        end = end.max(End::of(&target));
                    }
                    if target.has_root() {
                        resolved.clear();
                        push_names(&mut names, &self.spelled(&target)?)?;
                    } else {
                        push_names(&mut names, &target)?;
                    }
                    continue;
                }
                match name {
                    Name::Normal(name) => resolved.push(name),
                    Name::Current => {}
                    Name::Parent => {
                        resolved.pop();
                    }
                }
            }
            if resolved.as_os_str().is_empty() {
                resolved.push(".");
            }
            Ok((resolved, end))
        }

        /// The names of `target` after the longest spelling of the root that
        /// is a prefix of it, by components; the error for which [`escapes`]
        /// holds when no spelling is.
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
    }

    /// A component of a path that [`Directory::traced`] looks up.
    enum Name {
        Normal(OsString),
        Current,
        Parent,
    }

    impl Name {
        /// The text of the component.
        fn as_path(&self) -> &Path {
            match self {
                Self::Normal(name) => Path::new(name),
                Self::Current => Path::new("."),
                Self::Parent => Path::new(".."),
            }
        }
    }

    /// Pushes the components of `path` onto `names`, last first, so that
    /// the first is popped first; a root or a prefix gives an error for
    /// which [`escapes`] holds.
    fn push_names(names: &mut Vec<Name>, path: &Path) -> io::Result<()> {
        let mut components = Vec::new();
        for component in path.components() {
            components.push(match component {
                Component::Normal(name) => Name::Normal(name.to_os_string()),
                Component::CurDir => Name::Current,
                Component::ParentDir => Name::Parent,
                Component::RootDir | Component::Prefix(_) => return Err(escape()),
            });
        }
        names.extend(components.into_iter().rev());
        Ok(())
    }

    /// What the separators and `.` after the last component of a path ask
    /// of what the path names, weakest first.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum End {
        /// Nothing follows the last component.
        Nothing,
        /// A directory: separators and no `.` follow the last component.
        Directory,
        /// A directory that can be searched: a `.` follows the last
        /// component.
        Searched,
    }

    impl End {
        /// What the text of `path` after its last component asks.
        fn of(path: &Path) -> Self {
            let body = path.components().as_path().as_os_str().len();
            let end = &path.as_os_str().as_encoded_bytes()[body..];
            if end.contains(&b'.') {
                Self::Searched
            } else if end.is_empty() {
                Self::Nothing
            } else {
                Self::Directory
            }
        }

        /// The text that asks what `self` asks after a path.
        fn text(self) -> &'static str {
            match self {
                Self::Nothing => "",
                Self::Directory => "/",
                Self::Searched => "/.",
            }
        }
    }
}

/// The directory that a walk below the root of a [`Directory`] reached:
/// the capability of the root itself, or a directory opened below it.
#[derive(Debug)]
pub(crate) enum Reached<'a> {
    Root(&'a Dir),
    Opened(Dir),
}

impl std::ops::Deref for Reached<'_> {
    type Target = Dir;

    fn deref(&self) -> &Dir {
        match self {
            Self::Root(dir) => dir,
            Self::Opened(dir) => dir,
        }
    }
}

impl<'a> Reached<'a> {
    /// The same directory once more: the root by reference, a directory
    /// opened below it by a duplicate of its descriptor.
    #[allow(
        clippy::disallowed_methods,
        reason = "a directory below the root is duplicated here, and the root is not"
    )]
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Root(dir) => Self::Root(dir),
            Self::Opened(dir) => Self::Opened(dir.try_clone()?),
        })
    }
}

/// What [`Directory::probe`] found of the directories of a path.
pub(crate) struct Probe<'a> {
    /// The last directory of the path that exists, or the root.
    pub(crate) deepest: Reached<'a>,
    /// The path of [`Probe::deepest`] below the root, as the path names it.
    path: PathBuf,
    /// The names of the directories of the path below
    /// [`Probe::deepest`], in order, that do not exist.
    pub(crate) missing: Vec<OsString>,
}

/// The error of a path that leads out of the directory, for which
/// [`escapes`] holds.
fn escape() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "file escapes site_root")
}

/// The names of `relative` other than the last.
fn directories_of(relative: &crate::path::Relative) -> io::Result<Vec<OsString>> {
    let parent = relative.as_path().parent().ok_or_else(not_regular)?;
    Ok(parent.iter().map(std::ffi::OsStr::to_os_string).collect())
}

/// The key of a site root by which the uses of the root are kept: the
/// root itself, compared by its address. A key holds its root.
#[derive(Clone, Debug)]
pub(crate) struct RootKey(Arc<SiteRoot>);

impl RootKey {
    /// The key of `root`.
    pub(crate) fn of_root(root: &Arc<SiteRoot>) -> Self {
        Self(root.clone())
    }

    /// The root of the key.
    pub(crate) fn root(&self) -> &Arc<SiteRoot> {
        &self.0
    }
}

impl PartialEq for RootKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RootKey {}

impl Hash for RootKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

/// A regular file below a site root, as [`Directory::locate`] found it.
pub(crate) struct Located<'a> {
    /// The root of the entry.
    root: &'a Directory,
    /// The directory that holds the entry.
    dir: Reached<'a>,
    /// The name of the entry in its directory.
    name: OsString,
    /// The path of the entry below the root.
    entry: PathBuf,
    /// `entry` under the canonical path of the root.
    path: PathBuf,
    /// Whether [`Directory::read`] of the entry looks its path up again,
    /// shared with the siblings of the entry.
    again: Rc<Cell<bool>>,
}

impl<'a> Located<'a> {
    fn dir(&self) -> &Dir {
        &self.dir
    }

    /// Opens the file with [`crate::platform::open_entry`], checked as
    /// [`Opened::regular`] checks its open, with [`OpenFault::of`] of an
    /// error; an error for which [`crate::platform::names_a_symlink`] holds
    /// is the error of an entry that is not a regular file. A failure calls
    /// [`Located::look_again`].
    pub(crate) fn open(&self) -> Result<Opened, OpenFault> {
        let opened = crate::platform::open_entry(self.dir(), &self.name).map_err(|error| {
            if crate::platform::names_a_symlink(&error) {
                not_regular()
            } else {
                error
            }
        });
        Opened::checked(self.dir(), Path::new(&self.name), opened).map_err(|error| {
            self.look_again();
            OpenFault::of(error)
        })
    }

    /// The shared lock of the lock entry `name` beside the entry, or `None`
    /// when `name` is not found: a kept file, taken below the root only while
    /// a lookup of `name` gives its object, else [`open_lock_entry`] of `name`.
    pub(crate) fn shared_lock(&self, name: &Path) -> io::Result<Option<SharedLock<'a>>> {
        let home = &self.root.kept;
        let kept = match &self.dir {
            Reached::Root(_) => home.take(&KeptBy::InTheRoot(name.to_path_buf())),
            Reached::Opened(dir) => match Anchor::Capability(dir).entry(name) {
                Ok(NamedEntry {
                    regular: true,
                    object: Some(object),
                }) => home.take(&KeptBy::Object(object)),
                _ => None,
            },
        };
        let shareable = match kept {
            Some(shareable) => shareable,
            None => match self.open_shareable(name)? {
                Some(shareable) => shareable,
                None => return Ok(None),
            },
        };
        let key = match self.dir {
            Reached::Root(_) => Some(KeptBy::InTheRoot(name.to_path_buf())),
            Reached::Opened(_) => shareable.object.map(KeptBy::Object),
        };
        let lock = FileLock::acquire_known(shareable.file, shareable.object, LockMode::Shared)?;
        Ok(Some(SharedLock { lock, key, home }))
    }

    fn open_shareable(&self, name: &Path) -> io::Result<Option<Shareable>> {
        let opened = match open_lock_entry(Anchor::Capability(self.dir()), name, false) {
            Ok(opened) => opened,
            Err(error) if error.is_not_found() => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        #[cfg(test)]
        crate::checkpoint::observed(
            crate::checkpoint::Observed::LockEntryOpened,
            crate::checkpoint::Key::address(self.root),
        );
        Ok(Some(Shareable {
            object: crate::platform::object(&opened.metadata),
            file: opened.file,
        }))
    }

    /// Has [`Directory::read`] of the entry look its path up once more when
    /// the entry is of its first locate.
    pub(crate) fn look_again(&self) {
        self.again.set(true);
    }

    /// What `open` gives for the directory that holds the entry and the
    /// name of the entry in it, but for anything other than `Ok(Some)` in a
    /// directory that [`named`] does not find named: nothing can be found
    /// in that directory, so this calls [`Located::look_again`] and gives
    /// the error of [`OpenFault::Absent`], or of [`OpenFault::of`] of an
    /// error of [`named`].
    pub(crate) fn beside<T, E: From<OpenFault>>(
        &self,
        open: impl FnOnce(&Dir, &Path) -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        let opened = open(self.dir(), Path::new(&self.name));
        if let Ok(Some(_)) = opened {
            return opened;
        }
        let fault = match named(self.dir()) {
            Ok(true) => return opened,
            Ok(false) => OpenFault::of(io::Error::new(
                io::ErrorKind::NotFound,
                "the directory of the entry has been removed",
            )),
            Err(error) => OpenFault::of(error),
        };
        self.look_again();
        Err(fault.into())
    }

    /// The path of the entry below the root, under the canonical path of
    /// the root.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// An open lock entry on which this process holds no lock.
#[derive(Debug)]
struct Shareable {
    file: fs::File,
    object: Option<crate::platform::Object>,
}

const KEPT_LOCKS: usize = 64;

/// What a kept lock entry is found by.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum KeptBy {
    /// The name of an entry of the root.
    InTheRoot(PathBuf),
    /// The object of an entry below the root.
    Object(crate::platform::Object),
}

/// At most `room` open lock entries by [`KeptBy`]; a taken entry is no
/// longer kept.
#[derive(Debug)]
struct KeptLocks {
    room: usize,
    entries: Mutex<KeptEntries>,
}

#[derive(Debug, Default)]
struct KeptEntries {
    count: usize,
    by_key: HashMap<KeptBy, Vec<Shareable>>,
}

impl KeptEntries {
    fn pop(&mut self, key: &KeptBy) -> Option<Shareable> {
        let entries = self.by_key.get_mut(key)?;
        let popped = entries.pop();
        if entries.is_empty() {
            self.by_key.remove(key);
        }
        self.count -= usize::from(popped.is_some());
        popped
    }

    fn push(&mut self, key: KeptBy, shareable: Shareable) {
        self.by_key.entry(key).or_default().push(shareable);
        self.count += 1;
    }
}

impl KeptLocks {
    fn new(room: usize) -> Self {
        Self {
            room,
            entries: Mutex::default(),
        }
    }

    fn take(&self, key: &KeptBy) -> Option<Shareable> {
        self.entries.lock().or_poisoned().pop(key)
    }

    /// Keeps `shareable` for `key`; when full, closes an entry of another
    /// key in its place, or else `shareable`, outside the mutex.
    fn keep(&self, key: KeptBy, shareable: Shareable) {
        let closed = {
            let mut kept = self.entries.lock().or_poisoned();
            if kept.count < self.room {
                kept.push(key, shareable);
                None
            } else {
                let other = kept.by_key.keys().find(|other| **other != key).cloned();
                match other {
                    Some(other) => {
                        let closed = kept.pop(&other);
                        kept.push(key, shareable);
                        closed
                    }
                    None => Some(shareable),
                }
            }
        };
        drop(closed);
    }
}

/// A lock of [`Located::shared_lock`].
pub(crate) struct SharedLock<'a> {
    lock: FileLock,
    /// `None` when its file is not kept.
    key: Option<KeptBy>,
    home: &'a KeptLocks,
}

impl<'a> SharedLock<'a> {
    /// Unlocks; the entry stays open when the unlock succeeds.
    pub(crate) fn release(self) -> Released<'a> {
        let entry = self.lock.unlocked();
        Released {
            kept: self.key.zip(entry),
            home: self.home,
        }
    }
}

/// An unlocked entry; dropped, it is closed.
pub(crate) struct Released<'a> {
    /// `None` when the entry is closed or not kept.
    kept: Option<(KeptBy, Shareable)>,
    home: &'a KeptLocks,
}

impl Released<'_> {
    /// Hands the entry to [`KeptLocks::keep`], or closes it without a key.
    pub(crate) fn keep(self) {
        if let Some((key, entry)) = self.kept {
            self.home.keep(key, entry);
        }
    }
}

/// Why [`Directory::read`], [`Directory::sibling`] or [`Located::open`]
/// gives no file, with the error of the step that failed.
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
        if escapes(&error) || is_not_regular(&error) {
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

/// Whether `error` is an error of [`not_regular`].
fn is_not_regular(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<NotRegular>())
}

/// Canonicalizes the longest prefix of `path` that resolves, popping trailing
/// components while `retry` accepts the failure. Returns the canonical prefix
/// and the popped components in path order. A prefix that empties out
/// resolves the current directory.
#[allow(
    clippy::disallowed_methods,
    reason = "the place of a site_root path is where the path is resolved into a site root"
)]
fn canonicalize_existing_prefix(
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

/// [`canonicalize_existing_prefix`] for a specification.
#[cfg(test)]
pub(crate) fn existing_prefix(
    path: &Path,
    retry: impl Fn(&io::Error) -> bool,
) -> io::Result<(PathBuf, Vec<OsString>)> {
    canonicalize_existing_prefix(path, retry)
}

/// A regular file, opened, with its status, read once when it was opened.
pub(crate) struct Opened {
    pub(crate) file: fs::File,
    pub(crate) metadata: fs::Metadata,
}

impl Opened {
    /// The file at `path` in `dir`, opened for reading, and its status, read
    /// once; the error of [`not_regular`] when that status is not the one of
    /// a regular file, and when the open fails with an error for which
    /// [`crate::platform::names_no_regular_file`] holds or the status of the
    /// entry, read through `dir` after that with symlinks followed, is read
    /// and is not the one of a regular file; any other error of the open as
    /// it is. On Unix, the descriptor of the file carries `O_NONBLOCK`,
    /// which [`crate::platform::nonblocking`] sets.
    pub(crate) fn regular(dir: &Dir, path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        crate::platform::nonblocking(&mut options);
        let opened = dir.open_with(path, &options);
        Self::checked(dir, path, opened.map(cap_std::fs::File::into_std))
    }

    /// `opened`, of `path` in `dir`, checked as [`Opened::regular`] checks
    /// its open.
    fn checked(dir: &Dir, path: &Path, opened: io::Result<fs::File>) -> io::Result<Self> {
        let file = match opened {
            Ok(file) => file,
            Err(error) => {
                #[cfg(test)]
                crate::checkpoint::blocking(
                    crate::checkpoint::BlockingStep::OpenFailed,
                    crate::checkpoint::Key::address(dir),
                )?;
                return Err(
                    if crate::platform::names_no_regular_file(&error)
                        || dir.metadata(path).is_ok_and(|status| !status.is_file())
                    {
                        not_regular()
                    } else {
                        error
                    },
                );
            }
        };
        Self::of_status(file)
    }

    /// `file` with its status, read here; the error of [`not_regular`]
    /// when the status is not the one of a regular file.
    #[allow(
        clippy::disallowed_methods,
        reason = "the status of an opened file is read here, once"
    )]
    fn of_status(file: fs::File) -> io::Result<Self> {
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

/// Where an entry that the adapter names beside pages is looked up: through
/// an opened directory capability, or by ambient path when only search
/// permission on the directory is available (for example an ancestor of the
/// site root).
#[derive(Clone, Copy)]
pub(crate) enum Anchor<'a> {
    Capability(&'a Dir),
    Ambient(&'a Path),
}

/// A lock entry could not be opened as a regular file.
#[derive(Debug)]
pub(crate) enum LockEntryError {
    /// The entry is refused as not a regular file: [`Anchor::accept`] says
    /// when.
    NotRegular,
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
            LockEntryError::Io(error) => error,
        }
    }
}
impl LockEntryError {
    pub(crate) fn is_not_found(&self) -> bool {
        matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::NotFound)
    }
}

/// Opens the regular file `name` used as a lock or control record: with
/// `create`, the file of [`open_or_make_lock_entry`]; without it, what
/// [`Anchor::accept`] gives for its open for reading. On Unix, the
/// descriptor is nonblocking so that a planted special file cannot stall
/// the opener.
pub(crate) fn open_lock_entry(
    anchor: Anchor<'_>,
    name: &Path,
    create: bool,
) -> Result<Opened, LockEntryError> {
    if create {
        return open_or_make_lock_entry(anchor, name).map(|(opened, _)| opened);
    }
    anchor.opened(name, crate::platform::Access::Read)
}

/// What [`Anchor::accept`] gives for the open of `name` for reading and
/// writing; `None` when the entry is not found in a directory that still
/// has a name. In a directory that has been removed, the `NotFound` error
/// is returned, and an error of [`Anchor::named`] is returned as
/// [`LockEntryError::Io`].
pub(crate) fn open_existing_lock_entry(
    anchor: Anchor<'_>,
    name: &Path,
) -> Result<Option<Opened>, LockEntryError> {
    match anchor.opened(name, crate::platform::Access::ReadWrite) {
        Err(error) if error.is_not_found() && anchor.named()? => Ok(None),
        opened => opened.map(Some),
    }
}

/// The lock entry `name`, opened for reading and writing, and whether this
/// created it: what [`Anchor::accept`] gives for its creation, or, when the
/// creation finds the name taken, for its open for reading and writing.
pub(crate) fn open_or_make_lock_entry(
    anchor: Anchor<'_>,
    name: &Path,
) -> Result<(Opened, bool), LockEntryError> {
    match anchor.open(name, crate::platform::Access::CreateNew) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => anchor
            .opened(name, crate::platform::Access::ReadWrite)
            .map(|opened| (opened, false)),
        created => anchor.accept(name, created).map(|opened| (opened, true)),
    }
}

/// What the lookup of an entry that the adapter names beside pages reads,
/// without following a symlink.
struct NamedEntry {
    /// Whether the entry is a regular file.
    regular: bool,
    /// Its object: [`crate::platform::capability_object`] through a
    /// capability, [`crate::platform::object`] by path.
    object: Option<crate::platform::Object>,
}

/// Whether `dir` still has a name: `false` when its link count
/// ([`crate::platform::capability_link_count`]) is 0.
fn named(dir: &Dir) -> io::Result<bool> {
    Ok(crate::platform::capability_link_count(&dir.dir_metadata()?) != Some(0))
}

impl Anchor<'_> {
    /// The key of the directory: the [`crate::checkpoint::Key::Object`] of a
    /// capability, or its address when its status gives no object, and the
    /// path of a path.
    #[cfg(test)]
    fn key(self) -> crate::checkpoint::Key {
        match self {
            Self::Capability(dir) => dir
                .dir_metadata()
                .ok()
                .as_ref()
                .and_then(crate::platform::capability_object)
                .map_or_else(
                    || crate::checkpoint::Key::address(dir),
                    crate::checkpoint::Key::Object,
                ),
            Self::Ambient(path) => crate::checkpoint::Key::path(path),
        }
    }

    /// Whether the directory still has a name: [`named`] of a capability,
    /// and `true` for a path.
    fn named(self) -> io::Result<bool> {
        match self {
            Self::Capability(dir) => named(dir),
            Self::Ambient(_) => Ok(true),
        }
    }

    /// What the entry `name` of the directory is, read without following a
    /// symlink: the one lookup of an entry that the adapter names beside
    /// pages.
    fn entry(self, name: &Path) -> io::Result<NamedEntry> {
        #[cfg(test)]
        crate::checkpoint::noted(
            crate::checkpoint::Observed::LockEntryLookedUp,
            self.key(),
            || name.display().to_string(),
        );
        let (regular, object) = match self {
            Self::Capability(dir) => {
                let metadata = dir.symlink_metadata(name)?;
                (
                    metadata.is_file(),
                    crate::platform::capability_object(&metadata),
                )
            }
            Self::Ambient(path) => {
                let metadata = fs::symlink_metadata(path.join(name))?;
                (metadata.is_file(), crate::platform::object(&metadata))
            }
        };
        Ok(NamedEntry { regular, object })
    }

    /// Whether `name` holds an entry of any type, by [`Anchor::entry`]: an
    /// error other than `NotFound` is returned as it is.
    pub(crate) fn holds(self, name: &Path) -> io::Result<bool> {
        match self.entry(name) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// What [`Anchor::accept`] gives for the open of the lock entry `name`
    /// as `access` asks.
    fn opened(
        self,
        name: &Path,
        access: crate::platform::Access,
    ) -> Result<Opened, LockEntryError> {
        self.accept(name, self.open(name, access))
    }

    /// What `opened`, the result of an open or of a creation of the lock
    /// entry `name` that did not follow a symlink at `name`, gives: the
    /// first of these that applies.
    ///
    /// 1. an opened file: [`Opened`] with its status, read once, or
    ///    [`LockEntryError::NotRegular`] when that status is not the one of
    ///    a regular file; what the name holds after the open is not read;
    /// 2. an error of the kind `NotFound`: [`LockEntryError::Io`] with it;
    /// 3. another error: [`LockEntryError::NotRegular`] when a lookup of
    ///    `name` finds an entry that is not a regular file, and otherwise
    ///    [`LockEntryError::Io`] with the error of the open.
    fn accept(self, name: &Path, opened: io::Result<fs::File>) -> Result<Opened, LockEntryError> {
        match opened {
            Ok(file) => Opened::of_status(file).map_err(|error| {
                if is_not_regular(&error) {
                    LockEntryError::NotRegular
                } else {
                    LockEntryError::Io(error)
                }
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(LockEntryError::Io(error)),
            Err(error) => match self.entry(name) {
                Ok(entry) if !entry.regular => Err(LockEntryError::NotRegular),
                _ => Err(LockEntryError::Io(error)),
            },
        }
    }

    /// The lock entry `name`, opened as `access` asks by
    /// [`crate::platform::open_entry_as`] through a capability and by
    /// [`crate::platform::open_entry_by_path`] by path; neither follows a
    /// symlink at `name`.
    fn open(self, name: &Path, access: crate::platform::Access) -> io::Result<fs::File> {
        match self {
            Self::Capability(dir) => crate::platform::open_entry_as(dir, name.as_os_str(), access),
            Self::Ambient(path) => crate::platform::open_entry_by_path(&path.join(name), access),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
}

thread_local! {
    /// The objects of the files that the live [`FileLock`]s of this thread
    /// hold, one for each lock.
    static HELD: RefCell<Vec<crate::platform::Object>> = const { RefCell::new(Vec::new()) };
}

/// `f` over the objects of the files that the live [`FileLock`]s of this
/// thread hold; `None` once the storage of the thread is gone.
fn with_held<T>(f: impl FnOnce(&mut Vec<crate::platform::Object>) -> T) -> Option<T> {
    HELD.try_with(|held| f(&mut held.borrow_mut())).ok()
}

/// An advisory lock whose lease ends explicitly when the guard drops, or
/// when [`FileLock::unlocked`] takes its file; a file that does not unlock
/// is closed.
///
/// A concurrent fork can retain a reference to this open file description
/// until exec. Closing our descriptor alone would then prolong the lease
/// beyond its logical owner; explicit unlock ends it.
///
/// A `FileLock` is not `Send`: the thread that takes the lock releases it.
/// [`FileLock::acquire`] and [`FileLock::try_acquire`] refuse a file whose
/// [`crate::platform::object`] is `Some` and is the object of the file of a
/// live `FileLock` of the calling thread, before they lock it, with an
/// error of the kind [`io::ErrorKind::InvalidData`]: a lock that waited
/// for the release of a lock of its own thread would wait without end. The
/// object is the one of the status that the [`Opened`] they take carries.
#[derive(Debug)]
pub(crate) struct FileLock {
    file: Option<fs::File>,
    object: Option<crate::platform::Object>,
    thread: PhantomData<*const ()>,
}
impl FileLock {
    /// Locks the file of `entry` in `mode` with a wait, unless the calling
    /// thread holds it: see [`FileLock`]. It first tries the lock without waiting,
    /// and waits only when another holder has the file in a mode that
    /// excludes `mode`.
    pub(crate) fn acquire(entry: Opened, mode: LockMode) -> io::Result<Self> {
        let object = crate::platform::object(&entry.metadata);
        Self::acquire_known(entry.file, object, mode)
    }
    fn acquire_known(
        file: fs::File,
        object: Option<crate::platform::Object>,
        mode: LockMode,
    ) -> io::Result<Self> {
        Self::not_held(object)?;
        if !Self::locked_now(&file, mode)? {
            #[cfg(test)]
            if let Some(object) = object {
                crate::checkpoint::blocking(
                    crate::checkpoint::BlockingStep::LockContended,
                    crate::checkpoint::Key::Object(object),
                )?;
            }
            match mode {
                LockMode::Shared => fs4::FileExt::lock_shared(&file)?,
                LockMode::Exclusive => fs4::FileExt::lock(&file)?,
            }
        }
        Ok(Self::held(file, object))
    }
    /// Locks the file of `entry` in `mode` without waiting, unless the
    /// calling thread holds it (see [`FileLock`]): `None` while another holder has it in a
    /// mode that excludes `mode`.
    pub(crate) fn try_acquire(entry: Opened, mode: LockMode) -> io::Result<Option<Self>> {
        let object = crate::platform::object(&entry.metadata);
        Self::not_held(object)?;
        Ok(Self::locked_now(&entry.file, mode)?.then(|| Self::held(entry.file, object)))
    }
    /// The object of the locked file, as its status read at its open gives
    /// it.
    pub(crate) fn object(&self) -> Option<crate::platform::Object> {
        self.object
    }
    /// Whether `file` is now locked in `mode`, by a lock that does not
    /// wait: `false` while another holder has it in a mode that excludes
    /// `mode`.
    fn locked_now(file: &fs::File, mode: LockMode) -> io::Result<bool> {
        let result = match mode {
            LockMode::Shared => fs4::FileExt::try_lock_shared(file),
            LockMode::Exclusive => fs4::FileExt::try_lock(file),
        };
        match result {
            Ok(()) => Ok(true),
            Err(fs4::TryLockError::WouldBlock) => Ok(false),
            Err(fs4::TryLockError::Error(error)) => Err(error),
        }
    }
    /// The refusal of [`FileLock`] when a live lock of this thread holds
    /// the file of `object`.
    fn not_held(object: Option<crate::platform::Object>) -> io::Result<()> {
        if let Some(object) = object
            && with_held(|held| held.contains(&object)).unwrap_or(false)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "this thread already holds a lock on the file",
            ));
        }
        Ok(())
    }
    /// The lock of the locked `file`, counted among the locks of this thread.
    fn held(file: fs::File, object: Option<crate::platform::Object>) -> Self {
        if let Some(object) = object {
            with_held(|held| held.push(object));
        }
        Self {
            file: Some(file),
            object,
            thread: PhantomData,
        }
    }
    pub(crate) fn file_mut(&mut self) -> &mut fs::File {
        self.file
            .as_mut()
            .expect("a lock holds its file until `FileLock::unlocked` takes it")
    }
    /// Ends the lease as a drop does and gives the open file, or `None`
    /// when the unlock fails and the file is closed.
    fn unlocked(mut self) -> Option<Shareable> {
        let file = self
            .file
            .take()
            .expect("a lock holds its file until `FileLock::unlocked` takes it");
        Self::end(&file, self.object).ok()?;
        Some(Shareable {
            file,
            object: self.object,
        })
    }
    /// Forgets `object` among the locks of this thread and unlocks `file`,
    /// with the error of the unlock.
    fn end(file: &fs::File, object: Option<crate::platform::Object>) -> io::Result<()> {
        if let Some(object) = object {
            with_held(|held| {
                if let Some(index) = held.iter().position(|held| *held == object) {
                    held.swap_remove(index);
                }
            });
        }
        Self::unlock(file, object)
    }
    /// Unlocks `file`; in a test build an error of the checkpoint
    /// `LockReleasing` of `object` is returned in place of the unlock, and
    /// the file stays locked.
    fn unlock(file: &fs::File, _object: Option<crate::platform::Object>) -> io::Result<()> {
        #[cfg(test)]
        if let Some(object) = _object {
            crate::checkpoint::blocking(
                crate::checkpoint::BlockingStep::LockReleasing,
                crate::checkpoint::Key::Object(object),
            )?;
        }
        fs4::FileExt::unlock(file)
    }
}
impl Drop for FileLock {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            // The file closes right after, and its close ends the lease.
            let _ = Self::end(file, self.object);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "fs_boundary_specs.rs"]
mod specs;
