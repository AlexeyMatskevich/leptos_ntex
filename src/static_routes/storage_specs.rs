use super::*;
use crate::static_routes::outcome_fixture::IoValue;
use crate::tests::support::root::TempRoot;
use lets_expect::*;

/// The error of the storage in `error`, an error of the installation of a
/// policy into the site root at `root`.
fn storage_error(root: &Path, error: crate::StaticPolicyError) -> StaticStorageError {
    match error {
        crate::StaticPolicyError::Storage(error) => error,
        error => panic!(
            "the installation lease of {} is refused: {error}",
            root.display()
        ),
    }
}

/// Installs the policy `limits` into the site root at `root` as
/// `StaticRoutePolicy::open` does on a target that implements the storage.
#[cfg(all(test, unix))]
fn install(root: &Path, limits: StaticStorageLimits) -> Result<Storage, StaticStorageError> {
    super::super::policy::installed(root, limits, true).map_err(|error| storage_error(root, error))
}

/// The site root at `root` that a generation without a policy starts
/// into: the root of [`Resolution::Open`] of [`SiteRoot::of`], and for
/// [`Resolution::Missing`] the root that [`Place::make`] gives with
/// [`unmanaged_above`] refusing with [`StaticStorageError::BindingRequired`]
/// as its precheck.
///
/// [`Resolution::Open`]: crate::fs_boundary::Resolution::Open
/// [`Resolution::Missing`]: crate::fs_boundary::Resolution::Missing
/// [`Place::make`]: crate::fs_boundary::Place::make
#[cfg(all(test, unix))]
fn unbound(root: &Path) -> Result<Arc<SiteRoot>, StaticStorageError> {
    match SiteRoot::of(root)? {
        crate::fs_boundary::Resolution::Open(root, ()) => Ok(root),
        crate::fs_boundary::Resolution::Missing(place) => place
            .make(
                |existing, missing| {
                    unmanaged_above(existing, missing, StaticStorageError::BindingRequired)
                },
                |_| Ok(()),
            )
            .map(|(root, ())| root),
    }
}

/// [`coordinate`] of a publisher without a policy into [`unbound`] of
/// `root`.
#[cfg(all(test, unix))]
fn coordinate_unbound(root: &Path) -> Result<PublicationGuard, StaticStorageError> {
    coordinate(Publisher::Unbound(&unbound(root)?))
}

#[cfg(all(test, unix))]
fn have_io_error<T: fmt::Debug>(
    expected: IoValue,
) -> impl Fn(&Result<T, StaticStorageError>) -> AssertionResult {
    move |result| match result {
        Err(StaticStorageError::Io(error)) if IoValue::of(error) == expected => Ok(()),
        other => Err(AssertionError::new(vec![format!(
            "expected I/O {expected:?}, received {other:?}"
        )])),
    }
}

/// The path `path` below the site root.
#[cfg(all(test, unix))]
fn below(path: impl AsRef<Path>) -> crate::path::Relative {
    crate::path::AssetPath::parse(path.as_ref().to_str().unwrap(), 0)
        .unwrap()
        .relative()
        .clone()
}

/// The admission by `guard` of the page file at `path` of `html` and
/// `metadata` bytes over the directories that [`Directory::probe`] looks up
/// for it, before the publication changes the site root.
#[cfg(all(test, unix))]
fn admit_page(
    guard: &PublicationGuard,
    path: impl AsRef<Path>,
    html: u64,
    metadata: u64,
) -> Result<(), StaticStorageError> {
    let file = below(path);
    let probe = guard.site_root().probe(&file)?;
    guard.admit(&probe, &file, html, metadata, &Ledger::new())
}

#[cfg(all(test, unix))]
fn exceeded(resource: &'static str, limit: u64, required: u64) -> StaticStorageError {
    StaticStorageError::LimitExceeded {
        resource,
        limit,
        required,
    }
}

/// The installation that the records these specifications write carry.
const WRITTEN: Installation = Installation(*b"specs!");

#[derive(Clone, Copy)]
enum Damage {
    None,
    Partial,
    Magic,
    Flag,
    Trailing,
    AbsentValue,
}
fn record(
    limits: StaticStorageLimits,
    damage: Damage,
) -> Result<StaticStorageLimits, StaticStorageError> {
    // A fresh record carries generation zero; decoding keeps the limits.
    let mut bytes = encode(limits, WRITTEN).to_vec();
    match damage {
        Damage::None => {}
        Damage::Partial => {
            bytes.pop();
        }
        Damage::Magic => bytes[0] = b'X',
        Damage::Flag => bytes[8] = 2,
        Damage::Trailing => bytes.push(0),
        Damage::AbsentValue => bytes[8] = 0,
    }
    decode(&bytes).map(|record| record.limits)
}

#[cfg(all(test, unix))]
mod filesystem {
    use super::*;
    use crate::checkpoint::{
        Armed, BlockingAction, BlockingStep, InventoryStep, Key, arm_blocking,
    };
    use crate::tests::support::blocking::{
        Attempt, answered, attempt_while_each_held, attempt_while_held, bounded,
    };
    use cap_std::ambient_authority;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// What a fresh site root holds after the installation of a policy.
    #[derive(Debug, PartialEq)]
    struct Installed {
        /// The limits that the control record carries.
        recorded_limits: StaticStorageLimits,
        /// The length of the control file.
        control_file_length: u64,
        /// The entries of the site root.
        entries_in_the_root: usize,
    }
    fn installed() -> Installed {
        let root = TempRoot::new("static_storage_install");
        let limits = StaticStorageLimits::new()
            .with_logical_file_bytes(RECORD_LEN as u64)
            .with_namespace_entries(1);
        install(&root, limits).unwrap();
        Installed {
            recorded_limits: decode(&fs::read(root.join(CONTROL)).unwrap())
                .unwrap()
                .limits,
            control_file_length: fs::metadata(root.join(CONTROL)).unwrap().len(),
            entries_in_the_root: fs::read_dir(&*root).unwrap().count(),
        }
    }
    /// The record that the site root holds when [`reopen`] opens the
    /// policy again.
    #[derive(Clone, Copy)]
    enum Reopened {
        /// The record that the installation of the policy wrote, at
        /// generation 0.
        AsInstalled,
        /// That record after a publication moved it to generation 2.
        AfterAPublication,
        /// A record of the same policy that 0.8.0 wrote, at generation 2,
        /// with no installation before it.
        WrittenBy080,
    }
    /// The record that 0.8.0 writes for a limit of 100 logical file bytes
    /// without a limit of namespace entries, at generation 2.
    const RECORD_OF_0_8_0: &[u8; 40] =
        b"LNTXST02\x01\x00\0\0\0\0\0\0\x64\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0";
    /// What the installation of a policy into a site root that already
    /// holds a record gives, and what it leaves of the control file.
    #[derive(Debug, PartialEq)]
    struct Reopening {
        /// The outcome of the installation.
        outcome: Result<(), StaticStorageError>,
        /// Whether the control file is the same inode afterwards.
        control_inode_kept: bool,
        /// Whether the control file holds the same bytes afterwards.
        record_kept: bool,
    }
    fn reopen(changed: bool, reopened: Reopened) -> Reopening {
        let root = TempRoot::new("static_storage_reopen");
        let limits = StaticStorageLimits::new().with_logical_file_bytes(100);
        match reopened {
            Reopened::AsInstalled => {
                install(&root, limits).unwrap();
            }
            Reopened::AfterAPublication => {
                install(&root, limits).unwrap();
                let mut file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(root.join(CONTROL))
                    .unwrap();
                write_generation(&mut file, 2).unwrap();
            }
            Reopened::WrittenBy080 => fs::write(root.join(CONTROL), RECORD_OF_0_8_0).unwrap(),
        }
        let before = fs::metadata(root.join(CONTROL)).unwrap();
        let record = fs::read(root.join(CONTROL)).unwrap();
        let next = if changed {
            limits.with_logical_file_bytes(101)
        } else {
            limits
        };
        let result = install(&root, next).map(|_| ());
        let after = fs::metadata(root.join(CONTROL)).unwrap();
        Reopening {
            outcome: result,
            control_inode_kept: (before.dev(), before.ino()) == (after.dev(), after.ino()),
            record_kept: fs::read(root.join(CONTROL)).unwrap() == record,
        }
    }
    fn invalid_existing() -> (Result<(), StaticStorageError>, Vec<u8>) {
        let root = TempRoot::new("static_storage_partial");
        fs::write(root.join(CONTROL), b"LNTX").unwrap();
        let result = install(&root, StaticStorageLimits::new()).map(|_| ());
        (result, fs::read(root.join(CONTROL)).unwrap())
    }
    /// What the installation of a policy into a fresh site root gives, and
    /// what it leaves there.
    #[derive(Debug, PartialEq)]
    struct Bootstrap {
        /// The outcome of the installation.
        outcome: Result<(), StaticStorageError>,
        /// The length of the control file afterwards.
        control_file_length: u64,
        /// The bytes of the file `asset` afterwards, when there is one.
        asset: Option<Vec<u8>>,
    }
    fn bootstrap(limits: StaticStorageLimits, asset: bool) -> Bootstrap {
        let root = TempRoot::new("static_storage_bootstrap");
        if asset {
            fs::write(root.join("asset"), b"ASSET").unwrap();
        }
        let result = install(&root, limits).map(|_| ());
        Bootstrap {
            outcome: result,
            control_file_length: fs::metadata(root.join(CONTROL)).unwrap().len(),
            asset: fs::read(root.join("asset")).ok(),
        }
    }

    #[derive(Clone, Copy)]
    enum Seed {
        Empty,
        Replaced,
        Orphan,
    }
    fn byte_admission(
        limit: Option<u64>,
        seed: Seed,
        html: u64,
    ) -> (Result<(), StaticStorageError>, bool) {
        let root = TempRoot::new("static_storage_bytes");
        match seed {
            Seed::Empty => {}
            Seed::Replaced => {
                fs::write(root.join("page.html"), [0; 64]).unwrap();
                fs::create_dir(root.join(crate::static_routes::METADATA_DIRECTORY)).unwrap();
                fs::write(
                    root.join(crate::static_routes::metadata_name(Path::new("page.html"))),
                    [0; 16],
                )
                .unwrap();
            }
            Seed::Orphan => {
                fs::write(root.join(".leptos-temp-abandoned"), [0; 17]).unwrap();
            }
        }
        let limits = StaticStorageLimits {
            logical_file_bytes: limit,
            namespace_entries: None,
        };
        let storage = install(&root, limits).unwrap();
        let guard = coordinate(Publisher::Bound(&storage)).unwrap();
        let before = inventory(guard.dir()).unwrap();
        let result = admit_page(&guard, "page.html", html, 16);
        (result, before == inventory(guard.dir()).unwrap())
    }
    /// A name that a publication makes in the directory of its page beside
    /// its two staged files.
    #[derive(Clone, Copy)]
    enum MadeName {
        /// The scratch lock of the page.
        LockOfThePage,
        /// The publication lock.
        PublicationLock,
        /// The metadata directory.
        MetadataDirectory,
    }
    /// What holds a [`MadeName`] before the policy is installed.
    #[derive(Clone, Copy)]
    enum Occupant {
        /// An empty regular file.
        File,
        /// An empty directory.
        Directory,
        /// A symlink to a path that does not exist.
        DanglingSymlink,
        /// A FIFO.
        Fifo,
    }
    /// Where a page lies, and where the entry that takes one of the names
    /// its publication makes lies.
    #[derive(Clone, Copy)]
    enum Site {
        /// `page.html`; the entry beside it in the site root.
        Root,
        /// `a/page.html` in an existing directory `a`; the entry beside it
        /// in `a`.
        Directory,
        /// `a/page.html` in an existing directory `a`; the entry in the site
        /// root.
        AboveTheDirectory,
        /// `a/b/page.html` below the missing directories `a` and `a/b`; the
        /// entry in the site root.
        BelowMissingDirectories,
    }
    #[derive(Clone, Copy)]
    enum Layout {
        Short,
        Nested,
        Long,
        ExistingLocks,
        Replacement,
        /// `a/page.html` in an existing directory `a`.
        InDirectory,
        /// The page at `site`, with one name that its publication makes
        /// taken there.
        Taken(Site, MadeName, Occupant),
    }
    /// A site root laid out as `layout`, its policy of `limit` namespace
    /// entries, the path of the page that a publication admits there, and
    /// the deepest existing directory of that path.
    fn laid_out(limit: u64, layout: Layout) -> (TempRoot, Storage, PathBuf, PathBuf) {
        let root = TempRoot::new("static_storage_entries");
        let name = match layout {
            Layout::Long => format!("{}.html", "a".repeat(250)),
            _ => "page.html".to_owned(),
        };
        let (relative, deepest) = match layout {
            Layout::Nested | Layout::Taken(Site::BelowMissingDirectories, ..) => {
                (PathBuf::from("a/b").join(&name), root.to_path_buf())
            }
            Layout::InDirectory | Layout::Taken(Site::Directory | Site::AboveTheDirectory, ..) => {
                fs::create_dir(root.join("a")).unwrap();
                (PathBuf::from("a").join(&name), root.join("a"))
            }
            _ => (PathBuf::from(&name), root.to_path_buf()),
        };
        if matches!(layout, Layout::ExistingLocks) {
            fs::write(
                root.join(crate::static_routes::lock_name(Path::new(&name))),
                b"",
            )
            .unwrap();
            fs::write(root.join(crate::static_routes::PUBLICATION_LOCK), b"").unwrap();
        }
        if matches!(layout, Layout::Replacement) {
            fs::write(root.join(&name), b"OLD").unwrap();
            fs::create_dir(root.join(crate::static_routes::METADATA_DIRECTORY)).unwrap();
            fs::write(
                root.join(crate::static_routes::metadata_name(Path::new(&name))),
                b"{}",
            )
            .unwrap();
        }
        if let Layout::Taken(site, made, occupant) = layout {
            let dir = match site {
                Site::Directory => deepest.clone(),
                _ => root.to_path_buf(),
            };
            let entry = dir.join(match made {
                MadeName::LockOfThePage => crate::static_routes::lock_name(Path::new(&name)),
                MadeName::PublicationLock => PathBuf::from(crate::static_routes::PUBLICATION_LOCK),
                MadeName::MetadataDirectory => {
                    PathBuf::from(crate::static_routes::METADATA_DIRECTORY)
                }
            });
            match occupant {
                Occupant::File => fs::write(&entry, b"").unwrap(),
                Occupant::Directory => fs::create_dir(&entry).unwrap(),
                Occupant::DanglingSymlink => symlink("absent", &entry).unwrap(),
                Occupant::Fifo => crate::tests::support::fifo::fifo(&entry, 0o600),
            }
        }
        let storage = install(
            &root,
            StaticStorageLimits::new().with_namespace_entries(limit),
        )
        .unwrap();
        (root, storage, relative, deepest)
    }
    /// The admission of the page of a site root laid out as `layout` under
    /// a policy of `limit` namespace entries: its outcome, whether the site
    /// root is unchanged, and the names that it looks up through
    /// `Anchor::entry` in the deepest existing directory of the page.
    fn entry_admission(
        limit: u64,
        layout: Layout,
    ) -> (Result<(), StaticStorageError>, bool, Vec<String>) {
        let (_root, storage, page, deepest) = laid_out(limit, layout);
        let guard = coordinate(Publisher::Bound(&storage)).unwrap();
        let before = inventory(guard.dir()).unwrap();
        let deepest = Dir::open_ambient_dir(&deepest, ambient_authority()).unwrap();
        let lookups = crate::checkpoint::watch(
            crate::checkpoint::Observed::LockEntryLookedUp,
            Key::Object(
                crate::platform::capability_object(&deepest.dir_metadata().unwrap())
                    .expect("a directory has an object on Unix"),
            ),
        );
        let result = admit_page(&guard, page, 4, 2);
        (
            result,
            before == inventory(guard.dir()).unwrap(),
            lookups.notes(),
        )
    }

    #[derive(Clone, Copy)]
    enum Contents {
        Ordinary,
        HardLink,
        SymlinkDirectory,
        EmptyDirectory,
        Fifo,
        Unreadable,
    }
    struct RestoreMode(PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = crate::tests::support::mode::set(&self.0, 0o700);
        }
    }
    fn scanned(contents: Contents) -> Result<Usage, StaticStorageError> {
        let root = TempRoot::new("static_storage_inventory");
        let outside = TempRoot::new("static_storage_outside");
        fs::write(root.join("asset"), b"ASSET").unwrap();
        let _restore;
        match contents {
            Contents::Ordinary => {
                fs::write(root.join(".orphan"), b"AB").unwrap();
                fs::write(root.join("metadata.json"), b"INVALID").unwrap();
            }
            Contents::HardLink => {
                fs::hard_link(root.join("asset"), root.join("alias")).unwrap();
            }
            Contents::SymlinkDirectory => {
                fs::write(outside.join("large"), [0; 200]).unwrap();
                symlink(&*outside, root.join("link")).unwrap();
            }
            Contents::EmptyDirectory => {
                fs::create_dir(root.join("empty")).unwrap();
            }
            Contents::Fifo => {
                crate::tests::support::fifo::fifo(&root.join("pipe"), 0o600);
            }
            Contents::Unreadable => {
                let path = root.join("private");
                fs::create_dir(&path).unwrap();
                _restore = RestoreMode(path.clone());
                crate::tests::support::mode::set(&path, 0o0).unwrap();
            }
        }
        let dir = Dir::open_ambient_dir(&*root, ambient_authority()).unwrap();
        inventory(&dir)
    }

    /// What a site root holds before its inventory. The names below stand
    /// for the name of the site root followed by `-` and that letter, so
    /// that no other specification arms a step for them.
    #[derive(Clone, Copy)]
    enum Holding {
        /// A regular file `e` of 5 bytes.
        File,
        /// A symlink `e` to a path that does not exist.
        Symlink,
        /// A FIFO `e`.
        Fifo,
        /// An empty directory `e`.
        EmptyDirectory,
        /// A directory `e` that holds a regular file `f` of 4 bytes.
        FileInADirectory,
        /// A directory `e` that holds an empty directory `f`.
        DirectoryInADirectory,
        /// Regular files `p` and `q` of 4 bytes each.
        TwoFiles,
        /// Directories `p` and `q`, each holding a regular file of 4 bytes.
        TwoDirectories,
    }

    /// The entries whose step the writer of a [`vanishing`] inventory waits
    /// for.
    #[derive(Clone, Copy)]
    enum At {
        /// `e`.
        Entry,
        /// `f`, in `e`.
        EntryInTheDirectory,
        /// `p` or `q`, whichever the scan reaches first.
        FirstOfTwo,
    }

    /// What the writer of a [`vanishing`] inventory does to the entry it
    /// waited for.
    #[derive(Clone, Copy)]
    enum Writer {
        /// Removes it, with what is below it.
        Removes,
        /// Renames it into a directory outside the site root.
        MovesItOut,
        /// Removes it, with what is below it, and makes a regular file of 3
        /// bytes under its name.
        ReplacesItWithAFile,
        /// Removes the directory that holds it, with what is below it.
        RemovesItsDirectory,
    }

    /// The inventory of a site root that holds `holding`, while a writer
    /// does what `writer` says to the entries of `at` once, when the scan
    /// passes `step` on the first of them that it reaches.
    fn vanishing(
        holding: Holding,
        at: At,
        step: InventoryStep,
        writer: Writer,
    ) -> Result<Usage, StaticStorageError> {
        let root = TempRoot::new("static_storage_vanishing");
        let outside = TempRoot::new("static_storage_vanishing_outside");
        let tag = root.file_name().unwrap().to_str().unwrap().to_owned();
        let name = |letter: &str| format!("{tag}-{letter}");
        let entry = root.join(name("e"));
        match holding {
            Holding::File => fs::write(&entry, b"FIVE!").unwrap(),
            Holding::Symlink => symlink(outside.join("absent"), &entry).unwrap(),
            Holding::Fifo => crate::tests::support::fifo::fifo(&entry, 0o600),
            Holding::EmptyDirectory => fs::create_dir(&entry).unwrap(),
            Holding::FileInADirectory => {
                fs::create_dir(&entry).unwrap();
                fs::write(entry.join(name("f")), b"FOUR").unwrap();
            }
            Holding::DirectoryInADirectory => {
                fs::create_dir(&entry).unwrap();
                fs::create_dir(entry.join(name("f"))).unwrap();
            }
            Holding::TwoFiles => {
                fs::write(root.join(name("p")), b"FOUR").unwrap();
                fs::write(root.join(name("q")), b"FOUR").unwrap();
            }
            Holding::TwoDirectories => {
                for letter in ["p", "q"] {
                    fs::create_dir(root.join(name(letter))).unwrap();
                    fs::write(root.join(name(letter)).join(name("x")), b"FOUR").unwrap();
                }
            }
        }
        let paths = match at {
            At::Entry => vec![entry],
            At::EntryInTheDirectory => vec![entry.join(name("f"))],
            At::FirstOfTwo => vec![root.join(name("p")), root.join(name("q"))],
        };
        let done = Arc::new(AtomicBool::new(false));
        let _armed: Vec<Armed> = paths
            .into_iter()
            .map(|path| {
                let key = Key::path(Path::new(path.file_name().unwrap()));
                let done = Arc::clone(&done);
                let outside = outside.to_path_buf();
                arm_blocking(
                    BlockingStep::Inventory(step),
                    key,
                    BlockingAction::Run(Box::new(move || {
                        if done.swap(true, Ordering::SeqCst) {
                            return Ok(());
                        }
                        let remove = |path: &Path| {
                            if fs::symlink_metadata(path)?.is_dir() {
                                fs::remove_dir_all(path)
                            } else {
                                fs::remove_file(path)
                            }
                        };
                        match writer {
                            Writer::Removes => remove(&path),
                            Writer::MovesItOut => {
                                fs::rename(&path, outside.join(path.file_name().unwrap()))
                            }
                            Writer::ReplacesItWithAFile => {
                                remove(&path)?;
                                fs::write(&path, b"NEW")
                            }
                            Writer::RemovesItsDirectory => remove(path.parent().unwrap()),
                        }
                    })),
                )
            })
            .collect();
        let dir = Dir::open_ambient_dir(&*root, ambient_authority()).unwrap();
        inventory(&dir)
    }

    #[derive(Clone, Copy)]
    enum Scope {
        Same,
        ParentManaged,
        ChildManaged,
        /// The directory `a/managed`, two levels below the root, is managed,
        /// and `a` is not.
        GrandchildManaged,
        ChildDestination,
        SiblingDestination,
    }
    fn scope(which: Scope) -> Result<(), StaticStorageError> {
        let root = TempRoot::new("static_storage_scope");
        let child = root.join("child");
        fs::create_dir(&child).unwrap();
        let limits = StaticStorageLimits::new();
        match which {
            Scope::Same => {
                let storage = install(&root, limits)?;
                admit_page(&coordinate(Publisher::Bound(&storage))?, "page.html", 1, 1)
            }
            Scope::ParentManaged => {
                install(&root, limits)?;
                install(&child, limits).map(|_| ())
            }
            Scope::ChildManaged => {
                install(&child, limits)?;
                install(&root, limits).map(|_| ())
            }
            Scope::GrandchildManaged => {
                let managed = root.join("a/managed");
                fs::create_dir_all(&managed).unwrap();
                install(&managed, limits).unwrap();
                install(&root, limits).map(|_| ())
            }
            Scope::ChildDestination => {
                install(&child, limits)?;
                admit_page(&coordinate_unbound(&root)?, "child/new/page.html", 1, 1)
            }
            Scope::SiblingDestination => {
                install(&child, limits)?;
                admit_page(&coordinate_unbound(&root)?, "sibling/page.html", 1, 1)
            }
        }
    }
    /// An operation that arrives at a site root, who holds the root lease
    /// then, and what the record of the root carries.
    #[derive(Clone, Copy)]
    enum LockState {
        /// A publication under the policy, after another one released the
        /// lease.
        Released,
        /// A publication under the policy, while another one holds the
        /// lease.
        Held,
        /// An installation, while a publication without a policy holds the
        /// lease.
        DefaultHolder,
        /// A publication without a policy, after a policy was installed.
        DefaultAfterPolicy,
        /// An installation, while a publication under the policy holds the
        /// lease.
        InstallationBesideAManagedGuard,
        /// A publication without a policy, while another one holds the
        /// lease.
        UnlimitedBesideAnUnlimitedGuard,
        /// A publication without a policy, while a publication under the
        /// policy holds the lease.
        UnlimitedBesideAManagedGuard,
        /// A publication without a policy, while an installation that has
        /// not written its record holds the lease.
        UnlimitedBesideAnInstallationWithoutARecord,
        /// A publication without a policy, into a root whose record is one
        /// byte short.
        UnlimitedBesideADamagedRecord,
    }
    /// Another cooperating process publishes between our admissions: its
    /// generation bump must retire our cached total before the next admission.
    fn foreign_publication() -> Result<(), StaticStorageError> {
        let root = TempRoot::new("static_storage_foreign");
        let limits = StaticStorageLimits::new().with_logical_file_bytes(RECORD_LEN as u64 + 177);
        let ours = install(&root, limits).unwrap();
        let theirs = install(&root, limits).unwrap();
        let artifact = crate::path::ArtifactPath::parse("/page").unwrap();
        crate::static_routes::publication::publish(
            Publisher::Bound(&theirs),
            &artifact,
            &root.join("page.html"),
            &"x".repeat(60),
            &crate::response::ResponseParts::default(),
        )
        .unwrap();
        admit_page(&coordinate(Publisher::Bound(&ours))?, "other.html", 40, 0)
    }
    /// When the publisher of [`after_reinstallation`] was bound to the policy
    /// of its site root.
    #[derive(Clone, Copy)]
    enum Binding {
        /// Before the record of the root was lost.
        BeforeTheLoss,
        /// By the installation after the loss.
        AfterTheReinstallation,
    }
    /// What the storage of the publisher of [`after_reinstallation`] that
    /// was bound before the loss keeps when the record is lost.
    #[derive(Clone, Copy)]
    enum KeptBeforeTheLoss {
        /// No inventory.
        Nothing,
        /// The inventory of its installation, at generation 0.
        TheInventoryOfItsInstallation,
        /// The inventory after its own publication of a page, at generation 2.
        TheInventoryAfterItsPublication,
    }
    /// How the record of the site root of [`after_reinstallation`] is lost.
    #[derive(Clone, Copy)]
    enum Loss {
        /// The control file is truncated.
        Truncated,
        /// The control file is removed.
        Removed,
    }
    /// The limits of the installation after the loss.
    #[derive(Clone, Copy)]
    enum Reinstalled {
        WithTheSameLimits,
        WithALimitOneByteLower,
    }
    /// Two publishers are bound to a policy of a site root, the first one's
    /// storage keeps what `kept` says and, when `published` is set, the
    /// second one publishes a page of 138 bytes. The record of the root is
    /// lost as `loss` says, the policy is installed again as `reinstalled`
    /// says, and the new record is set to the generation of what the first
    /// storage keeps. The admission of a page of 40 bytes by the publisher of
    /// `binding`. The byte limit of the policy holds that page beside the
    /// root before the page of the second publisher, and not after it.
    fn after_reinstallation(
        binding: Binding,
        reinstalled: Reinstalled,
        kept: KeptBeforeTheLoss,
        published: bool,
        loss: Loss,
    ) -> Result<(), StaticStorageError> {
        let root = TempRoot::new("static_storage_reinstallation");
        let own = match kept {
            KeptBeforeTheLoss::TheInventoryAfterItsPublication => 138,
            _ => 0,
        };
        let limit = RECORD_LEN as u64 + own + 177;
        let limits = StaticStorageLimits::new().with_logical_file_bytes(limit);
        let first = install(&root, limits).unwrap();
        let second = install(&root, limits).unwrap();
        let publish = |storage: &Storage, name: &str| {
            crate::static_routes::publication::publish(
                Publisher::Bound(storage),
                &crate::path::ArtifactPath::parse(&format!("/{name}")).unwrap(),
                &root.join(format!("{name}.html")),
                &"x".repeat(60),
                &crate::response::ResponseParts::default(),
            )
            .unwrap();
        };
        let generation = match kept {
            KeptBeforeTheLoss::Nothing => {
                first.remember(None);
                0
            }
            KeptBeforeTheLoss::TheInventoryOfItsInstallation => 0,
            KeptBeforeTheLoss::TheInventoryAfterItsPublication => {
                publish(&first, "own");
                2
            }
        };
        if published {
            publish(&second, "page");
        }
        let control = root.join(CONTROL);
        match loss {
            Loss::Truncated => fs::write(&control, b"").unwrap(),
            Loss::Removed => fs::remove_file(&control).unwrap(),
        }
        let again = match reinstalled {
            Reinstalled::WithTheSameLimits => limits,
            Reinstalled::WithALimitOneByteLower => limits.with_logical_file_bytes(limit - 1),
        };
        let again = install(&root, again).unwrap();
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&control)
            .unwrap();
        write_generation(&mut file, generation).unwrap();
        let publisher = match binding {
            Binding::BeforeTheLoss => &first,
            Binding::AfterTheReinstallation => &again,
        };
        admit_page(
            &coordinate(Publisher::Bound(publisher))?,
            "other.html",
            40,
            0,
        )
    }
    /// What the `reclaim` of [`PublicationGuard::reclaim_before_admission`]
    /// does with the files `a.tmp` and `b.tmp` of the site root, which its
    /// `find` finds, or that `find` finds nothing.
    #[derive(Clone, Copy, Debug)]
    enum Reclaim {
        NothingFound,
        RemovesBoth,
        FailsWithoutChanges,
        RemovesOneAndFails,
        RemovesOneAndTheProcessEnds,
        CreatesOneAndFails,
    }
    #[derive(Debug)]
    struct AfterReclaim {
        /// The publication generation of the control record afterwards.
        generation: u64,
        /// The admission of the next publication of `page.html` with the
        /// same storage.
        admitted: Result<(), StaticStorageError>,
    }
    /// A policy with `limit` namespace entries is installed over a site root
    /// that holds `a.tmp` and `b.tmp`, at generation zero. A publication runs
    /// `reclaim_before_admission` with `reclaim`; a reclaim that ends its
    /// process unwinds instead, without the panic hook. Then the next
    /// publication of `page.html` is admitted with the same storage.
    ///
    /// The peak of that admission is the entries left in the root and five
    /// more: the two staged files, the scratch and publication locks and the
    /// metadata directory.
    fn after_reclaim(reclaim: Reclaim, limit: u64) -> AfterReclaim {
        let root = TempRoot::new("static_storage_reclaim");
        fs::write(root.join("a.tmp"), [0; 17]).unwrap();
        fs::write(root.join("b.tmp"), [0; 17]).unwrap();
        let storage = install(
            &root,
            StaticStorageLimits::new().with_namespace_entries(limit),
        )
        .unwrap();
        let generation = {
            let guard = coordinate(Publisher::Bound(&storage)).unwrap();
            let site = root.clone();
            let find = || Ok(Some(()).filter(|()| !matches!(reclaim, Reclaim::NothingFound)));
            let run = move |()| -> io::Result<()> {
                let failed = || Err(io::Error::other("the reclaim failed"));
                match reclaim {
                    Reclaim::NothingFound | Reclaim::RemovesBoth => {
                        fs::remove_file(site.join("a.tmp"))?;
                        fs::remove_file(site.join("b.tmp"))
                    }
                    Reclaim::FailsWithoutChanges => failed(),
                    Reclaim::RemovesOneAndFails => {
                        fs::remove_file(site.join("a.tmp"))?;
                        failed()
                    }
                    Reclaim::RemovesOneAndTheProcessEnds => {
                        fs::remove_file(site.join("a.tmp"))?;
                        std::panic::resume_unwind(Box::new("the process ends"))
                    }
                    Reclaim::CreatesOneAndFails => {
                        fs::write(site.join("c.tmp"), b"")?;
                        failed()
                    }
                }
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                guard.reclaim_before_admission(find, run)
            }));
            read_record(&mut guard.control_file())
                .unwrap()
                .unwrap()
                .version
                .generation
        };
        let admitted = admit_page(
            &coordinate(Publisher::Bound(&storage)).unwrap(),
            "page.html",
            7,
            2,
        );
        AfterReclaim {
            generation,
            admitted,
        }
    }
    /// The site root sits below a directory that grants search but not read
    /// permission, as deployment trees owned by another account often do.
    fn unreadable_ancestor(bound: bool) -> Result<(), StaticStorageError> {
        let parent = TempRoot::new("static_storage_ancestor");
        let deploy = parent.join("deploy");
        let site = deploy.join("site");
        fs::create_dir_all(&site).unwrap();
        let _restore = RestoreMode(deploy.clone());
        crate::tests::support::mode::set(&deploy, 0o311).unwrap();
        let limits = StaticStorageLimits::new();
        if bound {
            let storage = install(&site, limits)?;
            admit_page(&coordinate(Publisher::Bound(&storage))?, "page.html", 1, 1)
        } else {
            admit_page(&coordinate_unbound(&site)?, "page.html", 1, 1)
        }
    }

    /// The policy installed into the site root of [`bound_publication_over`],
    /// with both limits.
    const POLICY_OF_THE_ROOT: StaticStorageLimits = StaticStorageLimits::new()
        .with_logical_file_bytes(100)
        .with_namespace_entries(8);
    /// What the control file of a site root carries when a publication under
    /// the policy installed into the root arrives.
    #[derive(Clone, Copy)]
    enum RecordOfTheRoot {
        /// The record of the installed policy, at publication generation 5.
        TheInstalledPolicy,
        /// Nothing.
        Nothing,
        /// There is no control file.
        NoFile,
        /// The record of the installed policy with another byte limit, at
        /// publication generation 5.
        AnotherByteLimit,
        /// The record of the installed policy with another entry limit, at
        /// publication generation 5.
        AnotherEntryLimit,
        /// The record of the installed policy, one byte short.
        Damaged,
    }
    /// The bytes of the control file of `record` for a site root whose
    /// installed policy is [`POLICY_OF_THE_ROOT`], or `None` for no file.
    fn record_bytes(record: RecordOfTheRoot) -> Option<Vec<u8>> {
        let at_generation_5 = |limits: StaticStorageLimits| {
            let mut bytes = encode(limits, WRITTEN).to_vec();
            bytes[GENERATION_OFFSET as usize..].copy_from_slice(&5u64.to_le_bytes());
            bytes
        };
        let limits = POLICY_OF_THE_ROOT;
        Some(match record {
            RecordOfTheRoot::TheInstalledPolicy => at_generation_5(limits),
            RecordOfTheRoot::Nothing => Vec::new(),
            RecordOfTheRoot::NoFile => return None,
            RecordOfTheRoot::AnotherByteLimit => {
                at_generation_5(limits.with_logical_file_bytes(101))
            }
            RecordOfTheRoot::AnotherEntryLimit => at_generation_5(limits.with_namespace_entries(9)),
            RecordOfTheRoot::Damaged => encode(limits, WRITTEN)[..RECORD_LEN - 1].to_vec(),
        })
    }
    /// Whether the site root of [`bound_publication_over`] lets its owner
    /// make entries in it.
    #[derive(Clone, Copy)]
    enum ModeOfTheRoot {
        Writable,
        /// Mode 0555.
        ReadOnly,
    }
    /// The result of [`coordinate`] for a publisher bound to
    /// [`POLICY_OF_THE_ROOT`], after the control file of its site root was
    /// made to carry `record` and the root was given `mode`, and the bytes
    /// of the control file afterwards, or `None` when there is no file.
    fn bound_publication_over(
        record: RecordOfTheRoot,
        mode: ModeOfTheRoot,
    ) -> (Result<(), StaticStorageError>, Option<Vec<u8>>) {
        let root = TempRoot::new("static_storage_bound_record");
        let storage = install(&root, POLICY_OF_THE_ROOT).unwrap();
        let control = root.join(CONTROL);
        match record_bytes(record) {
            Some(bytes) => fs::write(&control, bytes).unwrap(),
            None => fs::remove_file(&control).unwrap(),
        }
        let _restore = RestoreMode(root.to_path_buf());
        if let ModeOfTheRoot::ReadOnly = mode {
            crate::tests::support::mode::set(&*root, 0o555).unwrap();
        }
        let result = coordinate(Publisher::Bound(&storage)).map(|_| ());
        let left = match fs::read(&control) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("the control file is read: {error}"),
        };
        (result, left)
    }

    /// The operation of `state` at a site root, made while the holder of
    /// `state` is alive, and whether it waited for that holder.
    fn coordinated(state: LockState) -> (Attempt, Result<(), StaticStorageError>) {
        type Operation = Box<dyn FnOnce() -> Result<(), StaticStorageError> + Send>;
        let root = TempRoot::new("static_storage_coordination");
        let limits = StaticStorageLimits::new();
        let control = root.join(CONTROL);
        let owned = root.clone();
        let bound = |storage: Storage| -> Operation {
            Box::new(move || coordinate(Publisher::Bound(&storage)).map(|_| ()))
        };
        let unbound: Operation = Box::new(move || coordinate_unbound(&owned).map(|_| ()));
        let owned = root.clone();
        let installation: Operation = Box::new(move || install(&owned, limits).map(|_| ()));
        let record = encode(limits, WRITTEN);
        let damaged = &record[..RECORD_LEN - 1];
        let (held, operation): (Box<dyn std::any::Any>, Operation) = match state {
            LockState::Released => {
                let storage = install(&root, limits).unwrap();
                drop(coordinate(Publisher::Bound(&storage)).unwrap());
                (Box::new(()), bound(storage))
            }
            LockState::Held => {
                let storage = install(&root, limits).unwrap();
                let guard = coordinate(Publisher::Bound(&storage)).unwrap();
                (Box::new(guard), bound(storage))
            }
            LockState::DefaultHolder => {
                (Box::new(coordinate_unbound(&root).unwrap()), installation)
            }
            LockState::DefaultAfterPolicy => {
                install(&root, limits).unwrap();
                (Box::new(()), unbound)
            }
            LockState::InstallationBesideAManagedGuard => {
                let storage = install(&root, limits).unwrap();
                (
                    Box::new(coordinate(Publisher::Bound(&storage)).unwrap()),
                    installation,
                )
            }
            LockState::UnlimitedBesideAnUnlimitedGuard => {
                (Box::new(coordinate_unbound(&root).unwrap()), unbound)
            }
            LockState::UnlimitedBesideAManagedGuard => {
                let storage = install(&root, limits).unwrap();
                (
                    Box::new(coordinate(Publisher::Bound(&storage)).unwrap()),
                    unbound,
                )
            }
            LockState::UnlimitedBesideAnInstallationWithoutARecord => {
                fs::write(&control, b"").unwrap();
                (Box::new(hold(&control, LockMode::Exclusive)), unbound)
            }
            LockState::UnlimitedBesideADamagedRecord => {
                fs::write(&control, damaged).unwrap();
                (Box::new(()), unbound)
            }
        };
        attempt_while_held(held, move |contention| {
            let _announces = crate::tests::contention_at(&control, contention);
            operation()
        })
    }

    /// The site root of a participant, below a directory that a policy
    /// manages.
    #[derive(Clone, Copy)]
    enum ManagedAbove {
        /// `new/child`, which does not exist.
        Missing,
        /// `child`, which exists.
        Existing,
        /// `child`, which exists, and whose site root the process keeps
        /// from before the policy above it is installed.
        Kept,
    }
    /// The outcome of the installation of a policy, or of a publication
    /// without a policy when `default` is set, for the site root that
    /// `site_root` names, and whether that left nothing in the directory
    /// that the policy manages.
    fn inside_managed_storage(
        site_root: ManagedAbove,
        default: bool,
    ) -> (Result<(), StaticStorageError>, bool) {
        let root = TempRoot::new("static_storage_managed_above");
        let child = match site_root {
            ManagedAbove::Missing => root.join("new/child"),
            ManagedAbove::Existing | ManagedAbove::Kept => {
                fs::create_dir(root.join("child")).unwrap();
                root.join("child")
            }
        };
        let held = matches!(site_root, ManagedAbove::Kept).then(|| unbound(&child).unwrap());
        install(&root, StaticStorageLimits::new()).unwrap();
        let result = if default {
            coordinate_unbound(&child).map(|_| ())
        } else {
            install(&child, StaticStorageLimits::new()).map(|_| ())
        };
        drop(held);
        let untouched = match site_root {
            ManagedAbove::Missing => !root.join("new").exists(),
            ManagedAbove::Existing | ManagedAbove::Kept => {
                fs::read_dir(&child).unwrap().count() == 0
            }
        };
        (result, untouched)
    }

    /// Holds the file at `path` in `mode` through a description of its own.
    fn hold(path: &Path, mode: LockMode) -> FileLock {
        FileLock::acquire(
            crate::fs_boundary::Opened::of(fs::File::open(path).unwrap()),
            mode,
        )
        .unwrap()
    }

    /// What the name of the control file of a directory holds.
    #[derive(Clone, Copy)]
    enum ControlName {
        /// No entry.
        Absent,
        /// An empty regular file.
        Empty,
        /// A regular file with the record of a policy.
        Policy,
        /// A regular file one byte shorter than a record.
        Truncated,
        /// A regular file of the length of a record with unknown magic bytes.
        UnknownVersion,
        /// A symlink to a regular file with the record of a policy.
        Symlink,
        /// A FIFO.
        Fifo,
        /// A directory.
        Directory,
        /// A regular file with the record of a policy that has a second name.
        SecondName,
        /// A regular file with the record of a policy that nobody may read.
        Unreadable,
    }
    /// Who holds the control file of the directory while it is looked at.
    #[derive(Clone, Copy)]
    enum Holder {
        Nobody,
        Shared,
        Exclusive,
    }
    /// How the directory whose control file is looked at is reached.
    #[derive(Clone, Copy)]
    enum Reached {
        /// By its path, as a directory above a site root is.
        ByPath,
        /// Through a handle of it, as a directory under a site root is.
        ThroughItsHandle,
    }
    /// [`active_policy`] of a directory that `reached` reaches, whose
    /// control file name holds `name` and is held by `holder`, and whether it
    /// waited for the holder.
    fn probed(
        reached: Reached,
        name: ControlName,
        holder: Holder,
    ) -> (Attempt, Result<bool, StaticStorageError>) {
        let dir = TempRoot::new("static_storage_foreign_control");
        let outside = TempRoot::new("static_storage_foreign_control_outside");
        let control = dir.join(CONTROL);
        let record = encode(StaticStorageLimits::new(), WRITTEN);
        let _restore;
        match name {
            ControlName::Absent => {}
            ControlName::Empty => fs::write(&control, b"").unwrap(),
            ControlName::Policy => fs::write(&control, record).unwrap(),
            ControlName::Truncated => fs::write(&control, &record[..RECORD_LEN - 1]).unwrap(),
            ControlName::UnknownVersion => {
                let mut unknown = record;
                unknown[0] = b'X';
                fs::write(&control, unknown).unwrap();
            }
            ControlName::Symlink => {
                fs::write(outside.join("record"), record).unwrap();
                symlink(outside.join("record"), &control).unwrap();
            }
            ControlName::Fifo => crate::tests::support::fifo::fifo(&control, 0o600),
            ControlName::Directory => fs::create_dir(&control).unwrap(),
            ControlName::SecondName => {
                fs::write(&control, record).unwrap();
                fs::hard_link(&control, dir.join("alias")).unwrap();
            }
            ControlName::Unreadable => {
                fs::write(&control, record).unwrap();
                _restore = RestoreMode(control.clone());
                crate::tests::support::mode::set(&control, 0o0).unwrap();
            }
        }
        let held = match holder {
            Holder::Nobody => None,
            Holder::Shared => Some(hold(&control, LockMode::Shared)),
            Holder::Exclusive => Some(hold(&control, LockMode::Exclusive)),
        };
        attempt_while_held(held, move |contention| {
            let _announces = crate::tests::contention_at(&control, contention);
            match reached {
                Reached::ByPath => active_policy(Anchor::Ambient(&dir)),
                Reached::ThroughItsHandle => active_policy(Anchor::Capability(
                    &Dir::open_ambient_dir(&*dir, ambient_authority()).unwrap(),
                )),
            }
        })
    }
    fn completed_with_io_error(
        expected: IoValue,
    ) -> impl Fn(&(Attempt, Result<bool, StaticStorageError>)) -> AssertionResult {
        move |(attempt, result)| match (attempt, result) {
            (Attempt::Completed, Err(StaticStorageError::Io(error)))
                if IoValue::of(error) == expected =>
            {
                Ok(())
            }
            other => Err(AssertionError::new(vec![format!(
                "expected a completed attempt with I/O {expected:?}, received {other:?}"
            )])),
        }
    }

    /// An operation on a site root.
    #[derive(Clone, Copy)]
    enum Operation {
        /// The installation of a policy into it.
        Installation,
        /// A publication without a policy of `page.html`, or of `d/page.html`
        /// for [`HeldAt::OnThePath`].
        Unbound,
        /// A publication of `page.html` bound to the policy of the site root,
        /// after another publisher bumped the generation of its record.
        BoundAfterAForeignPublication,
    }
    /// The directory whose control file another holder holds exclusively,
    /// relative to the site root of an [`Operation`].
    #[derive(Clone, Copy)]
    enum HeldAt {
        /// The parent of the site root `site`, which exists.
        AboveAnExistingRoot,
        /// The existing directory of the missing site root `new/site`.
        TheExistingDirectoryOfAMissingRoot,
        /// The parent of `parent`, the existing directory of the missing site
        /// root `parent/new/site`.
        AboveAMissingRoot,
        /// `d`, the directory of the page, in the site root.
        OnThePath,
        /// `d`, a directory in the site root.
        Below,
    }
    /// What the control file that the other holder holds carries.
    #[derive(Clone, Copy)]
    enum HeldRecord {
        /// Nothing.
        Empty,
        /// A policy record.
        Policy,
    }
    /// What an operation gives beside a control file that another holder
    /// holds exclusively.
    #[derive(Debug, PartialEq)]
    struct BesideTheHolder {
        /// Whether the operation waited for that holder.
        attempt: Attempt,
        /// The outcome of the operation.
        outcome: Result<(), StaticStorageError>,
        /// Whether the site root of the operation exists afterwards.
        site_root_exists: bool,
    }
    /// The outcome of `operation` while another holder holds the control
    /// file of the directory at `held_at` exclusively, whether it waited
    /// for that holder, and whether its site root exists afterwards.
    fn beside_held(operation: Operation, held_at: HeldAt, record: HeldRecord) -> BesideTheHolder {
        let base = TempRoot::new("static_storage_beside_held");
        let limits = StaticStorageLimits::new();
        let (held_dir, root) = match held_at {
            HeldAt::AboveAnExistingRoot => {
                fs::create_dir(base.join("site")).unwrap();
                (base.to_path_buf(), base.join("site"))
            }
            HeldAt::TheExistingDirectoryOfAMissingRoot => {
                (base.to_path_buf(), base.join("new/site"))
            }
            HeldAt::AboveAMissingRoot => {
                fs::create_dir(base.join("parent")).unwrap();
                (base.to_path_buf(), base.join("parent/new/site"))
            }
            HeldAt::OnThePath | HeldAt::Below => {
                fs::create_dir_all(base.join("site/d")).unwrap();
                (base.join("site/d"), base.join("site"))
            }
        };
        let bound = matches!(operation, Operation::BoundAfterAForeignPublication)
            .then(|| install(&root, limits).unwrap());
        let held: Box<dyn std::any::Any> = match (record, &bound) {
            (HeldRecord::Policy, None) => {
                let storage = install(&held_dir, limits).unwrap();
                Box::new(coordinate(Publisher::Bound(&storage)).unwrap())
            }
            (HeldRecord::Policy, Some(_)) => {
                fs::write(held_dir.join(CONTROL), encode(limits, WRITTEN)).unwrap();
                Box::new(hold(&held_dir.join(CONTROL), LockMode::Exclusive))
            }
            (HeldRecord::Empty, _) => {
                fs::write(held_dir.join(CONTROL), b"").unwrap();
                Box::new(hold(&held_dir.join(CONTROL), LockMode::Exclusive))
            }
        };
        if bound.is_some() {
            let mut control = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(root.join(CONTROL))
                .unwrap();
            write_generation(&mut control, 1).unwrap();
        }
        let site = root.clone();
        let control = held_dir.join(CONTROL);
        let (attempt, result) = attempt_while_held(held, move |contention| {
            let _announces = crate::tests::contention_at(&control, contention);
            match (operation, &bound) {
                (Operation::Installation, _) => install(&site, limits).map(|_| ()),
                (Operation::Unbound, _) => {
                    let page = match held_at {
                        HeldAt::OnThePath => "d/page.html",
                        _ => "page.html",
                    };
                    admit_page(&coordinate_unbound(&site)?, page, 1, 1)
                }
                (Operation::BoundAfterAForeignPublication, Some(storage)) => {
                    admit_page(&coordinate(Publisher::Bound(storage))?, "page.html", 1, 1)
                }
                (Operation::BoundAfterAForeignPublication, None) => unreachable!(),
            }
        });
        BesideTheHolder {
            attempt,
            outcome: result,
            site_root_exists: root.exists(),
        }
    }

    fn duplicated_control(managed: bool) -> (Attempt, Result<(), StaticStorageError>) {
        let root = TempRoot::new("static_storage_control_duplicate");
        let limits = StaticStorageLimits::new();
        let storage = managed.then(|| install(&root, limits).unwrap());
        let guard = match &storage {
            Some(storage) => coordinate(Publisher::Bound(storage)),
            None => coordinate_unbound(&root),
        }
        .unwrap();
        // A dup and an inherited descriptor refer to the same open file
        // description. Keep that extra reference beyond the logical lease.
        let duplicate = guard.control_file();
        drop(guard);
        let owned = root.clone();
        let control = root.join(CONTROL);
        attempt_while_held(duplicate, move |contention| {
            let _announces = crate::tests::contention_at(&control, contention);
            match &storage {
                Some(storage) => coordinate(Publisher::Bound(storage)).map(|_| ()),
                None => install(&owned, limits).map(|_| ()),
            }
        })
    }

    /// Where the second name of the control file of a site root is.
    #[derive(Clone, Copy)]
    enum SecondName {
        /// `alias` in a directory outside the site root.
        OutsideTheRoot,
        /// `alias` in the site root.
        InTheRoot,
    }
    /// What the control file of a site root carries before a policy is
    /// installed into the root.
    #[derive(Clone, Copy)]
    enum Carried {
        /// Nothing.
        Nothing,
        /// The record of the policy that is installed.
        TheSamePolicy,
        /// The record of a policy without limits.
        AnotherPolicy,
    }
    /// What the installation of a policy into a site root whose control
    /// file has a second name gives, and what it leaves under both names.
    #[derive(Debug, PartialEq)]
    struct ThroughTwoNames {
        /// The outcome of the installation.
        outcome: Result<(), StaticStorageError>,
        /// The length of the control file afterwards.
        control_file_length: u64,
        /// The length of the file under the second name afterwards.
        second_name_length: u64,
    }
    /// The result of the installation of a policy of `bytes` logical file
    /// bytes into a site root whose control file carries `carried` and has
    /// the second name that `second` places, and the lengths of the control
    /// file and of that second name afterwards.
    fn hardlinked_control(second: SecondName, carried: Carried, bytes: u64) -> ThroughTwoNames {
        let root = TempRoot::new("static_storage_control_hardlink");
        let outside = TempRoot::new("static_storage_control_hardlink_outside");
        let limits = StaticStorageLimits::new().with_logical_file_bytes(bytes);
        let record = match carried {
            Carried::Nothing => Vec::new(),
            Carried::TheSamePolicy => encode(limits, WRITTEN).to_vec(),
            Carried::AnotherPolicy => encode(StaticStorageLimits::new(), WRITTEN).to_vec(),
        };
        fs::write(root.join(CONTROL), record).unwrap();
        let alias = match second {
            SecondName::OutsideTheRoot => outside.join("alias"),
            SecondName::InTheRoot => root.join("alias"),
        };
        fs::hard_link(root.join(CONTROL), &alias).unwrap();
        let result = install(&root, limits).map(|_| ());
        ThroughTwoNames {
            outcome: result,
            control_file_length: fs::metadata(root.join(CONTROL)).unwrap().len(),
            second_name_length: fs::metadata(&alias).unwrap().len(),
        }
    }

    /// Two names of one regular file, of the lock files of a publication of
    /// `d/page.html` into the site root `site`: the control file of `site`
    /// (R), the control file of `d` (P), the scratch lock of `d/page.html`
    /// (S) and the publication lock of `d` (L), or one of them and the name
    /// `copy` in a directory outside the site root.
    #[derive(Clone, Copy)]
    enum Linked {
        /// R and P.
        RootControlAndDirectoryControl,
        /// R and S.
        RootControlAndScratchLock,
        /// R and L.
        RootControlAndPublicationLock,
        /// S and L.
        ScratchLockAndPublicationLock,
        /// R and a name outside the site root.
        RootControlAndOutside,
        /// S and a name outside the site root.
        ScratchLockAndOutside,
        /// L and a name outside the site root.
        PublicationLockAndOutside,
    }
    /// An operation on the site root `site` of [`Linked`].
    #[derive(Clone, Copy)]
    enum OnLinked {
        /// The installation of a policy into it.
        Installation,
        /// A publication of `d/page.html` without a policy.
        Unbound,
        /// A publication of `d/page.html` bound to the policy of the site
        /// root, installed before the names are linked, after another
        /// publisher bumped the generation of its record.
        BoundAfterAForeignPublication,
    }
    /// What `operation` returns for a site root whose lock files `linked`
    /// names are one file, or `None` when it waited for a lock of a file
    /// that it holds, or has not returned within the step deadline.
    fn on_linked(operation: OnLinked, linked: Linked) -> Option<Result<(), StaticStorageError>> {
        let root = TempRoot::new("static_storage_linked");
        let outside = TempRoot::new("static_storage_linked_outside");
        let limits = StaticStorageLimits::new();
        fs::create_dir(root.join("d")).unwrap();
        fs::write(root.join(CONTROL), b"").unwrap();
        let bound = matches!(operation, OnLinked::BoundAfterAForeignPublication)
            .then(|| install(&root, limits).unwrap());
        let control = root.join(CONTROL);
        let scratch = root
            .join("d")
            .join(crate::static_routes::lock_name(Path::new("page.html")));
        let publication = root.join("d").join(crate::static_routes::PUBLICATION_LOCK);
        let (first, second) = match linked {
            Linked::RootControlAndDirectoryControl => (control, root.join("d").join(CONTROL)),
            Linked::RootControlAndScratchLock => (control, scratch),
            Linked::RootControlAndPublicationLock => (control, publication),
            Linked::ScratchLockAndPublicationLock => (scratch, publication),
            Linked::RootControlAndOutside => (control, outside.join("copy")),
            Linked::ScratchLockAndOutside => (scratch, outside.join("copy")),
            Linked::PublicationLockAndOutside => (publication, outside.join("copy")),
        };
        if !first.exists() {
            fs::write(&first, b"").unwrap();
        }
        fs::hard_link(&first, &second).unwrap();
        if bound.is_some() {
            let mut control = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(root.join(CONTROL))
                .unwrap();
            write_generation(&mut control, 1).unwrap();
        }
        // No other holder takes the shared file, so a lock of the operation
        // that waits for it waits for a lock of its own.
        let waited = Arc::new(AtomicBool::new(false));
        let _waits = crate::tests::lock_contention_at(
            &first,
            BlockingAction::Run(Box::new({
                let waited = Arc::clone(&waited);
                move || {
                    waited.store(true, Ordering::SeqCst);
                    Err(io::Error::other(
                        "the operation waits for a lock of its own",
                    ))
                }
            })),
        );
        let site = root.clone();
        let returned = answered(
            "the operation on the linked lock files returns",
            move || {
                let artifact = crate::path::ArtifactPath::parse("/d/page").unwrap();
                let page = site.join("d/page.html");
                let parts = crate::response::ResponseParts::default();
                match (operation, &bound) {
                    (OnLinked::Installation, _) => install(&site, limits).map(|_| ()),
                    (OnLinked::Unbound, _) => crate::static_routes::publication::publish(
                        Publisher::Unbound(&unbound(&site)?),
                        &artifact,
                        &page,
                        "PAGE",
                        &parts,
                    ),
                    (OnLinked::BoundAfterAForeignPublication, Some(storage)) => {
                        crate::static_routes::publication::publish(
                            Publisher::Bound(storage),
                            &artifact,
                            &page,
                            "PAGE",
                            &parts,
                        )
                    }
                    (OnLinked::BoundAfterAForeignPublication, None) => unreachable!(),
                }
            },
        );
        returned.ok().filter(|_| !waited.load(Ordering::SeqCst))
    }
    /// What a publication of `d/page.html` without a policy does while one
    /// holder holds the scratch lock of the page and another the
    /// publication lock of its directory: the holders it waited for, in its
    /// order (0 for the scratch lock, 1 for the publication lock), its
    /// outcome, and the page that the file then holds.
    fn behind_both_locks_of_a_page() -> (Vec<usize>, Result<(), StaticStorageError>, String) {
        let root = TempRoot::new("static_storage_both_locks");
        fs::create_dir(root.join("d")).unwrap();
        fs::write(root.join(CONTROL), b"").unwrap();
        let scratch = root
            .join("d")
            .join(crate::static_routes::lock_name(Path::new("page.html")));
        let publication = root.join("d").join(crate::static_routes::PUBLICATION_LOCK);
        fs::write(&scratch, b"").unwrap();
        fs::write(&publication, b"").unwrap();
        let held = [
            hold(&scratch, LockMode::Exclusive),
            hold(&publication, LockMode::Exclusive),
        ];
        let site = root.clone();
        let (announced, published) =
            attempt_while_each_held(held, move |[at_scratch, at_publication]| {
                let _scratch = crate::tests::contention_at(&scratch, at_scratch);
                let _publication = crate::tests::contention_at(&publication, at_publication);
                crate::static_routes::publication::publish(
                    Publisher::Unbound(&unbound(&site)?),
                    &crate::path::ArtifactPath::parse("/d/page").unwrap(),
                    &site.join("d/page.html"),
                    "PAGE",
                    &crate::response::ResponseParts::default(),
                )
            });
        let page = fs::read_to_string(root.join("d/page.html")).unwrap_or_default();
        (announced, published, page)
    }
    /// The error of a lock of a file that the locking thread holds.
    fn held_by_this_thread() -> StaticStorageError {
        StaticStorageError::Io(Arc::new(io::Error::new(
            io::ErrorKind::InvalidData,
            "this thread already holds a lock on the file",
        )))
    }

    #[derive(Clone, Copy)]
    enum ControlEntry {
        Symlink,
        Directory,
        Fifo,
    }
    fn unsafe_control(entry: ControlEntry) -> (Result<(), StaticStorageError>, Vec<u8>) {
        let root = TempRoot::new("static_storage_control");
        let outside = TempRoot::new("static_storage_control_outside");
        fs::write(outside.join("marker"), "MARKER").unwrap();
        match entry {
            ControlEntry::Symlink => symlink(outside.join("marker"), root.join(CONTROL)).unwrap(),
            ControlEntry::Directory => fs::create_dir(root.join(CONTROL)).unwrap(),
            ControlEntry::Fifo => crate::tests::support::fifo::fifo(&root.join(CONTROL), 0o600),
        }
        (
            install(&root, StaticStorageLimits::new()).map(|_| ()),
            fs::read(outside.join("marker")).unwrap(),
        )
    }

    /// How a publication waits for the lease of a storage that another
    /// process of the leaf holds, and what it admits after the release.
    /// When `crash`, the other process stages a page behind an announced
    /// publication and is killed instead of releasing the lease.
    fn process_lock(
        crash: bool,
    ) -> Result<(Attempt, Result<(), StaticStorageError>, Usage), String> {
        use crate::tests::support::process::{self, Holder};
        let limits =
            StaticStorageLimits::new().with_logical_file_bytes(RECORD_LEN as u64 + 64 + 16);
        process::play(|mode| {
            let root = process::place();
            let storage = install(&root, limits).unwrap();
            let guard = coordinate(Publisher::Bound(&storage)).unwrap();
            if mode == "crashing" {
                // A cooperating publisher stages only after admission; the
                // remnant therefore appears behind an announced publication.
                admit_page(&guard, "page.html", 64, 16).unwrap();
                fs::write(root.join(".abandoned-publication"), [0; 17]).unwrap();
            }
            process::sent("STORAGE_HELD");
            let _release = process::told();
            drop(guard);
        });
        let root = TempRoot::new("static_storage_process");
        let storage = install(&root, limits).unwrap();
        let mode = if crash { "crashing" } else { "releasing" };
        let mut holder = process::held_in(&root, &process::this_test(), mode);
        let held = holder.received("the other process holds the lease")?;
        if held != "STORAGE_HELD" {
            return Err(format!("the other process sent {held:?}"));
        }
        /// The other process, which holds the lease until this drops: it
        /// releases the lease and awaits the end of the process, or kills
        /// the process. A leaf that panics leaves the kill to the holder.
        struct Release {
            holder: Option<Holder>,
            crash: bool,
        }
        impl Drop for Release {
            fn drop(&mut self) {
                let Some(mut holder) = self.holder.take() else {
                    return;
                };
                if std::thread::panicking() {
                    return;
                }
                if self.crash {
                    holder.kill();
                } else {
                    holder.tell("release");
                    let end = holder.end();
                    assert!(end == Some(0), "released worker failed: {end:?}");
                }
            }
        }
        let release = Release {
            holder: Some(holder),
            crash,
        };
        let competing = storage.clone();
        let control = root.join(CONTROL);
        let (during, result) = attempt_while_held(release, move |contention| {
            let _announces = crate::tests::contention_at(&control, contention);
            coordinate(Publisher::Bound(&competing)).map(|_| ())
        });
        let guard = coordinate(Publisher::Bound(&storage)).unwrap();
        let after = result.and_then(|()| admit_page(&guard, "page.html", 64, 16));
        Ok((during, after, inventory(guard.dir()).unwrap()))
    }

    lets_expect! {
        expect(duplicated_control(managed)) as duplicated_storage_control {
            let managed = false;
            to releases_the_shared_lease_before_the_duplicate_closes { equal((Attempt::Completed, Ok(()))) }
            when the_lease_is_exclusive { let managed = true; to releases_the_exclusive_lease_before_the_duplicate_closes { equal((Attempt::Completed, Ok(()))) } }
        }
        expect(hardlinked_control(second, carried, bytes)) as hardlinked_policy_control {
            let second = SecondName::OutsideTheRoot;
            let carried = Carried::Nothing;
            let bytes = 100;
            to writes_the_record_through_both_names { equal(ThroughTwoNames { outcome: Ok(()), control_file_length: 40, second_name_length: 40 }) }
            when it_carries_the_same_policy { let carried = Carried::TheSamePolicy; to accepts_the_policy { equal(ThroughTwoNames { outcome: Ok(()), control_file_length: 40, second_name_length: 40 }) } }
            when it_carries_another_policy { let carried = Carried::AnotherPolicy; to refuses_the_mismatch { equal(ThroughTwoNames { outcome: Err(StaticStorageError::PolicyMismatch), control_file_length: 40, second_name_length: 40 }) } }
            when the_second_name_is_in_the_root {
                let second = SecondName::InTheRoot;
                when the_limit_covers_the_record_under_both_names { let bytes = 80; to writes_the_record_through_both_names { equal(ThroughTwoNames { outcome: Ok(()), control_file_length: 40, second_name_length: 40 }) } }
                when the_limit_falls_one_byte_short_of_the_record_under_both_names { let bytes = 79; to refuses_the_installation_and_writes_nothing { equal(ThroughTwoNames { outcome: Err(exceeded("logical file bytes", 79, 80)), control_file_length: 0, second_name_length: 0 }) } }
                when it_carries_the_same_policy { let carried = Carried::TheSamePolicy; to accepts_the_policy { equal(ThroughTwoNames { outcome: Ok(()), control_file_length: 40, second_name_length: 40 }) } }
                when it_carries_another_policy { let carried = Carried::AnotherPolicy; to refuses_the_mismatch { equal(ThroughTwoNames { outcome: Err(StaticStorageError::PolicyMismatch), control_file_length: 40, second_name_length: 40 }) } }
            }
        }
        expect(on_linked(operation, linked)) as an_operation_on_a_site_root_whose_lock_files_share_a_file {
            let operation = OnLinked::Unbound;
            let linked = Linked::RootControlAndOutside;
            to publishes_the_page { equal(Some(Ok(()))) }
            when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to publishes_the_page { equal(Some(Ok(()))) } }
            when the_scratch_lock_has_a_name_outside_the_root {
                let linked = Linked::ScratchLockAndOutside;
                to publishes_the_page { equal(Some(Ok(()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to publishes_the_page { equal(Some(Ok(()))) } }
            }
            when the_publication_lock_has_a_name_outside_the_root {
                let linked = Linked::PublicationLockAndOutside;
                to publishes_the_page { equal(Some(Ok(()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to publishes_the_page { equal(Some(Ok(()))) } }
            }
            when the_root_control_file_is_the_control_file_of_a_directory_below {
                let linked = Linked::RootControlAndDirectoryControl;
                to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) } }
                when it_is_the_installation_of_a_policy { let operation = OnLinked::Installation; to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) } }
            }
            when the_root_control_file_is_the_scratch_lock {
                let linked = Linked::RootControlAndScratchLock;
                to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) } }
            }
            when the_root_control_file_is_the_publication_lock {
                let linked = Linked::RootControlAndPublicationLock;
                to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) } }
            }
            when the_scratch_lock_is_the_publication_lock {
                let linked = Linked::ScratchLockAndPublicationLock;
                to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) }
                when it_is_bound_after_a_foreign_publication { let operation = OnLinked::BoundAfterAForeignPublication; to is_refused_at_once { equal(Some(Err(held_by_this_thread()))) } }
            }
        }
        expect(behind_both_locks_of_a_page()) as a_publication_whose_scratch_lock_and_publication_lock_are_held {
            to waits_for_the_scratch_lock_then_the_publication_lock_and_publishes_the_page { equal((vec![0, 1], Ok(()), "PAGE".to_owned())) }
        }
        expect(bounded("the installation over a control entry", move || unsafe_control(entry))) as nonregular_policy_control {
            let entry = ControlEntry::Symlink;
            to refuses_the_symlink_and_preserves_its_target { equal((Err(StaticStorageError::InvalidPolicy), "MARKER".as_bytes().to_vec())) }
            when the_control_name_is_a_directory { let entry = ControlEntry::Directory; to refuses_a_directory { equal((Err(StaticStorageError::InvalidPolicy), "MARKER".as_bytes().to_vec())) } }
            when the_control_name_is_a_fifo { let entry = ControlEntry::Fifo; to refuses_without_waiting_for_a_writer { equal((Err(StaticStorageError::InvalidPolicy), "MARKER".as_bytes().to_vec())) } }
        }
        expect(process_lock(crash)) as cooperating_storage_process {
            let crash = false;
            to waits_for_the_competing_publication_before_admitting { equal(Ok((Attempt::WaitedForRelease, Ok(()), Usage { bytes: RECORD_LEN as u64, entries: 1 }))) }
            when the_publisher_is_killed_after_staging {
                let crash = true;
                to releases_the_lock_and_charges_the_remnant { equal(Ok((Attempt::WaitedForRelease, Err(exceeded("logical file bytes", RECORD_LEN as u64 + 80, RECORD_LEN as u64 + 97)), Usage { bytes: RECORD_LEN as u64 + 17, entries: 2 }))) }
            }
        }
        expect(installed()) as opening_static_storage {
            to persists_the_policy_and_counts_its_record { equal(Installed { recorded_limits: StaticStorageLimits::new().with_logical_file_bytes(RECORD_LEN as u64).with_namespace_entries(1), control_file_length: RECORD_LEN as u64, entries_in_the_root: 1 }) }
        }
        expect(reopen(changed, reopened)) as reopening_static_storage {
            let changed = false;
            let reopened = Reopened::AsInstalled;
            to preserves_the_control_inode_and_record { equal(Reopening { outcome: Ok(()), control_inode_kept: true, record_kept: true }) }
            when the_policy_differs {
                let changed = true;
                to refuses_without_rewriting { equal(Reopening { outcome: Err(StaticStorageError::PolicyMismatch), control_inode_kept: true, record_kept: true }) }
            }
            when another_publication_moved_the_generation {
                let reopened = Reopened::AfterAPublication;
                to preserves_the_control_inode_and_record { equal(Reopening { outcome: Ok(()), control_inode_kept: true, record_kept: true }) }
            }
            when the_record_was_written_by_0_8_0 {
                let reopened = Reopened::WrittenBy080;
                to preserves_the_control_inode_and_record { equal(Reopening { outcome: Ok(()), control_inode_kept: true, record_kept: true }) }
                when the_policy_differs {
                    let changed = true;
                    to refuses_without_rewriting { equal(Reopening { outcome: Err(StaticStorageError::PolicyMismatch), control_inode_kept: true, record_kept: true }) }
                }
            }
        }
        expect(invalid_existing()) as partial_storage_policy {
            to refuses_without_repairing_the_record { equal((Err(StaticStorageError::InvalidPolicy), "LNTX".as_bytes().to_vec())) }
        }
        expect(bootstrap(limits, asset)) as storage_policy_bootstrap {
            let limits = StaticStorageLimits::new().with_logical_file_bytes(RECORD_LEN as u64 - 1);
            let asset = false;
            to refuses_a_record_larger_than_the_byte_budget { equal(Bootstrap { outcome: Err(exceeded("logical file bytes", RECORD_LEN as u64 - 1, RECORD_LEN as u64)), control_file_length: 0, asset: None }) }
            when the_entry_budget_is_zero {
                let limits = StaticStorageLimits::new().with_namespace_entries(0);
                to charges_the_control_entry { equal(Bootstrap { outcome: Err(exceeded("namespace entries", 0, 1)), control_file_length: 0, asset: None }) }
            }
            when existing_assets_exceed_the_budget { let limits = StaticStorageLimits::new().with_logical_file_bytes(RECORD_LEN as u64 + 4); let asset = true; to preserves_assets_and_refuses_installation { equal(Bootstrap { outcome: Err(exceeded("logical file bytes", RECORD_LEN as u64 + 4, RECORD_LEN as u64 + 5)), control_file_length: 0, asset: Some("ASSET".as_bytes().to_vec()) }) } }
        }
        expect(byte_admission(limit, seed, html)) as static_storage_byte_admission {
            let limit = Some(RECORD_LEN as u64 + 80);
            let seed = Seed::Empty;
            let html = 64;
            to accepts_the_exact_peak_without_writing { equal((Ok(()), true)) }
            when one_byte_is_missing {
                let limit = Some(RECORD_LEN as u64 + 79);
                to refuses_before_staging { equal((Err(exceeded("logical file bytes", RECORD_LEN as u64 + 79, RECORD_LEN as u64 + 80)), true)) }
            }
            when the_budget_is_unlimited {
                let limit = None;
                to accepts_the_peak { equal((Ok(()), true)) }
            }
            when an_old_pair_will_be_replaced {
                let seed = Seed::Replaced;
                to keeps_old_bytes_in_the_peak { equal((Err(exceeded("logical file bytes", RECORD_LEN as u64 + 80, RECORD_LEN as u64 + 160)), true)) }
            }
            when a_crash_left_a_temporary_file {
                let seed = Seed::Orphan;
                to charges_the_remnant { equal((Err(exceeded("logical file bytes", RECORD_LEN as u64 + 80, RECORD_LEN as u64 + 97)), true)) }
            }
            when accounting_would_overflow {
                let html = u64::MAX;
                to refuses_overflow_without_writing { equal((Err(StaticStorageError::Overflow), true)) }
            }
        }
        expect(entry_admission(limit, layout)) as static_storage_entry_admission {
            let limit = 6;
            let layout = Layout::Short;
            let looked_up = vec![".leptos-static-18.lock".to_owned(), ".leptos-static-publish.lock".to_owned(), ".leptos-static-metadata".to_owned()];
            to accepts_two_locks_the_metadata_directory_and_two_staging_entries { equal((Ok(()), true, looked_up.clone())) }
            when one_entry_is_missing {
                let limit = 5;
                to refuses_before_creating_entries { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) }
            }
            // Below a missing directory no name is looked up: each is charged.
            when two_parent_directories_are_missing {
                let layout = Layout::Nested;
                let looked_up = Vec::<String>::new();
                to charges_both_directories { equal((Err(exceeded("namespace entries", 6, 8)), true, looked_up.clone())) }
                // A name taken in the site root is not the name in the directory of the page.
                when the_lock_of_the_page_is_taken_in_the_site_root { let limit = 8; let layout = Layout::Taken(Site::BelowMissingDirectories, MadeName::LockOfThePage, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 8, 9)), true, looked_up.clone())) } }
                when the_publication_lock_is_taken_in_the_site_root { let limit = 8; let layout = Layout::Taken(Site::BelowMissingDirectories, MadeName::PublicationLock, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 8, 9)), true, looked_up.clone())) } }
                when the_name_of_the_metadata_directory_is_taken_in_the_site_root { let limit = 8; let layout = Layout::Taken(Site::BelowMissingDirectories, MadeName::MetadataDirectory, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 8, 9)), true, looked_up.clone())) } }
            }
            when the_name_reaches_the_filename_limit { let layout = Layout::Long; let looked_up = vec![".leptos-static-31.lock".to_owned(), ".leptos-static-publish.lock".to_owned(), ".leptos-static-metadata".to_owned()]; to charges_no_extra_entry { equal((Ok(()), true, looked_up.clone())) } }
            when locks_already_exist {
                let layout = Layout::ExistingLocks;
                to counts_only_new_staging_entries { equal((Ok(()), true, looked_up.clone())) }
            }
            when an_old_pair_will_be_replaced {
                let layout = Layout::Replacement;
                to keeps_two_new_staging_entries_in_the_peak { equal((Err(exceeded("namespace entries", 6, 8)), true, looked_up.clone())) }
            }
            // An entry of any type at a name that the publication makes is
            // already in the inventory: one entry over the limit either way.
            when the_lock_of_the_page_is_taken {
                let limit = 5;
                let layout = Layout::Taken(Site::Root, MadeName::LockOfThePage, Occupant::File);
                to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) }
                when it_is_a_directory { let layout = Layout::Taken(Site::Root, MadeName::LockOfThePage, Occupant::Directory); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_dangling_symlink { let layout = Layout::Taken(Site::Root, MadeName::LockOfThePage, Occupant::DanglingSymlink); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_fifo { let layout = Layout::Taken(Site::Root, MadeName::LockOfThePage, Occupant::Fifo); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
            }
            when the_publication_lock_is_taken {
                let limit = 5;
                let layout = Layout::Taken(Site::Root, MadeName::PublicationLock, Occupant::File);
                to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) }
                when it_is_a_directory { let layout = Layout::Taken(Site::Root, MadeName::PublicationLock, Occupant::Directory); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_dangling_symlink { let layout = Layout::Taken(Site::Root, MadeName::PublicationLock, Occupant::DanglingSymlink); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_fifo { let layout = Layout::Taken(Site::Root, MadeName::PublicationLock, Occupant::Fifo); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
            }
            when the_name_of_the_metadata_directory_is_taken {
                let limit = 5;
                let layout = Layout::Taken(Site::Root, MadeName::MetadataDirectory, Occupant::File);
                to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) }
                when it_is_a_directory { let layout = Layout::Taken(Site::Root, MadeName::MetadataDirectory, Occupant::Directory); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_dangling_symlink { let layout = Layout::Taken(Site::Root, MadeName::MetadataDirectory, Occupant::DanglingSymlink); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
                when it_is_a_fifo { let layout = Layout::Taken(Site::Root, MadeName::MetadataDirectory, Occupant::Fifo); to charges_the_name_once { equal((Err(exceeded("namespace entries", 5, 6)), true, looked_up.clone())) } }
            }
            when the_page_lies_in_an_existing_directory {
                let layout = Layout::InDirectory;
                to looks_the_names_up_in_that_directory { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) }
                // The type of the entry is read by `Anchor::holds` alone, which
                // takes the directory and the name as arguments and does not
                // branch on them: each type meets one name.
                when the_lock_of_the_page_is_taken_there {
                    let layout = Layout::Taken(Site::Directory, MadeName::LockOfThePage, Occupant::File);
                    to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) }
                    when it_is_a_directory { let layout = Layout::Taken(Site::Directory, MadeName::LockOfThePage, Occupant::Directory); to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) } }
                }
                when the_publication_lock_is_taken_there {
                    let layout = Layout::Taken(Site::Directory, MadeName::PublicationLock, Occupant::File);
                    to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) }
                    when it_is_a_dangling_symlink { let layout = Layout::Taken(Site::Directory, MadeName::PublicationLock, Occupant::DanglingSymlink); to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) } }
                }
                when the_name_of_the_metadata_directory_is_taken_there {
                    let layout = Layout::Taken(Site::Directory, MadeName::MetadataDirectory, Occupant::File);
                    to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) }
                    when it_is_a_fifo { let layout = Layout::Taken(Site::Directory, MadeName::MetadataDirectory, Occupant::Fifo); to charges_the_name_once { equal((Err(exceeded("namespace entries", 6, 7)), true, looked_up.clone())) } }
                }
                // The type is not read for a name taken outside the directory of the page.
                when the_lock_of_the_page_is_taken_in_the_site_root { let limit = 7; let layout = Layout::Taken(Site::AboveTheDirectory, MadeName::LockOfThePage, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 7, 8)), true, looked_up.clone())) } }
                when the_publication_lock_is_taken_in_the_site_root { let limit = 7; let layout = Layout::Taken(Site::AboveTheDirectory, MadeName::PublicationLock, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 7, 8)), true, looked_up.clone())) } }
                when the_name_of_the_metadata_directory_is_taken_in_the_site_root { let limit = 7; let layout = Layout::Taken(Site::AboveTheDirectory, MadeName::MetadataDirectory, Occupant::File); to charges_the_name_again { equal((Err(exceeded("namespace entries", 7, 8)), true, looked_up.clone())) } }
            }
        }
        expect(bounded("the inventory of a site root", move || scanned(contents))) as storage_inventory {
            let contents = Contents::Ordinary;
            to counts_assets_invalid_metadata_and_remnants { equal(Ok(Usage { bytes: 14, entries: 3 })) }
            when a_file_has_another_hard_link {
                let contents = Contents::HardLink;
                to charges_each_named_file { equal(Ok(Usage { bytes: 10, entries: 2 })) }
            }
            when a_symlink_targets_a_directory {
                let contents = Contents::SymlinkDirectory;
                to charges_the_link_without_traversing_it { equal(Ok(Usage { bytes: 5, entries: 2 })) }
            }
            when a_directory_is_empty {
                let contents = Contents::EmptyDirectory;
                to charges_the_directory_entry { equal(Ok(Usage { bytes: 5, entries: 2 })) }
            }
            when a_fifo_is_present {
                let contents = Contents::Fifo;
                to counts_without_opening_the_fifo { equal(Ok(Usage { bytes: 5, entries: 2 })) }
            }
            when a_directory_cannot_be_read {
                let contents = Contents::Unreadable;
                to propagates_the_inventory_error { have_io_error(IoValue::os(rustix::io::Errno::ACCESS)) }
            }
        }
        expect(bounded("the inventory beside a writer", move || vanishing(holding, at, step, writer))) as an_entry_gone_during_the_inventory {
            let holding = Holding::File;
            let at = At::Entry;
            let step = InventoryStep::Status;
            let writer = Writer::Removes;
            when the_entry_is_gone_before_its_status {
                to leaves_the_entry_out { equal(Ok(Usage { bytes: 0, entries: 0 })) }
                when it_is_a_symlink {
                    let holding = Holding::Symlink;
                    to leaves_the_entry_out { equal(Ok(Usage { bytes: 0, entries: 0 })) }
                }
                when it_is_a_fifo {
                    let holding = Holding::Fifo;
                    to leaves_the_entry_out { equal(Ok(Usage { bytes: 0, entries: 0 })) }
                }
                when it_is_a_directory {
                    let holding = Holding::EmptyDirectory;
                    to leaves_the_entry_out { equal(Ok(Usage { bytes: 0, entries: 0 })) }
                }
                when it_is_moved_out_of_the_site_root {
                    let writer = Writer::MovesItOut;
                    to leaves_the_entry_out { equal(Ok(Usage { bytes: 0, entries: 0 })) }
                }
                when it_is_the_first_of_two_files_that_the_scan_reaches {
                    let holding = Holding::TwoFiles;
                    let at = At::FirstOfTwo;
                    to counts_the_other_file { equal(Ok(Usage { bytes: 4, entries: 1 })) }
                }
                when it_is_in_a_directory {
                    let holding = Holding::FileInADirectory;
                    let at = At::EntryInTheDirectory;
                    to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                    when the_directory_is_removed_with_it {
                        let writer = Writer::RemovesItsDirectory;
                        to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                    }
                }
            }
            when a_directory_is_gone_before_its_open {
                let holding = Holding::EmptyDirectory;
                let step = InventoryStep::Open;
                to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                when it_holds_a_file {
                    let holding = Holding::FileInADirectory;
                    to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                }
                when it_is_replaced_by_a_regular_file {
                    let writer = Writer::ReplacesItWithAFile;
                    to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                }
                when it_is_in_another_directory {
                    let holding = Holding::DirectoryInADirectory;
                    let at = At::EntryInTheDirectory;
                    to counts_both_directories_alone { equal(Ok(Usage { bytes: 0, entries: 2 })) }
                }
                when it_is_the_first_of_two_directories_that_the_scan_reaches {
                    let holding = Holding::TwoDirectories;
                    let at = At::FirstOfTwo;
                    to counts_it_and_the_other_directory_with_its_file { equal(Ok(Usage { bytes: 4, entries: 3 })) }
                }
            }
            when a_directory_is_gone_before_its_listing {
                let holding = Holding::FileInADirectory;
                let step = InventoryStep::Listing;
                to counts_the_directory_alone { equal(Ok(Usage { bytes: 0, entries: 1 })) }
                when it_is_the_first_of_two_directories_that_the_scan_reaches {
                    let holding = Holding::TwoDirectories;
                    let at = At::FirstOfTwo;
                    to counts_it_and_the_other_directory_with_its_file { equal(Ok(Usage { bytes: 4, entries: 3 })) }
                }
            }
        }
        expect(scope(which)) as static_storage_scope {
            let which = Scope::Same;
            to admits_the_bound_root { equal(Ok(())) }
            when an_ancestor_is_managed {
                let which = Scope::ParentManaged;
                to refuses_a_nested_scope { equal(Err(StaticStorageError::UnsupportedRoot)) }
            }
            when a_descendant_is_managed {
                let which = Scope::ChildManaged;
                to refuses_an_overlapping_scope { equal(Err(StaticStorageError::UnsupportedRoot)) }
                // The inventory opens a directory of the first level from the
                // listing of the root and each deeper one from the listing of
                // a directory that it opened, by the same step, so a depth
                // past two is as two.
                when it_is_two_levels_below_the_root {
                    let which = Scope::GrandchildManaged;
                    to refuses_an_overlapping_scope { equal(Err(StaticStorageError::UnsupportedRoot)) }
                }
            }
            when an_unlimited_writer_enters_a_managed_child {
                let which = Scope::ChildDestination;
                to requires_the_installed_binding { equal(Err(StaticStorageError::BindingRequired)) }
            }
            when an_unlimited_writer_uses_an_unmanaged_sibling {
                let which = Scope::SiblingDestination;
                to admits_the_disjoint_destination { equal(Ok(())) }
            }
        }
        expect(foreign_publication()) as admission_after_a_foreign_publication {
            to charges_the_bytes_the_other_process_published { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) }
        }
        expect(after_reinstallation(binding, reinstalled, kept, published, loss)) as an_admission_after_the_policy_record_was_lost_and_installed_again {
            let binding = Binding::BeforeTheLoss;
            let reinstalled = Reinstalled::WithTheSameLimits;
            let kept = KeptBeforeTheLoss::TheInventoryOfItsInstallation;
            let published = true;
            let loss = Loss::Truncated;
            when the_publisher_is_bound_before_the_loss {
                when the_policy_is_installed_again_with_the_same_limits {
                    when the_earlier_binding_keeps_the_inventory_of_its_installation {
                        let kept = KeptBeforeTheLoss::TheInventoryOfItsInstallation;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_the_inventory_after_its_publication {
                        let kept = KeptBeforeTheLoss::TheInventoryAfterItsPublication;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 315, RECORD_LEN as u64 + 316))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 315, RECORD_LEN as u64 + 316))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_no_inventory {
                        let kept = KeptBeforeTheLoss::Nothing;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                }
                when the_policy_is_installed_again_with_a_limit_one_byte_lower {
                    let reinstalled = Reinstalled::WithALimitOneByteLower;
                    // What the storage keeps and what was published are not
                    // opened: the limits are compared before any inventory.
                    when the_control_file_is_truncated { to refuses_the_mismatch { equal(Err(StaticStorageError::PolicyMismatch)) } }
                    when the_control_file_is_removed { let loss = Loss::Removed; to refuses_the_mismatch { equal(Err(StaticStorageError::PolicyMismatch)) } }
                }
            }
            when the_publisher_is_bound_by_the_installation_after_the_loss {
                let binding = Binding::AfterTheReinstallation;
                when the_policy_is_installed_again_with_the_same_limits {
                    when the_earlier_binding_keeps_the_inventory_of_its_installation {
                        let kept = KeptBeforeTheLoss::TheInventoryOfItsInstallation;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_the_inventory_after_its_publication {
                        let kept = KeptBeforeTheLoss::TheInventoryAfterItsPublication;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 315, RECORD_LEN as u64 + 316))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 315, RECORD_LEN as u64 + 316))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_no_inventory {
                        let kept = KeptBeforeTheLoss::Nothing;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 177, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                }
                when the_policy_is_installed_again_with_a_limit_one_byte_lower {
                    let reinstalled = Reinstalled::WithALimitOneByteLower;
                    when the_earlier_binding_keeps_the_inventory_of_its_installation {
                        let kept = KeptBeforeTheLoss::TheInventoryOfItsInstallation;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 176, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 176, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_the_inventory_after_its_publication {
                        let kept = KeptBeforeTheLoss::TheInventoryAfterItsPublication;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 314, RECORD_LEN as u64 + 316))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 314, RECORD_LEN as u64 + 316))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                    when the_earlier_binding_keeps_no_inventory {
                        let kept = KeptBeforeTheLoss::Nothing;
                        when another_publisher_published_before_the_loss {
                            when the_control_file_is_truncated { to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 176, RECORD_LEN as u64 + 178))) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to charges_the_page_of_the_other_publisher { equal(Err(exceeded("logical file bytes", RECORD_LEN as u64 + 176, RECORD_LEN as u64 + 178))) } }
                        }
                        when nobody_else_published {
                            let published = false;
                            when the_control_file_is_truncated { to admits_the_page { equal(Ok(())) } }
                            when the_control_file_is_removed { let loss = Loss::Removed; to admits_the_page { equal(Ok(())) } }
                        }
                    }
                }
            }
        }
        expect(after_reclaim(reclaim, limit)) as the_next_admission_after_a_reclaim_before_admission {
            let reclaim = Reclaim::NothingFound;
            let limit = 8;
            to keeps_the_publication_generation { have(generation) equal(0) }
            to admits_the_peak_over_both_files { have(admitted) equal(Ok(())) }
            when one_entry_is_missing {
                let limit = 7;
                to refuses_the_peak_over_both_files { have(admitted) equal(Err(exceeded("namespace entries", 7, 8))) }
            }
            when the_reclaim_removes_both_files {
                let reclaim = Reclaim::RemovesBoth;
                let limit = 6;
                to moves_the_publication_generation { have(generation) equal(1) }
                to admits_the_peak_without_them { have(admitted) equal(Ok(())) }
                when one_entry_is_missing {
                    let limit = 5;
                    to refuses_the_peak_without_them { have(admitted) equal(Err(exceeded("namespace entries", 5, 6))) }
                }
            }
            when the_reclaim_fails_without_changes {
                let reclaim = Reclaim::FailsWithoutChanges;
                to moves_the_publication_generation { have(generation) equal(1) }
                to admits_the_peak_over_both_files { have(admitted) equal(Ok(())) }
                when one_entry_is_missing {
                    let limit = 7;
                    to refuses_the_peak_over_both_files { have(admitted) equal(Err(exceeded("namespace entries", 7, 8))) }
                }
            }
            when the_reclaim_removes_one_file_and_fails {
                let reclaim = Reclaim::RemovesOneAndFails;
                let limit = 7;
                to moves_the_publication_generation { have(generation) equal(1) }
                to admits_the_peak_over_the_file_left { have(admitted) equal(Ok(())) }
                when one_entry_is_missing {
                    let limit = 6;
                    to refuses_the_peak_over_the_file_left { have(admitted) equal(Err(exceeded("namespace entries", 6, 7))) }
                }
            }
            when the_process_ends_after_the_reclaim_removed_one_file {
                let reclaim = Reclaim::RemovesOneAndTheProcessEnds;
                let limit = 7;
                to moves_the_publication_generation { have(generation) equal(1) }
                to admits_the_peak_over_the_file_left { have(admitted) equal(Ok(())) }
                when one_entry_is_missing {
                    let limit = 6;
                    to refuses_the_peak_over_the_file_left { have(admitted) equal(Err(exceeded("namespace entries", 6, 7))) }
                }
            }
            when the_reclaim_creates_a_file_and_fails {
                let reclaim = Reclaim::CreatesOneAndFails;
                let limit = 9;
                to moves_the_publication_generation { have(generation) equal(1) }
                to admits_the_peak_over_the_three_files { have(admitted) equal(Ok(())) }
                when one_entry_is_missing {
                    let limit = 8;
                    to refuses_the_peak_over_the_three_files { have(admitted) equal(Err(exceeded("namespace entries", 8, 9))) }
                }
            }
        }
        expect(unreadable_ancestor(bound)) as site_root_below_an_unreadable_ancestor {
            let bound = true;
            to installs_and_admits { equal(Ok(())) }
            when the_publisher_is_unlimited { let bound = false; to admits { equal(Ok(())) } }
        }
        expect(bound_publication_over(record, mode)) as a_publication_under_the_policy_by_the_record_of_its_root {
            let record = RecordOfTheRoot::TheInstalledPolicy;
            let mode = ModeOfTheRoot::Writable;
            to admits_the_publication_and_keeps_the_record { equal((Ok(()), record_bytes(RecordOfTheRoot::TheInstalledPolicy))) }
            when the_site_root_is_read_only { let mode = ModeOfTheRoot::ReadOnly; to admits_the_publication_and_keeps_the_record { equal((Ok(()), record_bytes(RecordOfTheRoot::TheInstalledPolicy))) } }
            when the_control_file_is_empty {
                let record = RecordOfTheRoot::Nothing;
                to refuses_a_root_without_a_policy_and_keeps_the_file_empty { equal((Err(StaticStorageError::PolicyNotInstalled), Some(Vec::<u8>::new()))) }
                when the_site_root_is_read_only { let mode = ModeOfTheRoot::ReadOnly; to refuses_a_root_without_a_policy_and_keeps_the_file_empty { equal((Err(StaticStorageError::PolicyNotInstalled), Some(Vec::<u8>::new()))) } }
            }
            when there_is_no_control_file {
                let record = RecordOfTheRoot::NoFile;
                to refuses_a_root_without_a_policy_and_makes_no_control_file { equal((Err(StaticStorageError::PolicyNotInstalled), None)) }
                when the_site_root_is_read_only { let mode = ModeOfTheRoot::ReadOnly; to refuses_a_root_without_a_policy_and_makes_no_control_file { equal((Err(StaticStorageError::PolicyNotInstalled), None)) } }
            }
            // The mode of the root is not opened below: a control file that
            // carries a record is there, so the publication makes no entry.
            when the_record_carries_another_byte_limit {
                let record = RecordOfTheRoot::AnotherByteLimit;
                to refuses_the_mismatch_and_keeps_the_record { equal((Err(StaticStorageError::PolicyMismatch), record_bytes(RecordOfTheRoot::AnotherByteLimit))) }
            }
            when the_record_carries_another_entry_limit {
                let record = RecordOfTheRoot::AnotherEntryLimit;
                to refuses_the_mismatch_and_keeps_the_record { equal((Err(StaticStorageError::PolicyMismatch), record_bytes(RecordOfTheRoot::AnotherEntryLimit))) }
            }
            when the_record_is_damaged {
                let record = RecordOfTheRoot::Damaged;
                to refuses_the_record_and_keeps_it { equal((Err(StaticStorageError::InvalidPolicy), record_bytes(RecordOfTheRoot::Damaged))) }
            }
        }
        expect(coordinated(state)) as storage_coordination {
            let state = LockState::Released;
            to admits_after_guard_release { equal((Attempt::Completed, Ok(()))) }
            when a_managed_guard_is_alive { let state = LockState::Held; to waits_for_the_competing_publication { equal((Attempt::WaitedForRelease, Ok(()))) } }
            when an_unlimited_guard_predates_installation {
                let state = LockState::DefaultHolder;
                to refuses_installation_without_waiting { equal((Attempt::Completed, Err(StaticStorageError::Busy))) }
            }
            when an_unlimited_publisher_follows_installation {
                let state = LockState::DefaultAfterPolicy;
                to requires_binding { equal((Attempt::Completed, Err(StaticStorageError::BindingRequired))) }
            }
            when a_policy_is_installed_while_a_managed_guard_is_alive {
                let state = LockState::InstallationBesideAManagedGuard;
                to refuses_installation_without_waiting { equal((Attempt::Completed, Err(StaticStorageError::Busy))) }
            }
            when an_unlimited_publisher_arrives_while_an_unlimited_guard_is_alive {
                let state = LockState::UnlimitedBesideAnUnlimitedGuard;
                to admits_beside_the_other_publisher { equal((Attempt::Completed, Ok(()))) }
            }
            when an_unlimited_publisher_arrives_while_a_managed_guard_is_alive {
                let state = LockState::UnlimitedBesideAManagedGuard;
                to waits_for_the_competing_publication_and_requires_binding { equal((Attempt::WaitedForRelease, Err(StaticStorageError::BindingRequired))) }
            }
            when an_unlimited_publisher_arrives_while_an_installation_holds_the_root_without_a_record {
                let state = LockState::UnlimitedBesideAnInstallationWithoutARecord;
                to waits_for_the_installation_and_admits { equal((Attempt::WaitedForRelease, Ok(()))) }
            }
            when an_unlimited_publisher_finds_a_damaged_record {
                let state = LockState::UnlimitedBesideADamagedRecord;
                to refuses_the_record { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) }
            }
        }
        expect(inside_managed_storage(site_root, default)) as a_site_root_inside_managed_storage {
            let default = false;
            when it_does_not_exist {
                let site_root = ManagedAbove::Missing;
                to refuses_installation_before_creating_directories { equal((Err(StaticStorageError::UnsupportedRoot), true)) }
                when the_publisher_has_no_binding { let default = true; to refuses_publication_before_creating_directories { equal((Err(StaticStorageError::BindingRequired), true)) } }
            }
            when it_exists {
                let site_root = ManagedAbove::Existing;
                to refuses_installation_and_writes_nothing { equal((Err(StaticStorageError::UnsupportedRoot), true)) }
                when the_publisher_has_no_binding { let default = true; to refuses_publication_and_writes_nothing { equal((Err(StaticStorageError::BindingRequired), true)) } }
            }
            when the_process_keeps_it_from_before_the_policy_above {
                let site_root = ManagedAbove::Kept;
                to refuses_installation_and_writes_nothing { equal((Err(StaticStorageError::UnsupportedRoot), true)) }
                when the_publisher_has_no_binding { let default = true; to refuses_publication_and_writes_nothing { equal((Err(StaticStorageError::BindingRequired), true)) } }
            }
        }
        expect(probed(reached, name, holder)) as the_control_file_of_another_directory {
            let holder = Holder::Nobody;
            when it_is_reached_by_the_path_of_its_directory {
                let reached = Reached::ByPath;
                when it_is_absent { let name = ControlName::Absent; to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) } }
                when it_is_empty {
                    let name = ControlName::Empty;
                    to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_carries_a_policy {
                    let name = ControlName::Policy;
                    to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_is_shorter_than_a_record {
                    let name = ControlName::Truncated;
                    to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_carries_a_record_of_an_unknown_version {
                    let name = ControlName::UnknownVersion;
                    to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_is_a_symlink { let name = ControlName::Symlink; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when it_is_a_fifo { let name = ControlName::Fifo; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when it_is_a_directory { let name = ControlName::Directory; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when its_file_has_a_second_name { let name = ControlName::SecondName; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                when its_file_cannot_be_read { let name = ControlName::Unreadable; to reports_the_denied_open_at_once { completed_with_io_error(IoValue::os(rustix::io::Errno::ACCESS)) } }
            }
            when it_is_reached_through_a_handle_of_its_directory {
                let reached = Reached::ThroughItsHandle;
                when it_is_absent { let name = ControlName::Absent; to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) } }
                when it_is_empty {
                    let name = ControlName::Empty;
                    to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to finds_no_policy_at_once { equal((Attempt::Completed, Ok(false))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_carries_a_policy {
                    let name = ControlName::Policy;
                    to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_is_shorter_than_a_record {
                    let name = ControlName::Truncated;
                    to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_carries_a_record_of_an_unknown_version {
                    let name = ControlName::UnknownVersion;
                    to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) }
                    when another_holder_holds_it_shared { let holder = Holder::Shared; to refuses_the_record_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                    when another_holder_holds_it_exclusively { let holder = Holder::Exclusive; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                }
                when it_is_a_symlink { let name = ControlName::Symlink; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when it_is_a_fifo { let name = ControlName::Fifo; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when it_is_a_directory { let name = ControlName::Directory; to refuses_the_file_at_once { equal((Attempt::Completed, Err(StaticStorageError::InvalidPolicy))) } }
                when its_file_has_a_second_name { let name = ControlName::SecondName; to finds_a_policy_at_once { equal((Attempt::Completed, Ok(true))) } }
                when its_file_cannot_be_read { let name = ControlName::Unreadable; to reports_the_denied_open_at_once { completed_with_io_error(IoValue::os(rustix::io::Errno::ACCESS)) } }
            }
        }
        expect(beside_held(operation, held_at, record)) as an_operation_beside_a_control_file_held_exclusively {
            let record = HeldRecord::Empty;
            when a_policy_is_installed {
                let operation = Operation::Installation;
                when the_held_file_is_of_the_parent_of_its_existing_site_root {
                    let held_at = HeldAt::AboveAnExistingRoot;
                    to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) } }
                }
                when the_held_file_is_of_the_existing_directory_of_its_missing_site_root {
                    let held_at = HeldAt::TheExistingDirectoryOfAMissingRoot;
                    to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: false }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: false }) } }
                }
                when the_held_file_is_of_a_directory_above_its_missing_site_root {
                    let held_at = HeldAt::AboveAMissingRoot;
                    to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: false }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: false }) } }
                }
                when the_held_file_is_of_a_directory_in_its_site_root {
                    let held_at = HeldAt::Below;
                    to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) } }
                }
            }
            when a_page_is_published_without_a_policy {
                let operation = Operation::Unbound;
                when the_held_file_is_of_the_parent_of_its_existing_site_root {
                    let held_at = HeldAt::AboveAnExistingRoot;
                    to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: true }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: true }) } }
                }
                when the_held_file_is_of_the_existing_directory_of_its_missing_site_root {
                    let held_at = HeldAt::TheExistingDirectoryOfAMissingRoot;
                    to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: false }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: false }) } }
                }
                when the_held_file_is_of_a_directory_above_its_missing_site_root {
                    let held_at = HeldAt::AboveAMissingRoot;
                    to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: false }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once_before_making_its_site_root { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: false }) } }
                }
                when the_held_file_is_of_the_directory_of_the_page {
                    let held_at = HeldAt::OnThePath;
                    to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: true }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::BindingRequired), site_root_exists: true }) } }
                }
            }
            when a_page_is_published_under_a_policy_after_a_foreign_publication {
                let operation = Operation::BoundAfterAForeignPublication;
                when the_held_file_is_of_a_directory_in_its_site_root {
                    let held_at = HeldAt::Below;
                    to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) }
                    when it_carries_a_policy { let record = HeldRecord::Policy; to is_refused_at_once { equal(BesideTheHolder { attempt: Attempt::Completed, outcome: Err(StaticStorageError::UnsupportedRoot), site_root_exists: true }) } }
                }
            }
        }
    }
}

/// What an operation of a publication gave its ledger.
#[derive(Clone, Copy, Debug)]
enum Recorded {
    /// `Ok`, with this effect.
    Changed(Effect),
    /// `Err`.
    Failed,
}

/// The inventory `base` with the changes of a ledger that recorded
/// `operations` in order.
fn applied(operations: &[Recorded], base: Usage) -> Option<Usage> {
    let ledger = Ledger::new();
    for operation in operations {
        let result = match *operation {
            Recorded::Changed(effect) => Ok(effect),
            Recorded::Failed => Err(io::Error::other("the operation failed")),
        };
        let _ = ledger.record(result, |effect| *effect);
    }
    ledger.applied_to(base)
}

lets_expect! {
    expect(applied(&operations, base)) as the_ledger_of_a_publication {
        let base = Usage { bytes: 10, entries: 3 };
        let operations = Vec::<Recorded>::new();
        to keeps_the_inventory { equal(Some(Usage { bytes: 10, entries: 3 })) }
        when an_entry_is_made { let operations = vec![Recorded::Changed(Effect::made(5))]; to adds_the_entry_and_its_bytes { equal(Some(Usage { bytes: 15, entries: 4 })) } }
        when bytes_are_written { let operations = vec![Recorded::Changed(Effect::written(4))]; to adds_the_bytes { equal(Some(Usage { bytes: 14, entries: 3 })) } }
        when an_entry_is_made_and_another_is_removed { let operations = vec![Recorded::Changed(Effect::made(5)), Recorded::Changed(Effect::removed(7))]; to applies_both { equal(Some(Usage { bytes: 8, entries: 3 })) } }
        when an_operation_fails { let operations = vec![Recorded::Failed]; to knows_no_inventory { equal(None) } }
        when an_operation_fails_after_a_change { let operations = vec![Recorded::Changed(Effect::made(5)), Recorded::Failed]; to knows_no_inventory { equal(None) } }
        when a_change_follows_a_failed_operation { let operations = vec![Recorded::Failed, Recorded::Changed(Effect::made(5))]; to knows_no_inventory { equal(None) } }
        when the_changes_pass_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect::written(u64::MAX)), Recorded::Changed(Effect::written(1))]; to knows_no_inventory { equal(None) } }
        when the_inventory_with_the_changes_passes_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect::written(u64::MAX))]; to knows_no_inventory { equal(None) } }
        when more_bytes_are_removed_than_the_inventory_holds { let operations = vec![Recorded::Changed(Effect::removed(11))]; to knows_no_inventory { equal(None) } }
        when more_entries_are_removed_than_the_inventory_holds { let operations = vec![Recorded::Changed(Effect::removed(0)); 4]; to knows_no_inventory { equal(None) } }
        when the_entries_that_the_changes_add_pass_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect { added: Usage { bytes: 0, entries: u64::MAX }, ..Effect::NONE }), Recorded::Changed(Effect::made(0))]; to knows_no_inventory { equal(None) } }
        when the_bytes_that_the_changes_remove_pass_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect::removed(u64::MAX)), Recorded::Changed(Effect::removed(1))]; to knows_no_inventory { equal(None) } }
        when the_entries_that_the_changes_remove_pass_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect { removed: Usage { bytes: 0, entries: u64::MAX }, ..Effect::NONE }), Recorded::Changed(Effect::removed(0))]; to knows_no_inventory { equal(None) } }
        when the_entries_of_the_inventory_with_the_changes_pass_the_range_of_a_u64 { let operations = vec![Recorded::Changed(Effect { added: Usage { bytes: 0, entries: u64::MAX }, ..Effect::NONE })]; to knows_no_inventory { equal(None) } }
    }
}

#[cfg(all(test, unix))]
mod accounting {
    use super::*;

    /// What the ledger of a publication knows when its admission takes it.
    #[derive(Clone, Copy, Debug)]
    enum Changes {
        /// No changes.
        Empty,
        /// Changes whose bytes take an inventory past the range of a u64.
        PastTheRange,
        /// Nothing: an operation failed.
        Unknown,
    }

    /// A ledger that knows what `changes` says.
    fn ledger_of(changes: Changes) -> Ledger {
        let ledger = Ledger::new();
        let result = match changes {
            Changes::Empty => return ledger,
            Changes::PastTheRange => Ok(Effect::written(u64::MAX)),
            Changes::Unknown => Err(io::Error::other("the operation failed")),
        };
        let _ = ledger.record(result, |effect| *effect);
        ledger
    }

    /// What the storage keeps when a publication reads the generation of
    /// the control record.
    #[derive(Clone, Copy, Debug)]
    enum Kept {
        /// The inventory of its installation at that generation.
        TheInventory,
        /// No inventory.
        Nothing,
    }

    /// A policy without limits is installed into a fresh site root, and its
    /// storage keeps what `kept` says. The admission of a publication of
    /// `page.html` of 7 and 2 bytes over a ledger that knows what `changes`
    /// says, and the inventories of the site root that it takes.
    fn admission(kept: Kept, changes: Changes) -> (Result<(), StaticStorageError>, u64) {
        let root = TempRoot::new("static_storage_admission_inventories");
        let storage = install(&root, StaticStorageLimits::new()).unwrap();
        if let Kept::Nothing = kept {
            storage.remember(None);
        }
        let guard = coordinate(Publisher::Bound(&storage)).unwrap();
        let file = below("page.html");
        let probe = guard.site_root().probe(&file).unwrap();
        let ledger = ledger_of(changes);
        let inventories = crate::tests::inventories_of(&root);
        let admitted = guard.admit(&probe, &file, 7, 2, &ledger);
        (admitted, inventories.passes())
    }

    /// A policy without limits is installed into a fresh site root, whose
    /// control record then carries the publication generation `start`. A
    /// publication of `page.html` is admitted over a ledger that knows what
    /// `changes` says and settles: the generation of the control record
    /// afterwards, and whether the storage keeps an inventory at it.
    fn settled(start: u64, changes: Changes) -> (u64, bool) {
        let root = TempRoot::new("static_storage_settle");
        let storage = install(&root, StaticStorageLimits::new()).unwrap();
        let mut control = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join(CONTROL))
            .unwrap();
        write_generation(&mut control, start).unwrap();
        let guard = coordinate(Publisher::Bound(&storage)).unwrap();
        let file = below("page.html");
        let probe = guard.site_root().probe(&file).unwrap();
        let ledger = ledger_of(changes);
        guard.admit(&probe, &file, 7, 2, &ledger).unwrap();
        guard.settle(&ledger);
        (
            generation(&root).unwrap(),
            storage.cached(version(&root).unwrap()).is_some(),
        )
    }

    lets_expect! {
        expect(admission(kept, changes)) as the_inventories_of_an_admission {
            let kept = Kept::TheInventory;
            when the_ledger_knows_its_changes { let changes = Changes::Empty; to takes_none { equal((Ok(()), 0)) } }
            when the_changes_take_the_inventory_past_the_range_of_a_u64 { let changes = Changes::PastTheRange; to takes_one { equal((Ok(()), 1)) } }
            when an_operation_failed { let changes = Changes::Unknown; to takes_one { equal((Ok(()), 1)) } }
            when the_storage_keeps_no_inventory {
                let kept = Kept::Nothing;
                when the_ledger_knows_its_changes { let changes = Changes::Empty; to takes_one { equal((Ok(()), 1)) } }
                when the_changes_take_the_inventory_past_the_range_of_a_u64 { let changes = Changes::PastTheRange; to takes_two { equal((Ok(()), 2)) } }
                when an_operation_failed { let changes = Changes::Unknown; to takes_two { equal((Ok(()), 2)) } }
            }
        }
        expect(settled(start, changes)) as the_end_of_an_admitted_publication {
            let start = 0;
            when the_ledger_knows_its_changes { let changes = Changes::Empty; to keeps_the_inventory_two_generations_on { equal((2, true)) } }
            when the_changes_take_the_inventory_past_the_range_of_a_u64 { let changes = Changes::PastTheRange; to keeps_no_inventory_two_generations_on { equal((2, false)) } }
            when an_operation_failed { let changes = Changes::Unknown; to keeps_no_inventory_two_generations_on { equal((2, false)) } }
            when the_generation_can_move_only_once_more {
                let start = u64::MAX - 1;
                when the_ledger_knows_its_changes { let changes = Changes::Empty; to keeps_no_inventory_at_the_last_generation { equal((u64::MAX, false)) } }
                when the_changes_take_the_inventory_past_the_range_of_a_u64 { let changes = Changes::PastTheRange; to keeps_no_inventory_at_the_last_generation { equal((u64::MAX, false)) } }
                when an_operation_failed { let changes = Changes::Unknown; to keeps_no_inventory_at_the_last_generation { equal((u64::MAX, false)) } }
            }
        }
    }
}

lets_expect! {
    expect(StaticStorageError::Busy.to_string()) as the_message_of_busy {
        to names_the_control_file_of_an_installation {
            equal("another holder has the control file of the static site root that a policy is being installed in".to_owned())
        }
    }

    expect((limits.logical_file_bytes(), limits.namespace_entries())) as static_storage_limits {
        let limits = StaticStorageLimits::new().with_logical_file_bytes(64).with_namespace_entries(8);
        to exposes_the_independent_finite_bounds { equal((Some(64), Some(8))) }
        when no_bounds_are_configured { let limits = StaticStorageLimits::default(); to exposes_unlimited_defaults { equal((None, None)) } }
        when the_bounds_are_zero { let limits = StaticStorageLimits::new().with_logical_file_bytes(0).with_namespace_entries(0); to exposes_zero_capacity { equal((Some(0), Some(0))) } }
        when the_bounds_are_maximal { let limits = StaticStorageLimits::new().with_logical_file_bytes(u64::MAX).with_namespace_entries(u64::MAX); to exposes_the_integer_boundary { equal((Some(u64::MAX), Some(u64::MAX))) } }
    }

    expect(record(limits, damage)) as stored_policy_record {
        let limits = StaticStorageLimits::new().with_logical_file_bytes(64).with_namespace_entries(8);
        let damage = Damage::None;
        to preserves_finite_limits { equal(Ok(limits)) }
        when limits_are_absent {
            let limits = StaticStorageLimits::new();
            to preserves_unlimited_fields { equal(Ok(limits)) }
        }
        when limits_are_zero {
            let limits = StaticStorageLimits::new().with_logical_file_bytes(0).with_namespace_entries(0);
            to preserves_zero_as_a_real_bound { equal(Ok(limits)) }
        }
        when limits_are_maximal {
            let limits = StaticStorageLimits::new().with_logical_file_bytes(u64::MAX).with_namespace_entries(u64::MAX);
            to preserves_the_full_integer_range { equal(Ok(limits)) }
        }
        when the_record_is_partial { let damage = Damage::Partial; to rejects_partial_publication { equal(Err(StaticStorageError::InvalidPolicy)) } }
        when the_version_is_unknown { let damage = Damage::Magic; to rejects_unknown_protocol { equal(Err(StaticStorageError::InvalidPolicy)) } }
        when a_presence_flag_is_invalid { let damage = Damage::Flag; to rejects_noncanonical_flags { equal(Err(StaticStorageError::InvalidPolicy)) } }
        when the_record_has_trailing_bytes { let damage = Damage::Trailing; to rejects_trailing_data { equal(Err(StaticStorageError::InvalidPolicy)) } }
        when an_absent_limit_carries_a_value { let damage = Damage::AbsentValue; to rejects_ambiguous_limits { equal(Err(StaticStorageError::InvalidPolicy)) } }
    }
}

/// The paths of the entries below `dir`, relative to it, sorted.
fn entries_below(dir: &Path) -> Vec<String> {
    fn collect(base: &Path, dir: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(base).unwrap();
            found.push(relative.to_string_lossy().replace('\\', "/"));
            if path.symlink_metadata().unwrap().is_dir() {
                collect(base, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    collect(dir, dir, &mut found);
    found.sort();
    found
}

/// Opens the storage of a policy without limits for the site root `site`,
/// which does not exist yet, in a new temporary directory, with `supported`
/// as the answer to whether the target implements that storage; gives the
/// outcome and [`entries_below`] the temporary directory.
fn opened_on(supported: bool) -> (Result<(), StaticStorageError>, Vec<String>) {
    let parent = TempRoot::new("static_policy_platform");
    let site = parent.join("site");
    let outcome = super::super::policy::installed(&site, StaticStorageLimits::new(), supported)
        .map_err(|error| storage_error(&site, error))
        .map(drop);
    (outcome, entries_below(&parent))
}

lets_expect! {
    expect(opened_on(supported)) as the_storage_of_a_policy {
        let supported = true;

        to is_installed_in_a_new_site_root {
            equal((
                Ok(()),
                vec!["site".to_owned(), "site/.leptos-static-policy.lock".to_owned()],
            ))
        }

        when the_target_does_not_implement_it {
            let supported = false;

            to is_refused_before_an_entry_is_created {
                equal((Err(StaticStorageError::UnsupportedPlatform), Vec::<String>::new()))
            }
        }
    }
}
