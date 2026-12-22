//! The publication of a static page and the read of the page it stored, by
//! what the name of the page and its directories hold before.

use super::*;
use crate::static_routes::outcome_fixture::IoValue;
use crate::tests::support::{self, root::TempRoot};
use lets_expect::*;
use std::io::Read;

fn options(root: &Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_publication")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

fn with_status(status: StatusCode) -> Option<ResponseOptions> {
    let response = ResponseOptions::default();
    response.set_status(status);
    Some(response)
}

/// The filesystem error that a publication failed with; `None` for a
/// failure of another kind.
fn io_error(error: StaticPolicyError) -> Option<IoValue> {
    match error {
        StaticPolicyError::Storage(StaticStorageError::Io(error)) => Some(IoValue::of(&error)),
        _ => None,
    }
}

type Page = Result<(String, Option<StatusCode>), io::ErrorKind>;

/// The body and the stored status of the page in `file` under `root`, as
/// [`read_paired_static_file`] reads them.
fn stored(root: &Path, file: &Path) -> Page {
    let (mut html, parts) = read_page(root, file).map_err(|error| error.kind())?;
    let mut body = String::new();
    html.read_to_string(&mut body)
        .map_err(|error| error.kind())?;
    Ok((body, parts.and_then(|parts| parts.status)))
}

/// The number of entries of `dir` that [`is_stray_entry`] names.
fn stray_entries(dir: &Path) -> Result<usize, io::ErrorKind> {
    let mut count = 0;
    for entry in fs::read_dir(dir).map_err(|error| error.kind())? {
        let entry = entry.map_err(|error| error.kind())?;
        count += usize::from(is_stray_entry(&entry.file_name()));
    }
    Ok(count)
}

/// What the name of the page holds before it is published.
#[derive(Clone, Copy)]
enum Before {
    /// Nothing, in the site root.
    Nothing,
    /// Nothing, and the directories that the page is in do not exist.
    MissingDirectories,
    /// A page published earlier.
    EarlierPage,
    /// A directory.
    Directory,
}

#[derive(Debug)]
struct Publication {
    published: Result<(), Option<IoValue>>,
    stored: Page,
    stray_entries: Result<usize, io::ErrorKind>,
    directory_kept: bool,
    /// The text of the metadata record of the page.
    record: Result<String, io::ErrorKind>,
    /// How many times the publication looked a lock entry of the site root
    /// up by its name.
    root_lock_entries_looked_up: u64,
}

async fn publication(before: Before) -> Publication {
    let root = TempRoot::new("static_publication");
    let options = options(&root);
    let page = match before {
        Before::MissingDirectories => "/nested/new/page",
        _ => "/page",
    };
    let file = static_path(&options, page).expect("the fixture names a stored page");
    match before {
        Before::EarlierPage => publish(
            &options,
            with_status(StatusCode::ACCEPTED),
            page,
            "earlier-body".into(),
        )
        .await
        .expect("the earlier publication"),
        Before::Directory => fs::create_dir(&file).expect("the directory of the fixture"),
        Before::Nothing | Before::MissingDirectories => {}
    }
    let root_dir = cap_std::fs::Dir::open_ambient_dir(&*root, cap_std::ambient_authority())
        .expect("the site root of the fixture");
    let lookups = crate::checkpoint::watch(
        crate::checkpoint::Observed::LockEntryLookedUp,
        crate::checkpoint::Key::Object(
            crate::platform::capability_object(&root_dir.dir_metadata().unwrap())
                .expect("a directory has an object on Unix"),
        ),
    );
    let published = publish(
        &options,
        with_status(StatusCode::CREATED),
        page,
        "new-body".into(),
    )
    .await
    .map_err(io_error);
    let root_lock_entries_looked_up = lookups.passes();
    let dir = file.parent().expect("a page file is in a directory");
    Publication {
        published,
        stored: stored(&root, &file),
        stray_entries: stray_entries(dir),
        directory_kept: file.is_dir(),
        record: fs::read_to_string(
            dir.join(METADATA_DIRECTORY)
                .join(file.file_name().expect("a page file has a name")),
        )
        .map_err(|error| error.kind()),
        root_lock_entries_looked_up,
    }
}

lets_expect! {
    expect(support::runtime::run(move || publication(before))) as the_publication_of_a_static_page {
        let before = Before::Nothing;
        to stores_the_body_with_its_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
        // The second value is the SHA-256 digest of `new-body`.
        to records_the_digest_of_the_body_in_lowercase_hexadecimal {
            have(record) equal(Ok(r#"[1,"5a2caac5c6628a8318d6618025f319733acb9c83e635aad6549ab92df19ba9f8",201,[]]"#.to_owned()))
        }
        to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        to looks_up_no_lock_entry_by_its_name { have(root_lock_entries_looked_up) equal(0_u64) }
        when the_directories_of_the_page_are_missing {
            let before = Before::MissingDirectories;
            to creates_them_inside_the_root_and_stores_the_page { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
        when an_earlier_page_is_stored {
            let before = Before::EarlierPage;
            to replaces_its_body_and_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
            to looks_up_no_lock_entry_by_its_name { have(root_lock_entries_looked_up) equal(0_u64) }
        }
        when a_directory_has_the_name_of_the_page {
            let before = Before::Directory;
            to refuses_the_publication { have(published) be_err }
            to keeps_the_directory { have(directory_kept) be_true }
            to writes_no_metadata_record { have(record) equal(Err(io::ErrorKind::NotFound)) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
    }
}

/// What the name of the page `/page` holds when it is read.
#[derive(Clone, Copy)]
enum OnDisk {
    /// The page, as a publication stored it.
    Published,
    /// Nothing.
    Nothing,
    /// Nothing, and the site root does not exist.
    NoSiteRoot,
    /// A directory.
    Directory,
}

fn read_of(on_disk: OnDisk) -> Page {
    let parent = TempRoot::new("static_read");
    let root = parent.join("site");
    let file = root.join("page.html");
    if !matches!(on_disk, OnDisk::NoSiteRoot) {
        fs::create_dir(&root).expect("the site root of the fixture");
    }
    match on_disk {
        OnDisk::Published => {
            let options = options(&root);
            support::runtime::run(move || async move {
                publish(
                    &options,
                    with_status(StatusCode::CREATED),
                    "/page",
                    "stored-body".into(),
                )
                .await
            })
            .expect("the publication of the page");
        }
        OnDisk::Directory => fs::create_dir(&file).expect("the directory of the fixture"),
        OnDisk::Nothing | OnDisk::NoSiteRoot => {}
    }
    stored(&root, &file)
}

lets_expect! {
    expect(read_of(on_disk)) as the_read_of_a_stored_page {
        let on_disk = OnDisk::Published;
        to returns_the_body_with_its_status { equal(Ok(("stored-body".to_owned(), Some(StatusCode::CREATED)))) }
        when no_page_is_stored {
            let on_disk = OnDisk::Nothing;
            to fails_as_not_found { equal(Err(io::ErrorKind::NotFound)) }
        }
        when the_site_root_is_missing {
            let on_disk = OnDisk::NoSiteRoot;
            to fails_as_not_found { equal(Err(io::ErrorKind::NotFound)) }
        }
        when a_directory_has_the_name_of_the_page {
            let on_disk = OnDisk::Directory;
            to refuses_it_as_not_a_regular_file { equal(Err(io::ErrorKind::InvalidInput)) }
        }
    }
}

#[cfg(all(test, unix))]
mod unix {
    use super::*;

    /// The text of the error of cap-std for a path that leads out of the
    /// directory it is resolved in.
    const LED_OUTSIDE: &str = "a path led outside of the filesystem";

    /// The text of the error of a path whose absolute symlink leads out of the
    /// site root.
    const ESCAPES: &str = "file escapes site_root";

    #[derive(Debug)]
    struct Escape {
        published: Result<(), Option<IoValue>>,
        created_outside: bool,
        read_outside: Page,
    }

    /// A publication of `/escape/new/deep/page` and a read of the page
    /// `/escape/secret`, where `escape` in the site root is a symlink to a
    /// directory outside it that holds `secret.html`.
    async fn through_an_escaping_symlink() -> Escape {
        let parent = TempRoot::new("static_publication_escape");
        let root = parent.join("site");
        let outside = parent.join("outside");
        fs::create_dir(&root).expect("the site root of the fixture");
        fs::create_dir(&outside).expect("the outside directory of the fixture");
        fs::write(outside.join("secret.html"), "SECRET").expect("the outside file of the fixture");
        std::os::unix::fs::symlink(&outside, root.join("escape"))
            .expect("the symlink of the fixture");
        let published = publish(
            &options(&root),
            None,
            "/escape/new/deep/page",
            "new-body".into(),
        )
        .await
        .map_err(io_error);
        Escape {
            published,
            created_outside: outside.join("new").exists(),
            read_outside: stored(&root, &root.join("escape/secret.html")),
        }
    }

    /// Who publishes the page `/page`.
    #[derive(Clone, Copy, Debug)]
    enum Publisher {
        /// The publisher without a policy.
        WithoutAPolicy,
        /// The publisher under the policy of the site root, which the
        /// fixture installs before the site root changes.
        UnderThePolicy,
    }

    /// What becomes of the site root between the moment the fixture holds
    /// the [`SiteRoot`](crate::fs_boundary::SiteRoot) of its path, as a
    /// route that read a file holds it, and the publication.
    #[derive(Clone, Copy, Debug)]
    enum Since {
        /// The directory stays.
        Nothing,
        /// The directory is renamed to another path, and an empty directory
        /// is made at the path.
        Replaced,
        /// The directory is removed.
        Removed,
        /// The path is a symlink to the directory, which is re-pointed to
        /// an empty directory.
        Repointed,
    }

    /// What is at the path of a site root.
    #[derive(Debug, PartialEq)]
    enum PathEntry {
        /// No entry.
        Nothing,
        /// A directory.
        ADirectory(PathDirectory),
        /// A symlink to a directory.
        ASymlinkToADirectory(PathDirectory),
        /// Any other entry.
        AnotherEntry,
    }

    /// The directory at the path of a site root.
    #[derive(Debug, PartialEq)]
    enum PathDirectory {
        /// The directory that was at the path when the fixture took the
        /// site root.
        TheFirst,
        /// Another directory, and the sorted relative paths of the entries
        /// below it, found without following a symlink.
        Another { below: Vec<String> },
    }

    /// What is at `path`, whose own entry is read without following a
    /// symlink; `first` is where the directory that was at `path` when the
    /// fixture took the site root is now.
    fn entry_at(path: &Path, first: &Path) -> PathEntry {
        let object = |at: &Path| {
            fs::metadata(at)
                .ok()
                .and_then(|metadata| crate::platform::object(&metadata))
        };
        let directory = || match object(first) {
            Some(first) if object(path) == Some(first) => PathDirectory::TheFirst,
            _ => {
                let mut below = Vec::new();
                entries_below(path, Path::new(""), &mut below);
                below.sort();
                PathDirectory::Another { below }
            }
        };
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => PathEntry::Nothing,
            Err(error) => panic!("the status of the entry at the path: {error}"),
            Ok(metadata) if metadata.is_dir() => PathEntry::ADirectory(directory()),
            Ok(metadata) if metadata.file_type().is_symlink() && path.is_dir() => {
                PathEntry::ASymlinkToADirectory(directory())
            }
            Ok(_) => PathEntry::AnotherEntry,
        }
    }

    /// Adds to `below` the paths of the entries below the directory `dir`,
    /// each after `prefix`, and descends into the directories among them.
    fn entries_below(dir: &Path, prefix: &Path, below: &mut Vec<String>) {
        for entry in fs::read_dir(dir).expect("the directory lists") {
            let entry = entry.expect("an entry of the directory");
            let relative = prefix.join(entry.file_name());
            below.push(relative.to_str().expect("the name is UTF-8").to_owned());
            if entry.file_type().expect("the type of the entry").is_dir() {
                entries_below(&entry.path(), &relative, below);
            }
        }
    }

    /// Where the publication of `/page` put the page, or the installation
    /// of a policy its control file: the entry of the row.
    #[derive(Debug, PartialEq)]
    struct Landing {
        /// The outcome of the publication or of the installation.
        published: Result<(), Option<IoValue>>,
        /// The directory that was at the path when the fixture took the
        /// site root holds the entry.
        in_the_first_directory: bool,
        /// The entry is at the path of the site root.
        at_the_path: bool,
        /// What is at the path of the site root afterwards.
        the_path: PathEntry,
    }

    /// The site root `site` in `parent` for `since`, and the directory that
    /// is at its path.
    fn site_root(parent: &Path, since: Since) -> (PathBuf, PathBuf) {
        let site = parent.join("site");
        let first = match since {
            Since::Repointed => {
                let first = parent.join("first");
                fs::create_dir(&first).expect("the first directory");
                std::os::unix::fs::symlink(&first, &site).expect("the root symlink");
                first
            }
            _ => {
                fs::create_dir(&site).expect("the site root");
                site.clone()
            }
        };
        (site, first)
    }

    /// Makes of the site root `site` in `parent`, whose directory is
    /// `first`, what `since` says; the path of that directory after it.
    fn change(parent: &Path, site: &Path, first: PathBuf, since: Since) -> PathBuf {
        match since {
            Since::Nothing => first,
            Since::Replaced => {
                let moved = parent.join("moved");
                fs::rename(site, &moved).expect("the site root moves");
                fs::create_dir(site).expect("a directory at the path");
                moved
            }
            Since::Removed => {
                fs::remove_dir_all(site).expect("the site root is removed");
                first
            }
            Since::Repointed => {
                let second = parent.join("second");
                fs::create_dir(&second).expect("the second directory");
                fs::remove_file(site).expect("the root symlink is removed");
                std::os::unix::fs::symlink(&second, site).expect("the root symlink");
                first
            }
        }
    }

    async fn publication_into(publisher: Publisher, since: Since) -> Landing {
        let parent = TempRoot::new("static_publication_root");
        let (site, first) = site_root(&parent, since);
        let held = crate::fs_boundary::SiteRoot::existing(&site).expect("the site root resolves");
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                    .await
                    .expect("the policy installs"),
            ),
        };
        let first = change(&parent, &site, first, since);
        let published = write_at_site_root(
            &options(&site),
            None,
            "/page".into(),
            "PAGE".into(),
            policy,
            None,
        )
        .await
        .map_err(io_error);
        drop(held);
        Landing {
            published,
            in_the_first_directory: first.join("page.html").is_file(),
            at_the_path: site.join("page.html").is_file(),
            the_path: entry_at(&site, &first),
        }
    }

    /// The installation of a policy for the site root after it changed as
    /// `since` says, and where its control file is.
    async fn installation_into(since: Since) -> Landing {
        const CONTROL: &str = ".leptos-static-policy.lock";
        let parent = TempRoot::new("static_installation_root");
        let (site, first) = site_root(&parent, since);
        let held = crate::fs_boundary::SiteRoot::existing(&site).expect("the site root resolves");
        let first = change(&parent, &site, first, since);
        let installed =
            StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .map(drop)
                .map_err(io_error);
        drop(held);
        Landing {
            published: installed,
            in_the_first_directory: first.join(CONTROL).is_file(),
            at_the_path: site.join(CONTROL).is_file(),
            the_path: entry_at(&site, &first),
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || publication_into(publisher, since))) as the_publication_root {
            let since = Since::Nothing;
            when the_publisher_has_no_policy {
                let publisher = Publisher::WithoutAPolicy;
                to publishes_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true, the_path: PathEntry::ADirectory(PathDirectory::TheFirst) }) }
                when the_directory_is_replaced {
                    let since = Since::Replaced;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec![] }) }) }
                }
                when the_directory_is_removed {
                    let since = Since::Removed;
                    to fails_without_making_a_directory_at_the_path { equal(Landing { published: Err(Some(IoValue::os(rustix::io::Errno::NOENT))), in_the_first_directory: false, at_the_path: false, the_path: PathEntry::Nothing }) }
                }
                when the_root_symlink_is_repointed {
                    let since = Since::Repointed;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec![] }) }) }
                }
            }
            when the_publisher_is_under_the_policy {
                let publisher = Publisher::UnderThePolicy;
                to publishes_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true, the_path: PathEntry::ADirectory(PathDirectory::TheFirst) }) }
                when the_directory_is_replaced {
                    let since = Since::Replaced;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec![] }) }) }
                }
                when the_directory_is_removed {
                    let since = Since::Removed;
                    to fails_without_making_a_directory_at_the_path { equal(Landing { published: Err(Some(IoValue::os(rustix::io::Errno::NOENT))), in_the_first_directory: false, at_the_path: false, the_path: PathEntry::Nothing }) }
                }
                when the_root_symlink_is_repointed {
                    let since = Since::Repointed;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec![] }) }) }
                }
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || installation_into(since))) as the_installation_root {
            let since = Since::Nothing;
            to installs_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true, the_path: PathEntry::ADirectory(PathDirectory::TheFirst) }) }
            when the_directory_is_replaced {
                let since = Since::Replaced;
                to installs_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec![] }) }) }
            }
            when the_directory_is_removed {
                let since = Since::Removed;
                to fails_and_installs_nothing_at_the_path { equal(Landing { published: Err(Some(IoValue::os(rustix::io::Errno::NOENT))), in_the_first_directory: false, at_the_path: false, the_path: PathEntry::Nothing }) }
            }
            when the_root_symlink_is_repointed {
                let since = Since::Repointed;
                to installs_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false, the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec![] }) }) }
            }
        }
    }

    /// What the symlink `alias` of the directory made at the path of the
    /// site root names, when [`Through`] makes one there.
    #[derive(Clone, Copy, Debug)]
    enum Relinked {
        /// The directory `a` under the path of the site root, as the symlink
        /// of the first directory does.
        TheSame,
        /// The directory `b` under the path of the site root.
        AnotherDirectory,
        /// Nothing: the directory has no `alias`.
        Nothing,
        /// The directory `outside` beside the site root.
        OutOfTheRoot,
    }

    /// What becomes of the site root between the moment the fixture holds
    /// the [`SiteRoot`](crate::fs_boundary::SiteRoot) of its path, as a
    /// route that read a file holds it, and the publication.
    #[derive(Clone, Copy, Debug)]
    enum Through {
        /// The directory stays.
        Nothing,
        /// The directory is renamed to another path, and a directory with
        /// the directories `a` and `b` and the `alias` that [`Relinked`]
        /// says is made at the path.
        Replaced(Relinked),
        /// The directory is renamed to another path, and nothing is at the
        /// path.
        MovedAway,
        /// The directory is removed.
        Removed,
        /// The path is a symlink to the directory, which is re-pointed to a
        /// directory with the directories `a` and `b` and the `alias` that
        /// [`Relinked`] says.
        Repointed(Relinked),
    }

    /// Where the publication of `/alias/page` put `page.html`.
    #[derive(Debug, PartialEq)]
    struct Written {
        published: Result<(), Option<IoValue>>,
        /// In `a` of the directory that was at the path of the site root
        /// when the fixture took the root.
        in_the_target: bool,
        /// In `b` of that directory, in `a` or `b` of the directory at the
        /// path after the change, or in `outside`.
        elsewhere: bool,
        /// What is at the path of the site root afterwards.
        the_path: PathEntry,
    }

    /// Makes in `dir` the directories `a` and `b` and `alias`, a symlink to
    /// what `relinked` says, unless it is `None`; `site` is the path of the
    /// site root, and `outside` the directory beside it.
    fn plant_alias(dir: &Path, site: &Path, outside: &Path, relinked: Option<Relinked>) {
        fs::create_dir(dir.join("a")).expect("a directory of the site");
        fs::create_dir(dir.join("b")).expect("a directory of the site");
        let target = match relinked {
            None | Some(Relinked::Nothing) => return,
            Some(Relinked::TheSame) => site.join("a"),
            Some(Relinked::AnotherDirectory) => site.join("b"),
            Some(Relinked::OutOfTheRoot) => outside.to_path_buf(),
        };
        std::os::unix::fs::symlink(target, dir.join("alias")).expect("the symlink of the site");
    }

    /// The publication of `/alias/page` by `publisher` into the site root
    /// whose `alias` is a symlink to the absolute path of `a` under the path
    /// of the root, after the path became what `through` says.
    async fn publication_through_a_link(publisher: Publisher, through: Through) -> Written {
        let parent = TempRoot::new("static_publication_link");
        let outside = parent.join("outside");
        fs::create_dir(&outside).expect("the directory beside the site root");
        let since = match through {
            Through::Repointed(_) => Since::Repointed,
            _ => Since::Nothing,
        };
        let (site, first) = site_root(&parent, since);
        plant_alias(&first, &site, &outside, Some(Relinked::TheSame));
        let held = crate::fs_boundary::SiteRoot::existing(&site).expect("the site root resolves");
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                    .await
                    .expect("the policy installs"),
            ),
        };
        let mut first = first;
        let mut after = None;
        match through {
            Through::Nothing => {}
            Through::Replaced(relinked) => {
                let moved = parent.join("moved");
                fs::rename(&site, &moved).expect("the site root moves");
                fs::create_dir(&site).expect("a directory at the path");
                plant_alias(&site, &site, &outside, Some(relinked));
                first = moved;
                after = Some(site.clone());
            }
            Through::MovedAway => {
                let moved = parent.join("moved");
                fs::rename(&site, &moved).expect("the site root moves");
                first = moved;
            }
            Through::Removed => fs::remove_dir_all(&site).expect("the site root is removed"),
            Through::Repointed(relinked) => {
                let second = parent.join("second");
                fs::create_dir(&second).expect("the second directory");
                plant_alias(&second, &site, &outside, Some(relinked));
                fs::remove_file(&site).expect("the root symlink is removed");
                std::os::unix::fs::symlink(&second, &site).expect("the root symlink");
                after = Some(second);
            }
        }
        let published = write_at_site_root(
            &options(&site),
            None,
            "/alias/page".into(),
            "PAGE".into(),
            policy,
            None,
        )
        .await
        .map_err(io_error);
        drop(held);
        let mut elsewhere = vec![first.join("b/page.html"), outside.join("page.html")];
        if let Some(after) = after {
            elsewhere.push(after.join("a/page.html"));
            elsewhere.push(after.join("b/page.html"));
        }
        Written {
            published,
            in_the_target: first.join("a/page.html").is_file(),
            elsewhere: elsewhere.iter().any(|path| path.is_file()),
            the_path: entry_at(&site, &first),
        }
    }

    fn into_the_target() -> Written {
        Written {
            published: Ok(()),
            in_the_target: true,
            elsewhere: false,
            the_path: PathEntry::ADirectory(PathDirectory::TheFirst),
        }
    }

    fn removed() -> Written {
        Written {
            published: Err(Some(IoValue::os(rustix::io::Errno::NOENT))),
            in_the_target: false,
            elsewhere: false,
            the_path: PathEntry::Nothing,
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || publication_through_a_link(publisher, through))) as a_page_published_through_an_absolute_symlink_to_a_directory_of_the_kept_root {
            let through = Through::Nothing;
            when the_publisher_has_no_policy {
                let publisher = Publisher::WithoutAPolicy;
                to publishes_into_the_target { equal(into_the_target()) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let through = Through::Replaced(Relinked::TheSame); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let through = Through::Replaced(Relinked::AnotherDirectory); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let through = Through::Replaced(Relinked::Nothing); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let through = Through::Replaced(Relinked::OutOfTheRoot); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_moved_away { let through = Through::MovedAway; to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::Nothing, ..into_the_target() }) } }
                when the_directory_is_removed { let through = Through::Removed; to fails_and_publishes_nothing { equal(removed()) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let through = Through::Repointed(Relinked::TheSame); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let through = Through::Repointed(Relinked::AnotherDirectory); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let through = Through::Repointed(Relinked::Nothing); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let through = Through::Repointed(Relinked::OutOfTheRoot); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
            }
            when the_publisher_is_under_the_policy {
                let publisher = Publisher::UnderThePolicy;
                to publishes_into_the_target { equal(into_the_target()) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let through = Through::Replaced(Relinked::TheSame); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let through = Through::Replaced(Relinked::AnotherDirectory); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let through = Through::Replaced(Relinked::Nothing); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let through = Through::Replaced(Relinked::OutOfTheRoot); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_directory_is_moved_away { let through = Through::MovedAway; to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::Nothing, ..into_the_target() }) } }
                when the_directory_is_removed { let through = Through::Removed; to fails_and_publishes_nothing { equal(removed()) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let through = Through::Repointed(Relinked::TheSame); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let through = Through::Repointed(Relinked::AnotherDirectory); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let through = Through::Repointed(Relinked::Nothing); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "b".into()] }), ..into_the_target() }) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let through = Through::Repointed(Relinked::OutOfTheRoot); to publishes_into_the_kept_target { equal(Written { the_path: PathEntry::ASymlinkToADirectory(PathDirectory::Another { below: vec!["a".into(), "alias".into(), "b".into()] }), ..into_the_target() }) } }
            }
        }
    }

    /// What `c` in the site root is, the directory of the page `/c/page`.
    #[derive(Clone, Copy, Debug)]
    enum Component {
        /// A directory.
        Directory,
        /// Nothing.
        Missing,
        /// The symlink `folder`, to the directory `folder` of the site root.
        RelativeLinkInTheRoot,
        /// A symlink to the absolute path of the directory `folder` of the
        /// site root.
        AbsoluteLinkInTheRoot,
        /// The symlink `../outside`, to a directory outside the site root.
        RelativeLinkOutOfTheRoot,
        /// A symlink to the absolute path of a directory outside the site
        /// root.
        AbsoluteLinkOutOfTheRoot,
        /// A symlink to the path of the site root.
        AbsoluteLinkToTheRoot,
        /// The symlink `../site/folder`, which leaves the site root and comes
        /// back to the directory `folder` of the site root.
        RelativeLinkOutOfTheRootAndBack,
        /// The symlink `file/../folder`, through the regular file `file` of
        /// the site root.
        RelativeLinkThroughAFile,
        /// A symlink to the path of the site root followed by
        /// `/file/../folder`, through the regular file `file` of the site
        /// root.
        AbsoluteLinkThroughAFile,
    }

    /// Where the page is below `c`.
    #[derive(Clone, Copy, Debug)]
    enum Below {
        /// In `c`: the page `/c/page`.
        InIt,
        /// In `new` in `c`, which does not exist: the page `/c/new/page`.
        InAMissingDirectory,
    }

    /// What the publication of the page below `c` gave.
    #[derive(Debug, PartialEq)]
    struct Placement {
        published: Result<(), Option<IoValue>>,
        /// `page.html` is in the directory that the path of the page names,
        /// with `c` followed to its target.
        at_the_target: bool,
        /// The number of entries of the directory outside the site root.
        outside: Result<usize, io::ErrorKind>,
    }

    async fn placement(publisher: Publisher, component: Component, below: Below) -> Placement {
        let parent = TempRoot::new("static_publication_component");
        let site = parent.join("site");
        let outside = parent.join("outside");
        fs::create_dir_all(site.join("folder")).expect("the site root");
        fs::create_dir(&outside).expect("the directory outside the site root");
        let c = site.join("c");
        let target = match component {
            Component::Directory => {
                fs::create_dir(&c).expect("the directory of the page");
                c.clone()
            }
            Component::Missing => c.clone(),
            Component::RelativeLinkInTheRoot => {
                std::os::unix::fs::symlink("folder", &c).expect("the symlink of the page");
                site.join("folder")
            }
            Component::AbsoluteLinkInTheRoot => {
                std::os::unix::fs::symlink(site.join("folder"), &c)
                    .expect("the symlink of the page");
                site.join("folder")
            }
            Component::RelativeLinkOutOfTheRoot => {
                std::os::unix::fs::symlink("../outside", &c).expect("the symlink of the page");
                outside.clone()
            }
            Component::AbsoluteLinkOutOfTheRoot => {
                std::os::unix::fs::symlink(&outside, &c).expect("the symlink of the page");
                outside.clone()
            }
            Component::AbsoluteLinkToTheRoot => {
                std::os::unix::fs::symlink(&site, &c).expect("the symlink of the page");
                site.clone()
            }
            Component::RelativeLinkOutOfTheRootAndBack => {
                std::os::unix::fs::symlink("../site/folder", &c).expect("the symlink of the page");
                site.join("folder")
            }
            Component::RelativeLinkThroughAFile => {
                fs::write(site.join("file"), "FILE").expect("a file of the site");
                std::os::unix::fs::symlink("file/../folder", &c).expect("the symlink of the page");
                site.join("folder")
            }
            Component::AbsoluteLinkThroughAFile => {
                fs::write(site.join("file"), "FILE").expect("a file of the site");
                let mut link = site.clone().into_os_string();
                link.push("/file/../folder");
                std::os::unix::fs::symlink(link, &c).expect("the symlink of the page");
                site.join("folder")
            }
        };
        let (route, file) = match below {
            Below::InIt => ("/c/page", target.join("page.html")),
            Below::InAMissingDirectory => ("/c/new/page", target.join("new/page.html")),
        };
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                    .await
                    .expect("the policy installs"),
            ),
        };
        let published = write_at_site_root(
            &options(&site),
            None,
            route.into(),
            "PAGE".into(),
            policy,
            None,
        )
        .await
        .map_err(io_error);
        Placement {
            published,
            at_the_target: file.is_file(),
            outside: fs::read_dir(&outside)
                .map(Iterator::count)
                .map_err(|error| error.kind()),
        }
    }

    fn at_the_target() -> Placement {
        Placement {
            published: Ok(()),
            at_the_target: true,
            outside: Ok(0),
        }
    }

    /// The publication refused with the error of `text` that says that the
    /// path leaves the root.
    fn denied(text: &str) -> Placement {
        Placement {
            published: Err(Some(IoValue::Made(
                io::ErrorKind::PermissionDenied,
                text.to_owned(),
            ))),
            at_the_target: false,
            outside: Ok(0),
        }
    }

    fn not_a_directory() -> Placement {
        Placement {
            published: Err(Some(IoValue::os(rustix::io::Errno::NOTDIR))),
            at_the_target: false,
            outside: Ok(0),
        }
    }
    lets_expect! {
        expect(support::runtime::run(move || placement(publisher, component, below))) as the_directory_of_a_published_page {
            let below = Below::InIt;
            when the_publisher_has_no_policy {
                let publisher = Publisher::WithoutAPolicy;
                when it_is_a_directory {
                    let component = Component::Directory;
                    to publishes_into_it { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_missing {
                    let component = Component::Missing;
                    to makes_it_and_publishes_into_it { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_both_and_publishes_into_them { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_to_a_directory_of_the_root {
                    let component = Component::RelativeLinkInTheRoot;
                    to publishes_into_the_target { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_target_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_an_absolute_symlink_to_a_directory_of_the_root {
                    let component = Component::AbsoluteLinkInTheRoot;
                    to publishes_into_the_target { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_target_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_out_of_the_root {
                    let component = Component::RelativeLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied(LED_OUTSIDE)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied(LED_OUTSIDE)) } }
                }
                when it_is_an_absolute_symlink_out_of_the_root {
                    let component = Component::AbsoluteLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied(ESCAPES)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied(ESCAPES)) } }
                }
                when it_is_an_absolute_symlink_to_the_root {
                    let component = Component::AbsoluteLinkToTheRoot;
                    to publishes_into_the_root { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_root_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_out_of_the_root_and_back {
                    let component = Component::RelativeLinkOutOfTheRootAndBack;
                    to refuses_as_denied_and_writes_nothing { equal(denied(LED_OUTSIDE)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing { equal(denied(LED_OUTSIDE)) } }
                }
                when it_is_a_relative_symlink_through_a_regular_file {
                    let component = Component::RelativeLinkThroughAFile;
                    to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) } }
                }
                when it_is_an_absolute_symlink_through_a_regular_file {
                    let component = Component::AbsoluteLinkThroughAFile;
                    to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) } }
                }
            }
            when the_publisher_is_under_the_policy {
                let publisher = Publisher::UnderThePolicy;
                when it_is_a_directory {
                    let component = Component::Directory;
                    to publishes_into_it { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_missing {
                    let component = Component::Missing;
                    to makes_it_and_publishes_into_it { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_both_and_publishes_into_them { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_to_a_directory_of_the_root {
                    let component = Component::RelativeLinkInTheRoot;
                    to publishes_into_the_target { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_target_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_an_absolute_symlink_to_a_directory_of_the_root {
                    let component = Component::AbsoluteLinkInTheRoot;
                    to publishes_into_the_target { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_target_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_out_of_the_root {
                    let component = Component::RelativeLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied(LED_OUTSIDE)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied(LED_OUTSIDE)) } }
                }
                when it_is_an_absolute_symlink_out_of_the_root {
                    let component = Component::AbsoluteLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied(ESCAPES)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied(ESCAPES)) } }
                }
                when it_is_an_absolute_symlink_to_the_root {
                    let component = Component::AbsoluteLinkToTheRoot;
                    to publishes_into_the_root { equal(at_the_target()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to makes_that_directory_in_the_root_and_publishes_into_it { equal(at_the_target()) } }
                }
                when it_is_a_relative_symlink_out_of_the_root_and_back {
                    let component = Component::RelativeLinkOutOfTheRootAndBack;
                    to refuses_as_denied_and_writes_nothing { equal(denied(LED_OUTSIDE)) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing { equal(denied(LED_OUTSIDE)) } }
                }
                when it_is_a_relative_symlink_through_a_regular_file {
                    let component = Component::RelativeLinkThroughAFile;
                    to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) } }
                }
                when it_is_an_absolute_symlink_through_a_regular_file {
                    let component = Component::AbsoluteLinkThroughAFile;
                    to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to fails_as_not_a_directory_without_publishing_into_folder { equal(not_a_directory()) } }
                }
            }
        }
    }

    /// How the path of the page reaches the directory `a/x/d` of the site
    /// root, which holds the page.
    #[derive(Clone, Copy, Debug)]
    enum Reach {
        /// Through the directories it names: the page `/a/x/d/page`.
        Directories,
        /// Through the symlink `a/b/l` to `../x/d`: the page `/a/b/l/page`.
        RelativeLink,
        /// Through the symlink `a/b/l` to the absolute path of `a/x/d`: the
        /// page `/a/b/l/page`.
        AbsoluteLink,
    }

    /// The directory of the site root that a policy is installed in.
    #[derive(Clone, Copy, Debug)]
    enum Managed {
        /// None.
        Nothing,
        /// `a/x/d`.
        D,
        /// `a/x`.
        X,
        /// `a`.
        A,
        /// `a/b`.
        B,
        /// `s`, beside `a`.
        S,
    }

    /// What a publication without a policy of the page in `a/x/d` gave.
    #[derive(Debug, PartialEq)]
    struct Admission {
        /// `Err(None)` for a failure other than one of the storage.
        published: Result<(), Option<StaticStorageError>>,
        /// `page.html` is in `a/x/d`, or in `a/x/d/new` for a page below it.
        at_the_target: bool,
        /// `a/x/d/new` exists.
        made_new: bool,
    }

    async fn admission(managed: Managed, reach: Reach, below: Below) -> Admission {
        let site = TempRoot::new("static_publication_managed_ancestry");
        let d = site.join("a/x/d");
        fs::create_dir_all(&d).expect("the directory of the page");
        fs::create_dir_all(site.join("a/b")).expect("the directory of the link");
        fs::create_dir(site.join("s")).expect("the directory beside");
        let link = match reach {
            Reach::Directories => "a/x/d",
            Reach::RelativeLink => {
                std::os::unix::fs::symlink("../x/d", site.join("a/b/l")).expect("the symlink");
                "a/b/l"
            }
            Reach::AbsoluteLink => {
                std::os::unix::fs::symlink(&d, site.join("a/b/l")).expect("the symlink");
                "a/b/l"
            }
        };
        let (route, file) = match below {
            Below::InIt => (format!("/{link}/page"), d.join("page.html")),
            Below::InAMissingDirectory => (format!("/{link}/new/page"), d.join("new/page.html")),
        };
        let managed = match managed {
            Managed::Nothing => None,
            Managed::D => Some(d.clone()),
            Managed::X => Some(site.join("a/x")),
            Managed::A => Some(site.join("a")),
            Managed::B => Some(site.join("a/b")),
            Managed::S => Some(site.join("s")),
        };
        let mut policy = None;
        if let Some(managed) = managed {
            policy = Some(
                StaticRoutePolicy::open(
                    &managed,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .expect("the policy installs"),
            );
        }
        let published = write_at_site_root(
            &options(&site),
            None,
            route.as_str().into(),
            "PAGE".into(),
            None,
            None,
        )
        .await
        .map_err(|error| match error {
            StaticPolicyError::Storage(error) => Some(error),
            _ => None,
        });
        drop(policy);
        Admission {
            published,
            at_the_target: file.is_file(),
            made_new: d.join("new").exists(),
        }
    }

    fn published_in_it() -> Admission {
        Admission {
            published: Ok(()),
            at_the_target: true,
            made_new: false,
        }
    }

    fn published_below_it() -> Admission {
        Admission {
            published: Ok(()),
            at_the_target: true,
            made_new: true,
        }
    }

    fn refused() -> Admission {
        Admission {
            published: Err(Some(StaticStorageError::BindingRequired)),
            at_the_target: false,
            made_new: false,
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || admission(managed, reach, below))) as a_page_published_without_a_policy_into_the_directory_d {
            let below = Below::InIt;
            when its_path_names_the_directories_down_to_d {
                let reach = Reach::Directories;
                when no_directory_has_a_policy { let managed = Managed::Nothing; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when d_has_a_policy { let managed = Managed::D; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_directory_that_holds_d_has_a_policy { let managed = Managed::X; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_outermost_directory_of_its_path_has_a_policy { let managed = Managed::A; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when a_directory_beside_its_path_inside_its_outermost_directory_has_a_policy { let managed = Managed::B; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when a_directory_beside_its_outermost_directory_has_a_policy { let managed = Managed::S; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
            }
            when its_path_reaches_d_through_a_relative_symlink {
                let reach = Reach::RelativeLink;
                when no_directory_has_a_policy { let managed = Managed::Nothing; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when d_has_a_policy { let managed = Managed::D; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_directory_that_holds_d_and_that_its_path_does_not_name_has_a_policy { let managed = Managed::X; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_outermost_directory_of_its_path_has_a_policy { let managed = Managed::A; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_directory_of_the_symlink_has_a_policy { let managed = Managed::B; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when a_directory_beside_its_outermost_directory_has_a_policy { let managed = Managed::S; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
            }
            when its_path_reaches_d_through_an_absolute_symlink {
                let reach = Reach::AbsoluteLink;
                when no_directory_has_a_policy { let managed = Managed::Nothing; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when d_has_a_policy { let managed = Managed::D; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_directory_that_holds_d_and_that_its_path_does_not_name_has_a_policy { let managed = Managed::X; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_outermost_directory_of_its_path_has_a_policy { let managed = Managed::A; to is_refused_for_want_of_the_policy { equal(refused()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to is_refused_and_makes_no_directory { equal(refused()) } } }
                when the_directory_of_the_symlink_has_a_policy { let managed = Managed::B; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
                when a_directory_beside_its_outermost_directory_has_a_policy { let managed = Managed::S; to publishes_into_d { equal(published_in_it()) } when the_page_is_in_a_missing_directory_below_d { let below = Below::InAMissingDirectory; to makes_it_and_publishes_into_it { equal(published_below_it()) } } }
            }
        }
    }

    /// The directory of the page of a publication without a policy.
    #[derive(Clone, Copy, Debug)]
    enum PageDirectory {
        /// The site root, for `/page`.
        SiteRoot,
        /// `folder`, which exists, for `/folder/page`.
        Existing,
        /// `folder`, which does not exist, for `/folder/page`.
        Missing,
    }

    /// How many times a publication without a policy of the page that
    /// `page` names looks for the control file in the directory above the
    /// site root by its path.
    async fn probes_above_the_root(page: PageDirectory) -> u64 {
        let parent = TempRoot::new("static_publication_ancestor");
        let site = parent.join("site");
        fs::create_dir(&site).expect("the site root");
        let route = match page {
            PageDirectory::SiteRoot => "/page",
            PageDirectory::Existing => {
                fs::create_dir(site.join("folder")).expect("the directory of the page");
                "/folder/page"
            }
            PageDirectory::Missing => "/folder/page",
        };
        let above = parent
            .canonicalize()
            .expect("the directory above the root resolves");
        let probes = crate::checkpoint::watch(
            crate::checkpoint::Observed::ControlProbedByPath,
            crate::checkpoint::Key::path(&above),
        );
        publish(&options(&site), None, route, "PAGE".into())
            .await
            .expect("the page is published");
        probes.passes()
    }

    lets_expect! {
        expect(support::runtime::run(move || probes_above_the_root(page))) as a_publication_without_a_policy {
            when its_page_is_in_the_site_root {
                let page = PageDirectory::SiteRoot;
                to looks_for_the_control_file_above_the_root_once { equal(1) }
            }
            when its_page_is_in_an_existing_directory {
                let page = PageDirectory::Existing;
                to looks_for_the_control_file_above_the_root_once { equal(1) }
            }
            when its_page_is_in_a_missing_directory {
                let page = PageDirectory::Missing;
                to looks_for_the_control_file_above_the_root_once { equal(1) }
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(through_an_escaping_symlink)) as a_page_behind_a_symlink_that_leaves_the_root {
            to refuses_the_publication_as_denied { have(published) equal(Err(Some(IoValue::Made(io::ErrorKind::PermissionDenied, ESCAPES.to_owned())))) }
            to creates_no_directory_outside_the_root { have(created_outside) be_false }
            to refuses_the_read_as_denied { have(read_outside) equal(Err(io::ErrorKind::PermissionDenied)) }
        }
    }
}

/// The steps of a publication: what each leaves when it ends the
/// publication, the names that are looked up before the publication changes
/// the site root, and two publishers of one page.
#[cfg(all(test, unix))]
mod steps {
    use super::*;
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, Observed, arm_blocking, watch};
    use crate::static_routes::PublicationStep as Step;
    use crate::static_routes::publication_fixture::settled_read_moment;
    use crate::tests::support::gate::gate;
    use std::io::Read as _;

    /// How a publication ended.
    #[derive(Debug, PartialEq)]
    enum Outcome {
        /// It returned `Ok`.
        Published,
        /// It returned this I/O error.
        Failed(IoValue),
        /// Its blocking task panicked.
        Incomplete,
    }

    fn outcome(result: Result<(), StaticPolicyError>) -> Outcome {
        match result {
            Ok(()) => Outcome::Published,
            Err(StaticPolicyError::Storage(StaticStorageError::Io(error))) => {
                Outcome::Failed(IoValue::of(&error))
            }
            Err(StaticPolicyError::Blocking {
                step: "static page publication",
            }) => Outcome::Incomplete,
            Err(error) => panic!("the publication failed with {error}"),
        }
    }

    /// What a read of a page finds, as [`read_paired_static_file`] reads it.
    #[derive(Debug, PartialEq)]
    enum Read {
        /// The pair, with its body and its stored status.
        Pair(String, Option<StatusCode>),
        /// [`Unread::Absent`].
        Absent,
        /// [`Unread::Damaged`].
        Damaged,
        /// [`Unread::Failed`].
        Failed,
    }

    fn read(root: &Path, page: &str) -> Read {
        let site = crate::fs_boundary::SiteRoot::existing(root).expect("the site root resolves");
        let artifact = ArtifactPath::parse(page).expect("the fixture names a page");
        match read_paired_static_file(site.directory(), artifact.file(), settled_read_moment()) {
            Ok((mut html, parts)) => {
                let mut body = String::new();
                html.read_to_string(&mut body).expect("the page reads");
                Read::Pair(body, parts.and_then(|parts| parts.status))
            }
            Err(Unread::Absent(_)) => Read::Absent,
            Err(Unread::Damaged(_)) => Read::Damaged,
            Err(Unread::Failed(_)) => Read::Failed,
        }
    }

    fn pair(body: &str, status: StatusCode) -> Read {
        Read::Pair(body.to_owned(), Some(status))
    }

    /// What the site root holds of the page `/page` before it is published.
    #[derive(Clone, Copy, Debug)]
    enum Holds {
        /// Nothing.
        Nothing,
        /// The pair of an earlier publication: `earlier-body` with `202`.
        AnEarlierPair,
        /// Only a file under the staging name of the HTML of the page.
        AStagedFile,
        /// A directory at the name of the page, and no metadata directory.
        ADirectoryAtThePage,
        /// A directory at the name of the page, beside the pair of the page
        /// `/other`, whose publication made the metadata directory.
        ADirectoryAtThePageBesideAnotherPair,
        /// An empty directory at the name of the metadata record of the
        /// page, in the metadata directory that the publication of the page
        /// `/other` made.
        AnEmptyDirectoryAtTheRecord,
    }

    /// How a step of the publication ends.
    #[derive(Clone, Copy, Debug)]
    enum Ends {
        /// With an I/O error of the kind `Other`.
        WithAnError,
        /// With a panic.
        WithAPanic,
    }

    /// What a publication that one of its steps ended left, and what the
    /// next publication of the page did after it.
    #[derive(Debug, PartialEq)]
    struct Interrupted {
        outcome: Outcome,
        read: Read,
        /// Hidden entries beside the page other than lock files and the
        /// metadata directory, such as staged files.
        staged: Result<usize, io::ErrorKind>,
        /// A directory is at the name of the metadata record of the page.
        record_directory: bool,
        /// The publication generations that the publication moved; `0`
        /// without a policy.
        generations: u64,
        /// The reports that the directory of the page was not synced.
        unsynced: u64,
        /// The outcome of the next publication, its read and the staged
        /// files after it.
        next: (Outcome, Read, Result<usize, io::ErrorKind>),
    }

    /// In a fresh site root that holds what `holds` says, the publication
    /// by `publisher` of `/page` as `new-body` with `201`, whose `step`
    /// ends as `ends` says, and after it the publication by `publisher` of
    /// `next-body` with `201`, which no step ends.
    async fn interrupted(
        publisher: Publisher,
        step: Step,
        ends: Ends,
        holds: Holds,
    ) -> Interrupted {
        let root = TempRoot::new("static_publication_steps");
        let options = options(&root);
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(
                    &*root,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .expect("the policy installs"),
            ),
        };
        let file = static_path(&options, "/page").expect("the fixture names a page");
        let record = root.join(metadata_name(Path::new("page.html")));
        let publication = |page: &'static str, body: &'static str, status| {
            write_at_site_root(
                &options,
                with_status(status),
                page.into(),
                body.into(),
                policy.clone(),
                None,
            )
        };
        match holds {
            Holds::Nothing => {}
            Holds::AnEarlierPair => publication("/page", "earlier-body", StatusCode::ACCEPTED)
                .await
                .expect("the earlier publication"),
            Holds::AStagedFile => fs::write(
                root.join(scratch::staging_name(Path::new("page.html"))),
                b"left",
            )
            .expect("the staged file of the fixture"),
            Holds::ADirectoryAtThePage => {
                fs::create_dir(&file).expect("the directory of the fixture");
            }
            Holds::ADirectoryAtThePageBesideAnotherPair => {
                publication("/other", "other-body", StatusCode::ACCEPTED)
                    .await
                    .expect("the publication of the other page");
                fs::create_dir(&file).expect("the directory of the fixture");
            }
            Holds::AnEmptyDirectoryAtTheRecord => {
                publication("/other", "other-body", StatusCode::ACCEPTED)
                    .await
                    .expect("the publication of the other page");
                fs::create_dir(&record).expect("the directory of the fixture");
            }
        }
        let generation = || {
            policy
                .as_ref()
                .map_or(0, |_| storage::generation(&root).expect("the generation"))
        };
        let before = generation();
        let unsynced = watch(Observed::DirectoryUnsynced, Key::path(&file));
        let action = match ends {
            Ends::WithAnError => BlockingAction::Fail(io::ErrorKind::Other),
            Ends::WithAPanic => BlockingAction::Run(Box::new(|| {
                std::panic::resume_unwind(Box::new("the step panics"))
            })),
        };
        let armed = arm_blocking(BlockingStep::Publication(step), Key::path(&file), action);
        let published = outcome(publication("/page", "new-body", StatusCode::CREATED).await);
        drop(armed);
        let after = generation();
        let read_after = read(&root, "/page");
        let staged = stray_entries(&root);
        let record_directory = record.is_dir();
        let unsynced = unsynced.passes();
        let next = outcome(publication("/page", "next-body", StatusCode::CREATED).await);
        Interrupted {
            outcome: published,
            read: read_after,
            staged,
            record_directory,
            generations: after - before,
            unsynced,
            next: (next, read(&root, "/page"), stray_entries(&root)),
        }
    }

    fn next() -> (Outcome, Read, Result<usize, io::ErrorKind>) {
        (
            Outcome::Published,
            pair("next-body", StatusCode::CREATED),
            Ok(0),
        )
    }

    /// The next publication, over a directory at the name of the page.
    fn refused_next() -> (Outcome, Read, Result<usize, io::ErrorKind>) {
        (Outcome::Failed(at_a_directory()), Read::Damaged, Ok(0))
    }

    /// The publication ended with `outcome`, after it moved `generations`
    /// generations, and left `read` to the read and no staged file.
    fn left(outcome: Outcome, read: Read, generations: u64) -> Interrupted {
        Interrupted {
            outcome,
            read,
            staged: Ok(0),
            record_directory: false,
            generations,
            unsynced: 0,
            next: next(),
        }
    }

    /// The publication over a directory at the name of the page ended with
    /// `outcome`, after it moved `generations` generations.
    fn beside_a_directory(outcome: Outcome, generations: u64) -> Interrupted {
        Interrupted {
            next: refused_next(),
            ..left(outcome, Read::Damaged, generations)
        }
    }

    /// The publication ended with `outcome`, after it moved `generations`
    /// generations, and left the file that the fixture staged.
    fn file_left(outcome: Outcome, generations: u64) -> Interrupted {
        Interrupted {
            staged: Ok(1),
            ..left(outcome, Read::Absent, generations)
        }
    }

    /// The publication ended with `outcome`, after it moved `generations`
    /// generations, and left the empty directory at the name of the record.
    fn directory_left(outcome: Outcome, generations: u64) -> Interrupted {
        Interrupted {
            record_directory: true,
            ..left(outcome, Read::Absent, generations)
        }
    }

    /// The error of a publication that finds a directory at the name of the
    /// page.
    fn at_a_directory() -> IoValue {
        IoValue::Made(
            io::ErrorKind::IsADirectory,
            "a directory is at the name of the static page page.html".to_owned(),
        )
    }

    fn failed() -> Outcome {
        Outcome::Failed(IoValue::armed(io::ErrorKind::Other))
    }

    fn earlier() -> Read {
        pair("earlier-body", StatusCode::ACCEPTED)
    }

    fn new() -> Read {
        pair("new-body", StatusCode::CREATED)
    }

    lets_expect! {
        expect(support::runtime::run(move || interrupted(publisher, step, ends, holds))) as the_interrupted_publication {
            let publisher = Publisher::UnderThePolicy;
            let ends = Ends::WithAnError;
            let holds = Holds::Nothing;
            when the_lookup_of_the_names_fails {
                let step = Step::Names;
                to fails_without_announcing_it { equal(left(failed(), Read::Absent, 0)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair_without_announcing_it { equal(left(failed(), earlier(), 0)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_and_leaves_the_file_without_announcing_it { equal(file_left(failed(), 0)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_without_announcing_it { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair_without_announcing_it { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_and_leaves_the_file_without_announcing_it { equal(file_left(Outcome::Incomplete, 0)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_before_any_change { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_and_leaves_the_file_to_the_next_publication { equal(file_left(failed(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_before_any_change { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_and_leaves_the_file_to_the_next_publication { equal(file_left(Outcome::Incomplete, 0)) } }
                    }
                }
            }
            when the_removal_of_a_staged_file_fails {
                let step = Step::Reclaim;
                let holds = Holds::AStagedFile;
                to fails_after_announcing_it_and_leaves_the_file_to_the_next_publication { equal(file_left(failed(), 2)) }
                when no_staged_file_is_left { let holds = Holds::Nothing; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_after_announcing_it_and_leaves_the_file_to_the_next_publication { equal(file_left(Outcome::Incomplete, 1)) }
                    when no_staged_file_is_left { let holds = Holds::Nothing; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to takes_no_such_step_and_publishes_the_page_after_removing_the_file { equal(left(Outcome::Published, new(), 0)) }
                    when no_staged_file_is_left { let holds = Holds::Nothing; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to takes_no_such_step_and_publishes_the_page_after_removing_the_file { equal(left(Outcome::Published, new(), 0)) }
                        when no_staged_file_is_left { let holds = Holds::Nothing; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    }
                }
            }
            when the_admission_fails {
                let step = Step::Admission;
                to fails_without_announcing_it { equal(left(failed(), Read::Absent, 0)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair_without_announcing_it { equal(left(failed(), earlier(), 0)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_announcing_the_removal_of_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_without_announcing_it { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair_without_announcing_it { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_announcing_the_removal_of_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_before_any_change { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_and_leaves_the_file_to_the_next_publication { equal(file_left(failed(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_before_any_change { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_and_leaves_the_file_to_the_next_publication { equal(file_left(Outcome::Incomplete, 0)) } }
                    }
                }
            }
            when making_the_directory_fails {
                let step = Step::Directory;
                to fails_after_announcing_it { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_after_announcing_it { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_and_publishes_nothing { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_and_leaves_the_file_to_the_next_publication { equal(file_left(failed(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_and_publishes_nothing { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_and_leaves_the_file_to_the_next_publication { equal(file_left(Outcome::Incomplete, 0)) } }
                    }
                }
            }
            when staging_fails {
                let step = Step::Staging;
                to fails_after_announcing_it { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_after_announcing_it { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_and_publishes_nothing { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_and_publishes_nothing { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                    }
                }
            }
            when the_step_after_staging_fails {
                let step = Step::LockAndMetadataDirectory;
                to fails_and_removes_the_staged_files { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_removes_the_staged_files_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when a_directory_has_the_name_of_the_page {
                    let holds = Holds::ADirectoryAtThePage;
                    to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 2)) }
                    when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 2)) } }
                }
                when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to fails_and_keeps_the_directory { equal(directory_left(failed(), 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_and_removes_the_staged_files { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_removes_the_staged_files_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 1)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 1)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to stops_and_keeps_the_directory { equal(directory_left(Outcome::Incomplete, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_and_removes_the_staged_files { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_removes_the_staged_files_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 0)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 0)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to fails_and_keeps_the_directory { equal(directory_left(failed(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_and_removes_the_staged_files { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_removes_the_staged_files_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                        when a_directory_has_the_name_of_the_page {
                            let holds = Holds::ADirectoryAtThePage;
                            to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 0)) }
                            when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 0)) } }
                        }
                        when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to stops_and_keeps_the_directory { equal(directory_left(Outcome::Incomplete, 0)) } }
                    }
                }
            }
            when the_sync_after_making_the_metadata_directory_fails {
                let step = Step::MetadataDirectoryMade;
                to fails_before_renaming_a_file { equal(left(failed(), Read::Absent, 2)) }
                when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when a_directory_has_the_name_of_the_page {
                    let holds = Holds::ADirectoryAtThePage;
                    to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 2)) }
                    when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to takes_no_such_step_and_fails_on_the_directory { equal(beside_a_directory(Outcome::Failed(at_a_directory()), 2)) } }
                }
                when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_before_renaming_a_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 1)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to takes_no_such_step_and_fails_on_the_directory { equal(beside_a_directory(Outcome::Failed(at_a_directory()), 2)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 2)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_before_renaming_a_file { equal(left(failed(), Read::Absent, 0)) }
                    when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 0)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to takes_no_such_step_and_fails_on_the_directory { equal(beside_a_directory(Outcome::Failed(at_a_directory()), 0)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_before_renaming_a_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                        when a_directory_has_the_name_of_the_page {
                            let holds = Holds::ADirectoryAtThePage;
                            to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 0)) }
                            when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to takes_no_such_step_and_fails_on_the_directory { equal(beside_a_directory(Outcome::Failed(at_a_directory()), 0)) } }
                        }
                        when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to takes_no_such_step_and_publishes_the_page { equal(left(Outcome::Published, new(), 0)) } }
                    }
                }
            }
            when the_rename_of_the_metadata_record_fails {
                let step = Step::MetadataRename;
                to fails_before_renaming_a_file { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when a_directory_has_the_name_of_the_page {
                    let holds = Holds::ADirectoryAtThePage;
                    to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 2)) }
                    when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 2)) } }
                }
                when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to fails_and_keeps_the_directory { equal(directory_left(failed(), 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_before_renaming_a_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 1)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 1)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to stops_and_keeps_the_directory { equal(directory_left(Outcome::Incomplete, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_before_renaming_a_file { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_keeps_the_earlier_pair { equal(left(failed(), earlier(), 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when a_directory_has_the_name_of_the_page {
                        let holds = Holds::ADirectoryAtThePage;
                        to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 0)) }
                        when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to fails_with_the_error_of_the_step { equal(beside_a_directory(failed(), 0)) } }
                    }
                    when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to fails_and_keeps_the_directory { equal(directory_left(failed(), 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_before_renaming_a_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_keeps_the_earlier_pair { equal(left(Outcome::Incomplete, earlier(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                        when a_directory_has_the_name_of_the_page {
                            let holds = Holds::ADirectoryAtThePage;
                            to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 0)) }
                            when the_metadata_directory_exists { let holds = Holds::ADirectoryAtThePageBesideAnotherPair; to stops_with_the_directory_in_place { equal(beside_a_directory(Outcome::Incomplete, 0)) } }
                        }
                        when an_empty_directory_has_the_name_of_the_metadata_record { let holds = Holds::AnEmptyDirectoryAtTheRecord; to stops_and_keeps_the_directory { equal(directory_left(Outcome::Incomplete, 0)) } }
                    }
                }
            }
            when the_sync_of_the_metadata_directory_fails {
                let step = Step::MetadataSync;
                to fails_with_the_new_record_and_no_html { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_leaves_the_earlier_html_unreplaced_beside_the_new_record { equal(left(failed(), Read::Damaged, 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_with_the_new_record_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_with_the_new_record_and_no_html { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_leaves_the_earlier_html_unreplaced_beside_the_new_record { equal(left(Outcome::Incomplete, Read::Damaged, 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_new_record_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_with_the_new_record_and_no_html { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_leaves_the_earlier_html_unreplaced_beside_the_new_record { equal(left(failed(), Read::Damaged, 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_with_the_new_record_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_with_the_new_record_and_no_html { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_leaves_the_earlier_html_unreplaced_beside_the_new_record { equal(left(Outcome::Incomplete, Read::Damaged, 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_new_record_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                    }
                }
            }
            when the_rename_of_the_html_fails {
                let step = Step::HtmlRename;
                to fails_with_the_new_record_and_no_html { equal(left(failed(), Read::Absent, 2)) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_leaves_the_earlier_html_beside_the_new_record { equal(left(failed(), Read::Damaged, 2)) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_with_the_new_record_after_removing_the_file { equal(left(failed(), Read::Absent, 2)) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_with_the_new_record_and_no_html { equal(left(Outcome::Incomplete, Read::Absent, 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_leaves_the_earlier_html_beside_the_new_record { equal(left(Outcome::Incomplete, Read::Damaged, 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_new_record_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to fails_with_the_new_record_and_no_html { equal(left(failed(), Read::Absent, 0)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to fails_and_leaves_the_earlier_html_beside_the_new_record { equal(left(failed(), Read::Damaged, 0)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to fails_with_the_new_record_after_removing_the_file { equal(left(failed(), Read::Absent, 0)) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_with_the_new_record_and_no_html { equal(left(Outcome::Incomplete, Read::Absent, 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_and_leaves_the_earlier_html_beside_the_new_record { equal(left(Outcome::Incomplete, Read::Damaged, 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_new_record_after_removing_the_file { equal(left(Outcome::Incomplete, Read::Absent, 0)) } }
                    }
                }
            }
            when the_sync_of_the_directory_of_the_page_fails {
                let step = Step::DirectorySync;
                to reports_it_and_publishes_the_page { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 2) }) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to reports_it_and_publishes_the_page { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 2) }) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to reports_it_and_publishes_the_page_after_removing_the_file { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 2) }) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to stops_with_the_page_published { equal(left(Outcome::Incomplete, new(), 1)) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_with_the_page_published { equal(left(Outcome::Incomplete, new(), 1)) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_page_published_after_removing_the_file { equal(left(Outcome::Incomplete, new(), 1)) } }
                }
                when the_publisher_has_no_policy {
                    let publisher = Publisher::WithoutAPolicy;
                    to reports_it_and_publishes_the_page { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 0) }) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to reports_it_and_publishes_the_page { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 0) }) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to reports_it_and_publishes_the_page_after_removing_the_file { equal(Interrupted { unsynced: 1, ..left(Outcome::Published, new(), 0) }) } }
                    when it_panics {
                        let ends = Ends::WithAPanic;
                        to stops_with_the_page_published { equal(left(Outcome::Incomplete, new(), 0)) }
                        when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to stops_with_the_page_published { equal(left(Outcome::Incomplete, new(), 0)) } }
                        when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to stops_with_the_page_published_after_removing_the_file { equal(left(Outcome::Incomplete, new(), 0)) } }
                    }
                }
            }
        }
    }

    /// Which name of the path of a page is longer than a name of the file
    /// system may be.
    #[derive(Clone, Copy, Debug)]
    enum TooLong {
        /// The name of the page file, in the site root.
        TheFileName,
        /// The name of the page file, in a directory that does not exist.
        TheFileNameInAMissingDirectory,
        /// The name of a directory that does not exist, in the site root.
        AMissingDirectory,
        /// The name of a directory that does not exist, in a directory that
        /// does not exist.
        AMissingDirectoryInAMissingDirectory,
    }

    /// Who publishes the page.
    #[derive(Clone, Copy, Debug)]
    enum Publisher {
        WithoutAPolicy,
        UnderThePolicy,
    }

    /// What a publication refused for a name left of the site root.
    #[derive(Debug, PartialEq)]
    struct Refused {
        outcome: Outcome,
        /// The entries below the site root are the ones it held before.
        entries_kept: bool,
        /// The publication generations that the publication moved; `0`
        /// without a policy.
        generations: u64,
    }

    /// Every entry below `dir`, by its path below `dir`.
    fn entries(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(next) = pending.pop() {
            for entry in fs::read_dir(&next).expect("the directory lists") {
                let path = entry.expect("the entry lists").path();
                if path.is_dir() && !path.is_symlink() {
                    pending.push(path.clone());
                }
                found.push(
                    path.strip_prefix(dir)
                        .expect("below the root")
                        .to_path_buf(),
                );
            }
        }
        found.sort();
        found
    }

    /// What a publisher that ended left of the page.
    #[derive(Clone, Copy, Debug)]
    enum Left {
        Nothing,
        /// A file under the staging name of the HTML of the page.
        AStagedFile,
    }

    /// After the page `/other` was published into a fresh site root, and
    /// after a publisher of the page left what `left` says, the publication
    /// by `publisher` of the page whose name `name` says is 256 bytes long.
    async fn too_long(name: TooLong, publisher: Publisher, left: Left) -> Refused {
        let root = TempRoot::new("static_publication_names");
        let options = options(&root);
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(
                    &*root,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .expect("the policy installs"),
            ),
        };
        write_at_site_root(
            &options,
            None,
            "/other".into(),
            "OTHER".into(),
            policy.clone(),
            None,
        )
        .await
        .expect("the publication of the other page");
        let file = "a".repeat(251);
        let directory = "d".repeat(256);
        let page = match name {
            TooLong::TheFileName => format!("/{file}"),
            TooLong::TheFileNameInAMissingDirectory => format!("/folder/{file}"),
            TooLong::AMissingDirectory => format!("/{directory}/page"),
            TooLong::AMissingDirectoryInAMissingDirectory => format!("/folder/{directory}/page"),
        };
        if let Left::AStagedFile = left {
            fs::write(
                root.join(scratch::staging_name(Path::new(&format!("{file}.html")))),
                b"left",
            )
            .expect("the staged file of the fixture");
        }
        let generation = || {
            policy
                .as_ref()
                .map_or(0, |_| storage::generation(&root).expect("the generation"))
        };
        let before = (entries(&root), generation());
        let published = outcome(
            write_at_site_root(
                &options,
                None,
                page.as_str().into(),
                "PAGE".into(),
                policy.clone(),
                None,
            )
            .await,
        );
        Refused {
            outcome: published,
            entries_kept: entries(&root) == before.0,
            generations: generation() - before.1,
        }
    }

    fn refused_before_any_change() -> Refused {
        Refused {
            outcome: Outcome::Failed(IoValue::os(rustix::io::Errno::NAMETOOLONG)),
            entries_kept: true,
            generations: 0,
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || too_long(name, publisher, left))) as a_publication_of_a_name_that_the_file_system_refuses {
            let publisher = Publisher::WithoutAPolicy;
            let left = Left::Nothing;
            when it_is_the_name_of_the_page_file {
                let name = TooLong::TheFileName;
                to is_refused_before_it_changes_the_site_root { equal(refused_before_any_change()) }
                when the_publisher_is_under_the_policy {
                    let publisher = Publisher::UnderThePolicy;
                    to is_refused_before_it_is_announced { equal(refused_before_any_change()) }
                    when a_publisher_that_ended_left_a_staged_file_of_the_page { let left = Left::AStagedFile; to is_refused_before_it_removes_the_file { equal(refused_before_any_change()) } }
                }
            }
            when it_is_the_name_of_the_page_file_in_a_missing_directory {
                let name = TooLong::TheFileNameInAMissingDirectory;
                to is_refused_before_it_changes_the_site_root { equal(refused_before_any_change()) }
                when the_publisher_is_under_the_policy { let publisher = Publisher::UnderThePolicy; to is_refused_before_it_is_announced { equal(refused_before_any_change()) } }
            }
            when it_is_the_name_of_a_missing_directory {
                let name = TooLong::AMissingDirectory;
                to is_refused_before_it_changes_the_site_root { equal(refused_before_any_change()) }
                when the_publisher_is_under_the_policy { let publisher = Publisher::UnderThePolicy; to is_refused_before_it_is_announced { equal(refused_before_any_change()) } }
            }
            when it_is_the_name_of_a_missing_directory_in_a_missing_directory {
                let name = TooLong::AMissingDirectoryInAMissingDirectory;
                to is_refused_before_it_changes_the_site_root { equal(refused_before_any_change()) }
                when the_publisher_is_under_the_policy { let publisher = Publisher::UnderThePolicy; to is_refused_before_it_is_announced { equal(refused_before_any_change()) } }
            }
        }
    }

    /// What two publishers of one page left.
    #[derive(Debug, PartialEq)]
    struct TwoPublishers {
        /// The second publisher found the scratch lock of the page held
        /// before it ended.
        second_waited: bool,
        first: Outcome,
        second: Outcome,
        read: Read,
        staged: Result<usize, io::ErrorKind>,
    }

    /// Over the pair of an earlier publication of `/page`, a publisher
    /// without a policy stages `first-body` and fails the step after
    /// staging once a second publisher of the page, of `second-body` with
    /// `203`, found the scratch lock of the page held, or ended without
    /// finding it held.
    async fn two_publishers() -> TwoPublishers {
        let root = TempRoot::new("static_publication_two");
        let options = options(&root);
        let file = static_path(&options, "/page").expect("the fixture names a page");
        publish(
            &options,
            with_status(StatusCode::ACCEPTED),
            "/page",
            "earlier-body".into(),
        )
        .await
        .expect("the earlier publication");
        let (mut first_staged, first) = gate();
        let _fails = arm_blocking(
            BlockingStep::Publication(Step::LockAndMetadataDirectory),
            Key::path(&file),
            BlockingAction::Run(Box::new(move || {
                first.through_blocking();
                Err(crate::checkpoint::failure(io::ErrorKind::Other))
            })),
        );
        let publisher = |body: &'static str, status| {
            let options = options.clone();
            ntex::rt::spawn(async move {
                publish(&options, with_status(status), "/page", body.into()).await
            })
        };
        let first = publisher("first-body", StatusCode::CREATED);
        first_staged
            .reached("the first publisher staged its files")
            .await;
        // The first publisher holds the scratch lock of the page from here
        // on, so its lock file exists.
        let name = file.file_name().expect("the page file has a name");
        let scratch_lock = file
            .parent()
            .expect("the page file is in a directory")
            .join(lock_name(Path::new(name)));
        let (contended, found) = futures::channel::oneshot::channel();
        let _waits = crate::tests::lock_contention_at(
            &scratch_lock,
            BlockingAction::Run(Box::new(move || {
                let _ = contended.send(());
                Ok(())
            })),
        )
        .expect("the first publisher made the scratch lock of the page");
        let second = publisher("second-body", StatusCode::NON_AUTHORITATIVE_INFORMATION);
        let mut second = std::pin::pin!(second);
        let earlier = support::runtime::within(
            "the second publisher ends or finds the scratch lock of the page held",
            futures::future::select(found, second.as_mut()),
        )
        .await;
        first_staged.open();
        let (second_waited, second) = match earlier {
            futures::future::Either::Left((found, _)) => (found.is_ok(), second.await),
            futures::future::Either::Right((ended, _)) => (false, ended),
        };
        let first = outcome(first.await.expect("the first publisher ends"));
        let second = outcome(second.expect("the second publisher ends"));
        TwoPublishers {
            second_waited,
            first,
            second,
            read: read(&root, "/page"),
            staged: stray_entries(&root),
        }
    }

    lets_expect! {
        expect(support::runtime::run(two_publishers)) as two_publishers_of_one_page {
            when the_first_fails_after_staging_while_the_second_waits_for_the_scratch_lock {
                to leave_the_pair_of_the_second_and_no_staged_file {
                    equal(TwoPublishers {
                        second_waited: true,
                        first: failed(),
                        second: Outcome::Published,
                        read: pair("second-body", StatusCode::NON_AUTHORITATIVE_INFORMATION),
                        staged: Ok(0),
                    })
                }
            }
        }
    }

    /// Which name that a publication of a page looks at before it renames a
    /// file is a symlink.
    #[derive(Clone, Copy, Debug)]
    enum LinkAt {
        /// `page.html`, the name of the page `/page`.
        Page,
        /// `y` in the site root, for the page `/x/y/page`, where `x` does
        /// not exist.
        NameOfADirectoryBelowAMissingOne,
        /// `page.html` in the site root, for the page `/x/page`, where `x`
        /// does not exist.
        NameOfThePageBesideAMissingDirectory,
        /// `.leptos-static-metadata/page.html`, the name of the metadata
        /// record of the page `/page`, in the metadata directory.
        Record,
        /// `.leptos-static-metadata`, the metadata directory of the site
        /// root, for the page `/page`.
        MetadataDirectory,
    }

    /// What the symlink points to.
    #[derive(Clone, Copy, Debug)]
    enum Link {
        /// The file `kept/file` of the site root.
        ToAFileOfTheRoot,
        /// The directory `kept/directory` of the site root.
        ToADirectoryOfTheRoot,
        /// The directory `outside`, beside the site root.
        OutOfTheRoot,
        /// A name of 256 bytes, longer than a name of the file system may
        /// be.
        ToATooLongName,
        /// `kept/missing` of the site root, which does not exist.
        Dangling,
    }

    /// What is at the name of the symlink after the publication.
    #[derive(Debug, PartialEq)]
    enum Entry {
        ARegularFile,
        /// The symlink, to the target it had.
        TheSymlink,
        Other,
    }

    /// What the entries that the symlinks of the fixture point to hold
    /// after the publication.
    #[derive(Debug, PartialEq)]
    struct Targets {
        /// The contents of `kept/file`.
        file: Result<String, io::ErrorKind>,
        /// The number of entries of `kept/directory`.
        directory: Result<usize, io::ErrorKind>,
        /// The number of entries of `outside`.
        outside: Result<usize, io::ErrorKind>,
        /// An entry is at `kept/missing`.
        missing_made: bool,
    }

    /// What a publication over a symlink at a name it looks at gave.
    #[derive(Debug, PartialEq)]
    struct OverASymlink {
        outcome: Outcome,
        at_the_name: Entry,
        read: Read,
        targets: Targets,
    }

    /// In a fresh site root that holds the file `kept/file` and the empty
    /// directory `kept/directory`, beside the empty directory `outside`,
    /// the publication by `publisher` of `PAGE` as the page that `at`
    /// names, after a symlink to what `link` says was made at the name
    /// that `at` says.
    async fn over_a_symlink(publisher: Publisher, at: LinkAt, link: Link) -> OverASymlink {
        let parent = TempRoot::new("static_publication_over_a_symlink");
        let root = parent.join("site");
        let outside = parent.join("outside");
        fs::create_dir_all(root.join("kept/directory")).expect("the site root");
        fs::create_dir(&outside).expect("the directory outside the site root");
        fs::write(root.join("kept/file"), "KEPT").expect("the file of the site root");
        let (page, name) = match at {
            LinkAt::Page => ("/page", PathBuf::from("page.html")),
            LinkAt::NameOfADirectoryBelowAMissingOne => ("/x/y/page", PathBuf::from("y")),
            LinkAt::NameOfThePageBesideAMissingDirectory => ("/x/page", PathBuf::from("page.html")),
            LinkAt::Record => {
                fs::create_dir(root.join(METADATA_DIRECTORY)).expect("the metadata directory");
                ("/page", metadata_name(Path::new("page.html")))
            }
            LinkAt::MetadataDirectory => ("/page", PathBuf::from(METADATA_DIRECTORY)),
        };
        let up = "../".repeat(name.components().count() - 1);
        let target = PathBuf::from(match link {
            Link::ToAFileOfTheRoot => format!("{up}kept/file"),
            Link::ToADirectoryOfTheRoot => format!("{up}kept/directory"),
            Link::OutOfTheRoot => format!("{up}../outside"),
            Link::ToATooLongName => "t".repeat(256),
            Link::Dangling => format!("{up}kept/missing"),
        });
        let entry = root.join(&name);
        std::os::unix::fs::symlink(&target, &entry).expect("the symlink of the fixture");
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(
                    &*root,
                    StaticStorageLimits::new(),
                    StaticWorkLimits::new(),
                )
                .await
                .expect("the policy installs"),
            ),
        };
        let published = outcome(
            write_at_site_root(
                &options(&root),
                None,
                page.into(),
                "PAGE".into(),
                policy,
                None,
            )
            .await,
        );
        let at_the_name = match fs::symlink_metadata(&entry) {
            Ok(metadata) if metadata.is_file() => Entry::ARegularFile,
            Ok(metadata)
                if metadata.is_symlink()
                    && fs::read_link(&entry).is_ok_and(|read| read == target) =>
            {
                Entry::TheSymlink
            }
            _ => Entry::Other,
        };
        let count = |dir: &Path| {
            fs::read_dir(dir)
                .map(Iterator::count)
                .map_err(|error| error.kind())
        };
        OverASymlink {
            outcome: published,
            at_the_name,
            read: read(&root, page),
            targets: Targets {
                file: fs::read_to_string(root.join("kept/file")).map_err(|error| error.kind()),
                directory: count(&root.join("kept/directory")),
                outside: count(&outside),
                missing_made: fs::symlink_metadata(root.join("kept/missing")).is_ok(),
            },
        }
    }

    fn untouched() -> Targets {
        Targets {
            file: Ok("KEPT".to_owned()),
            directory: Ok(0),
            outside: Ok(0),
            missing_made: false,
        }
    }

    /// The page was published, `at_the_name` is at the name of the symlink,
    /// and the targets of the symlinks hold what they held.
    fn published_with(at_the_name: Entry) -> OverASymlink {
        OverASymlink {
            outcome: Outcome::Published,
            at_the_name,
            read: Read::Pair("PAGE".to_owned(), None),
            targets: untouched(),
        }
    }

    /// The page was published through the symlink of the metadata
    /// directory, whose target now holds the metadata record.
    fn published_through_it() -> OverASymlink {
        OverASymlink {
            targets: Targets {
                directory: Ok(1),
                ..untouched()
            },
            ..published_with(Entry::TheSymlink)
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || over_a_symlink(publisher, at, link))) as a_name_that_a_publication_looks_at_before_a_rename {
            let publisher = Publisher::UnderThePolicy;
            when it_is_the_name_of_the_page {
                let at = LinkAt::Page;
                when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_dangling_symlink { let link = Link::Dangling; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
            }
            when it_is_the_name_of_a_directory_below_a_missing_one {
                let at = LinkAt::NameOfADirectoryBelowAMissingOne;
                when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_dangling_symlink { let link = Link::Dangling; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
            }
            when it_is_the_name_of_the_page_beside_a_missing_directory {
                let at = LinkAt::NameOfThePageBesideAMissingDirectory;
                when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                when it_holds_a_dangling_symlink { let link = Link::Dangling; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
            }
            when it_is_the_name_of_the_metadata_record {
                let at = LinkAt::Record;
                when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                when it_holds_a_dangling_symlink { let link = Link::Dangling; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
            }
            when it_is_the_name_of_the_metadata_directory {
                let at = LinkAt::MetadataDirectory;
                when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_the_record_through_the_symlink { equal(published_through_it()) } }
                when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                when it_holds_a_dangling_symlink { let link = Link::Dangling; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
            }
            when the_publisher_has_no_policy {
                let publisher = Publisher::WithoutAPolicy;
                when it_is_the_name_of_the_page {
                    let at = LinkAt::Page;
                    when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_dangling_symlink { let link = Link::Dangling; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                }
                when it_is_the_name_of_a_directory_below_a_missing_one {
                    let at = LinkAt::NameOfADirectoryBelowAMissingOne;
                    when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_dangling_symlink { let link = Link::Dangling; to publishes_into_the_directories_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                }
                when it_is_the_name_of_the_page_beside_a_missing_directory {
                    let at = LinkAt::NameOfThePageBesideAMissingDirectory;
                    when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                    when it_holds_a_dangling_symlink { let link = Link::Dangling; to publishes_into_the_directory_it_makes_and_keeps_the_symlink { equal(published_with(Entry::TheSymlink)) } }
                }
                when it_is_the_name_of_the_metadata_record {
                    let at = LinkAt::Record;
                    when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                    when it_holds_a_dangling_symlink { let link = Link::Dangling; to replaces_the_symlink_and_keeps_its_target { equal(published_with(Entry::ARegularFile)) } }
                }
                when it_is_the_name_of_the_metadata_directory {
                    let at = LinkAt::MetadataDirectory;
                    when it_holds_a_symlink_to_a_file_of_the_root { let link = Link::ToAFileOfTheRoot; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                    when it_holds_a_symlink_to_a_directory_of_the_root { let link = Link::ToADirectoryOfTheRoot; to publishes_the_record_through_the_symlink { equal(published_through_it()) } }
                    when it_holds_a_symlink_out_of_the_root { let link = Link::OutOfTheRoot; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                    when it_holds_a_symlink_to_a_name_too_long_for_the_file_system { let link = Link::ToATooLongName; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                    when it_holds_a_dangling_symlink { let link = Link::Dangling; to refuses_the_publication_and_keeps_the_symlink { have(outcome) match_pattern!(Outcome::Failed(_)), have(at_the_name) equal(Entry::TheSymlink), have(read) equal(Read::Absent), have(targets) equal(untouched()) } }
                }
            }
        }
    }

    /// What the inventory that the storage of the policy keeps for its
    /// site root holds after a publication, at the publication generation
    /// of the control record.
    #[derive(Debug, PartialEq)]
    enum Cache {
        /// An inventory equal to what the site root holds then: the entries
        /// below it and the bytes of its regular files.
        Kept,
        /// No inventory: the next admission takes an inventory of the site
        /// root.
        Dropped,
        /// An inventory that what the site root holds then does not equal.
        Wrong {
            cached: storage::Usage,
            held: storage::Usage,
        },
    }

    /// What the storage of `policy` keeps for the site root at `root`.
    fn cache(policy: &StaticRoutePolicy, root: &Path) -> Cache {
        cache_of(policy.storage(), root)
    }

    /// What `storage` keeps for the site root at `root`.
    fn cache_of(storage: &storage::Storage, root: &Path) -> Cache {
        let version = storage::version(root).expect("the version");
        let held = held_below(root);
        match storage.cached(version) {
            None => Cache::Dropped,
            Some(cached) if cached == held => Cache::Kept,
            Some(cached) => Cache::Wrong { cached, held },
        }
    }

    /// The entries below `dir` and the bytes of its regular files, read
    /// through `std::fs` without following symbolic links.
    fn held_below(dir: &Path) -> storage::Usage {
        let mut usage = storage::Usage::default();
        for entry in fs::read_dir(dir).expect("the listing of a directory of the site root") {
            let path = entry.expect("an entry of the site root").path();
            let metadata = fs::symlink_metadata(&path).expect("the status of an entry");
            usage.entries += 1;
            if metadata.is_file() {
                usage.bytes += metadata.len();
            } else if metadata.is_dir() {
                let below = held_below(&path);
                usage.entries += below.entries;
                usage.bytes += below.bytes;
            }
        }
        usage
    }

    /// In a fresh site root that holds what `holds` says, under a policy
    /// without limits installed before the earlier publication of
    /// `holds` and after the other entries, the publication of `/page` as
    /// `new-body` with `201`, whose `step`, if any, ends as `ends` says.
    async fn cache_after(step: Option<Step>, ends: Ends, holds: Holds) -> Cache {
        let root = TempRoot::new("static_publication_cache");
        let options = options(&root);
        if let Holds::AStagedFile = holds {
            fs::write(
                root.join(scratch::staging_name(Path::new("page.html"))),
                b"left",
            )
            .expect("the staged file of the fixture");
        }
        let policy =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .expect("the policy installs");
        let file = static_path(&options, "/page").expect("the fixture names a page");
        let publication = |body: &'static str, status| {
            write_at_site_root(
                &options,
                with_status(status),
                "/page".into(),
                body.into(),
                Some(policy.clone()),
                None,
            )
        };
        match holds {
            Holds::Nothing | Holds::AStagedFile => {}
            Holds::AnEarlierPair => publication("earlier-body", StatusCode::ACCEPTED)
                .await
                .expect("the earlier publication"),
            Holds::ADirectoryAtThePage
            | Holds::ADirectoryAtThePageBesideAnotherPair
            | Holds::AnEmptyDirectoryAtTheRecord => {
                panic!("the fixture holds no such entry")
            }
        }
        let armed = step.map(|step| {
            let action = match ends {
                Ends::WithAnError => BlockingAction::Fail(io::ErrorKind::Other),
                Ends::WithAPanic => BlockingAction::Run(Box::new(|| {
                    std::panic::resume_unwind(Box::new("the step panics"))
                })),
            };
            arm_blocking(BlockingStep::Publication(step), Key::path(&file), action)
        });
        let _ = publication("new-body", StatusCode::CREATED).await;
        drop(armed);
        cache(&policy, &root)
    }

    lets_expect! {
        expect(support::runtime::run(move || cache_after(step, ends, holds))) as cached_storage_inventory {
            let step = None;
            let ends = Ends::WithAnError;
            let holds = Holds::Nothing;
            to keeps_the_inventory_of_the_first_publication { equal(Cache::Kept) }
            when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_replacement { equal(Cache::Kept) } }
            when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_file { equal(Cache::Kept) } }
            when the_lookup_of_the_names_fails {
                let step = Some(Step::Names);
                to keeps_the_inventory { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to keeps_the_inventory { equal(Cache::Kept) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory { equal(Cache::Kept) } }
                }
            }
            when the_removal_of_a_staged_file_fails {
                let step = Some(Step::Reclaim);
                let holds = Holds::AStagedFile;
                to keeps_the_inventory { equal(Cache::Kept) }
                when no_staged_file_is_left { let holds = Holds::Nothing; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when no_staged_file_is_left { let holds = Holds::Nothing; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                }
            }
            when the_admission_fails {
                let step = Some(Step::Admission);
                to keeps_the_inventory { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_file { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to keeps_the_inventory { equal(Cache::Kept) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when making_the_directory_fails {
                let step = Some(Step::Directory);
                to keeps_the_inventory { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_file { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when staging_fails {
                let step = Some(Step::Staging);
                to keeps_the_inventory { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_file { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_step_after_staging_fails {
                let step = Some(Step::LockAndMetadataDirectory);
                to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_sync_after_making_the_metadata_directory_fails {
                let step = Some(Step::MetadataDirectoryMade);
                to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) }
                when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when the_metadata_directory_exists { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_rename_of_the_metadata_record_fails {
                let step = Some(Step::MetadataRename);
                to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_after_removing_the_staged_files { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_sync_of_the_metadata_directory_fails {
                let step = Some(Step::MetadataSync);
                to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_rename_of_the_html_fails {
                let step = Some(Step::HtmlRename);
                to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_with_the_new_record { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
            when the_sync_of_the_directory_fails {
                let step = Some(Step::DirectorySync);
                to keeps_the_inventory_of_the_publication { equal(Cache::Kept) }
                when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to keeps_the_inventory_of_the_publication { equal(Cache::Kept) } }
                when it_panics {
                    let ends = Ends::WithAPanic;
                    to drops_the_inventory { equal(Cache::Dropped) }
                    when an_earlier_pair_is_stored { let holds = Holds::AnEarlierPair; to drops_the_inventory { equal(Cache::Dropped) } }
                    when a_publisher_that_ended_left_a_staged_file { let holds = Holds::AStagedFile; to drops_the_inventory { equal(Cache::Dropped) } }
                }
            }
        }
    }

    /// What the site root holds at the names that a publication of a page
    /// looks at, besides the regular file `kept` with `KEPT` and the empty
    /// directory `records`.
    #[derive(Clone, Copy, Debug)]
    enum Names {
        /// The page is `/a/b/page`, and `a` does not exist.
        TwoMissingDirectoriesOfThePage,
        /// The page is `/a/b/page`, and `a/b` is an empty directory.
        TwoDirectoriesOfThePage,
        /// The pair of the page `/other`, whose publication made the lock
        /// files of the directory and its metadata directory.
        ThePairOfAnotherPage,
        /// `page.html` is a symlink to `kept`.
        ASymlinkAtThePage,
        /// `.leptos-static-metadata/page.html`, in the metadata directory,
        /// is a symlink to `kept`.
        ASymlinkAtTheRecord,
        /// `.leptos-static-metadata` is a symlink to `records`.
        ASymlinkToADirectoryAtTheMetadataDirectory,
        /// `.leptos-static-metadata/page.html`, in the metadata directory,
        /// is an empty directory.
        AnEmptyDirectoryAtTheRecord,
        /// `.leptos-static-metadata/page.html`, in the metadata directory,
        /// is a directory that holds the file `entry`.
        ADirectoryWithAnEntryAtTheRecord,
    }

    /// In a fresh site root that holds what `names` says, under a policy
    /// without limits installed before the publication of the other page
    /// of `names` and after the other entries, the publication of the page
    /// as `new-body` with `201`.
    async fn cache_over(names: Names) -> (Outcome, Cache) {
        let root = TempRoot::new("static_publication_cache_names");
        let options = options(&root);
        fs::write(root.join("kept"), "KEPT").expect("the file of the fixture");
        fs::create_dir(root.join("records")).expect("the directory of the fixture");
        let record = root.join(metadata_name(Path::new("page.html")));
        let made = |result: io::Result<()>| result.expect("the entry of the fixture");
        let page = match names {
            Names::TwoMissingDirectoriesOfThePage => "/a/b/page",
            Names::TwoDirectoriesOfThePage => {
                made(fs::create_dir_all(root.join("a/b")));
                "/a/b/page"
            }
            Names::ThePairOfAnotherPage => "/page",
            Names::ASymlinkAtThePage => {
                made(std::os::unix::fs::symlink("kept", root.join("page.html")));
                "/page"
            }
            Names::ASymlinkAtTheRecord => {
                made(fs::create_dir(root.join(METADATA_DIRECTORY)));
                made(std::os::unix::fs::symlink("../kept", &record));
                "/page"
            }
            Names::ASymlinkToADirectoryAtTheMetadataDirectory => {
                made(std::os::unix::fs::symlink(
                    "records",
                    root.join(METADATA_DIRECTORY),
                ));
                "/page"
            }
            Names::AnEmptyDirectoryAtTheRecord => {
                made(fs::create_dir_all(&record));
                "/page"
            }
            Names::ADirectoryWithAnEntryAtTheRecord => {
                made(fs::create_dir_all(&record));
                made(fs::write(record.join("entry"), "ENTRY"));
                "/page"
            }
        };
        let policy =
            StaticRoutePolicy::open(&*root, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .expect("the policy installs");
        let publication = |page: &'static str| {
            write_at_site_root(
                &options,
                with_status(StatusCode::CREATED),
                page.into(),
                "new-body".into(),
                Some(policy.clone()),
                None,
            )
        };
        if let Names::ThePairOfAnotherPage = names {
            publication("/other")
                .await
                .expect("the publication of the other page");
        }
        let published = outcome(publication(page).await);
        (published, cache(&policy, &root))
    }

    lets_expect! {
        expect(support::runtime::run(move || cache_over(names))) as cached_storage_inventory_over_the_names_of_a_page {
            when two_directories_of_the_page_are_missing { let names = Names::TwoMissingDirectoriesOfThePage; to keeps_the_inventory_with_the_directories_it_made { equal((Outcome::Published, Cache::Kept)) } }
            when the_directories_of_the_page_exist { let names = Names::TwoDirectoriesOfThePage; to keeps_the_inventory_with_the_directories_it_found { equal((Outcome::Published, Cache::Kept)) } }
            when the_pair_of_another_page_is_beside_it { let names = Names::ThePairOfAnotherPage; to keeps_the_inventory_with_the_lock_files_it_found { equal((Outcome::Published, Cache::Kept)) } }
            when the_page_is_a_symlink { let names = Names::ASymlinkAtThePage; to keeps_the_inventory_without_the_symlink { equal((Outcome::Published, Cache::Kept)) } }
            when the_record_is_a_symlink { let names = Names::ASymlinkAtTheRecord; to keeps_the_inventory_without_the_symlink { equal((Outcome::Published, Cache::Kept)) } }
            when the_metadata_directory_is_a_symlink_to_a_directory_of_the_root { let names = Names::ASymlinkToADirectoryAtTheMetadataDirectory; to keeps_the_inventory_with_the_record_in_that_directory { equal((Outcome::Published, Cache::Kept)) } }
            when the_record_is_an_empty_directory { let names = Names::AnEmptyDirectoryAtTheRecord; to keeps_the_inventory_without_the_directory { equal((Outcome::Published, Cache::Kept)) } }
            when the_record_is_a_directory_with_an_entry { let names = Names::ADirectoryWithAnEntryAtTheRecord; to fails_and_drops_the_inventory { equal((Outcome::Failed(IoValue::os(rustix::io::Errno::NOTEMPTY)), Cache::Dropped)) } }
        }
    }

    /// When this process installs the policy of [`after_an_ended_publisher`].
    #[derive(Clone, Copy, Debug)]
    enum Installed {
        /// Before the publisher process begins, so that the storage keeps
        /// the inventory of the installation.
        BeforeThatPublisherBegan,
        /// After the publisher process ended, so that the storage keeps the
        /// inventory of what that process left.
        AfterThatPublisherEnded,
    }

    /// What [`a_publisher_that_ends_once_its_metadata_record_is_committed`]
    /// observes when its publication has committed the metadata record.
    const COMMITTED: &str = "the metadata record is committed";

    /// The role of the publisher process of [`after_an_ended_publisher`]:
    /// under a policy without limits in the site root at the path of its
    /// case, it publishes `/page` as `left-body` with `202` and exits once
    /// the metadata record is committed, before it renames the HTML.
    #[test]
    fn a_publisher_that_ends_once_its_metadata_record_is_committed() {
        support::process::play(|case| {
            let root = Path::new(case);
            let storage = policy::installed(root, StaticStorageLimits::new(), true)
                .expect("the policy of the publisher process installs");
            let file = root.join("page.html");
            let _committed = arm_blocking(
                BlockingStep::MetadataCommitted,
                Key::path(&file),
                BlockingAction::Run(Box::new(|| {
                    support::process::observed(COMMITTED);
                    support::process::exit()
                })),
            );
            let artifact = ArtifactPath::parse("/page").expect("the fixture names a page");
            let parts = crate::response::ResponseParts {
                status: Some(StatusCode::ACCEPTED),
                ..Default::default()
            };
            let result = publication::publish(
                storage::Publisher::Bound(&storage),
                &artifact,
                &file,
                "left-body",
                &parts,
            );
            support::process::observed(format!("the publication returned {result:?}"));
        });
    }

    /// In a fresh site root, once the publisher process of
    /// [`a_publisher_that_ends_once_its_metadata_record_is_committed`] has
    /// ended, the publication of `page` as `new-body` with `201` under a
    /// policy without limits that this process installs as `installed`
    /// says, whose `step`, if any, returns an error of the kind `Other`:
    /// its outcome, the inventories of the site root that it took and what
    /// the storage keeps after it.
    fn after_an_ended_publisher(
        installed: Installed,
        page: &'static str,
        step: Option<Step>,
    ) -> (Outcome, u64, Cache) {
        let root = TempRoot::new("static_publication_ended_publisher");
        let install = || {
            policy::installed(&root, StaticStorageLimits::new(), true).expect("the policy installs")
        };
        let early = match installed {
            Installed::BeforeThatPublisherBegan => Some(install()),
            Installed::AfterThatPublisherEnded => None,
        };
        let report = support::process::fresh(
            "static_routes::publication_specs::steps::a_publisher_that_ends_once_its_metadata_record_is_committed",
            root.to_str().expect("the site root is UTF-8"),
        );
        assert_eq!(
            report.observation,
            format!("{COMMITTED:?}"),
            "the publisher process; its stderr: {:?}",
            report.stderr_lines
        );
        let left = Path::new("page.html");
        assert!(
            !root.join(left).exists(),
            "the publisher process left no page"
        );
        assert!(
            fs::symlink_metadata(root.join(scratch::staging_name(left)))
                .is_ok_and(|metadata| metadata.is_file()),
            "the publisher process left its staged HTML"
        );
        assert!(
            root.join(metadata_name(left)).is_file(),
            "the publisher process left its metadata record"
        );
        assert_eq!(
            storage::generation(&root).expect("the generation"),
            1,
            "the publisher process announced its publication"
        );
        let storage = early.unwrap_or_else(install);
        let file = root.join(format!("{}.html", page.trim_start_matches('/')));
        let armed = step.map(|step| {
            arm_blocking(
                BlockingStep::Publication(step),
                Key::path(&file),
                BlockingAction::Fail(io::ErrorKind::Other),
            )
        });
        let inventories = crate::tests::inventories_of(&root);
        let artifact = ArtifactPath::parse(page).expect("the fixture names a page");
        let parts = crate::response::ResponseParts {
            status: Some(StatusCode::CREATED),
            ..Default::default()
        };
        let (publisher, at) = (storage.clone(), file.clone());
        let published = outcome(
            support::blocking::bounded(
                "the publication after the publisher process ended",
                move || {
                    publication::publish(
                        storage::Publisher::Bound(&publisher),
                        &artifact,
                        &at,
                        "new-body",
                        &parts,
                    )
                },
            )
            .map_err(StaticPolicyError::Storage),
        );
        drop(armed);
        let taken = inventories.passes();
        (published, taken, cache_of(&storage, &root))
    }

    /// The outcome of [`after_an_ended_publisher`] and what the storage
    /// keeps after it.
    fn cache_after_an_ended_publisher(
        installed: Installed,
        page: &'static str,
        step: Option<Step>,
    ) -> (Outcome, Cache) {
        let (published, _, cache) = after_an_ended_publisher(installed, page, step);
        (published, cache)
    }

    /// The outcome of [`after_an_ended_publisher`] and the inventories of
    /// the site root that it took.
    fn inventories_after_an_ended_publisher(
        installed: Installed,
        page: &'static str,
        step: Option<Step>,
    ) -> (Outcome, u64) {
        let (published, taken, _) = after_an_ended_publisher(installed, page, step);
        (published, taken)
    }

    // After a publisher process under the policy ended once its metadata
    // record was committed, the next publication leaves the storage with an
    // inventory equal to the site root, or with none.
    lets_expect! {
        expect(cache_after_an_ended_publisher(installed, page, step)) as cached_storage_inventory_after_a_publisher_process_that_ended_once_its_metadata_record_was_committed {
            let installed = Installed::BeforeThatPublisherBegan;
            let page = "/page";
            let step = None;
            to keeps_the_inventory_after_removing_the_staged_file { equal((Outcome::Published, Cache::Kept)) }
            when another_page_is_published {
                let page = "/other";
                to keeps_the_inventory_with_what_that_publisher_left { equal((Outcome::Published, Cache::Kept)) }
                when the_admission_fails { let step = Some(Step::Admission); to keeps_no_inventory { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), Cache::Dropped)) } }
            }
            // The lookup of the names ends the publication before it reads
            // an inventory, whatever the page. The publication reads one
            // before it removes a staged file of the page, or else in its
            // admission; a step that ends it after that is a step of
            // `cached_storage_inventory`.
            when the_lookup_of_the_names_fails { let step = Some(Step::Names); to keeps_no_inventory { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), Cache::Dropped)) } }
            // Another page here is `cached_storage_inventory_over_the_names_of_a_page`.
            when the_policy_is_installed_after_that_publisher_ended { let installed = Installed::AfterThatPublisherEnded; to keeps_the_inventory_after_removing_the_staged_file { equal((Outcome::Published, Cache::Kept)) } }
        }
    }

    /// An event in the site root of [`inventories_over`].
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Event {
        /// The publication of `/page` as `new-body` with `201`.
        Published,
        /// That publication, whose step [`Step::Staging`] returns an error.
        FailsAtAStepAfterItsAdmission,
        /// That publication, whose step [`Step::Staging`] panics.
        PanicsAtAStepAfterItsAdmission,
        /// That publication, whose step [`Step::Names`] returns an error.
        FailsAtTheLookupOfItsNames,
        /// The publication of `/broken`, whose metadata record is a
        /// directory that holds a file, so that its removal fails.
        FailsAtAnOperationAfterItsAdmission,
        /// The publication of `/page` with a body of more bytes than the
        /// limit of the policy.
        RefusedByTheLimits,
        /// A second storage of the policy, opened as another process opens
        /// it, is installed and publishes `/other`.
        PublishedThroughAnotherStorage,
    }

    /// In a fresh site root, under a policy whose limit of logical file
    /// bytes is 4096, installed after the record of `/broken` if an event
    /// publishes it, the events of `events` in order: for each, the
    /// inventories of the site root that it took and how far it moved the
    /// publication generation of the control record.
    async fn inventories_over(events: Vec<Event>) -> Vec<(u64, u64)> {
        let root = TempRoot::new("static_publication_inventories");
        let options = options(&root);
        if events.contains(&Event::FailsAtAnOperationAfterItsAdmission) {
            let record = root.join(metadata_name(Path::new("broken.html")));
            fs::create_dir_all(&record).expect("the record of the fixture");
            fs::write(record.join("entry"), "ENTRY").expect("the entry of the fixture");
        }
        let limits = StaticStorageLimits::new().with_logical_file_bytes(4096);
        let policy = StaticRoutePolicy::open(&*root, limits, StaticWorkLimits::new())
            .await
            .expect("the policy installs");
        let file = static_path(&options, "/page").expect("the fixture names a page");
        let generation = || storage::generation(&root).expect("the generation");
        let mut observed = Vec::new();
        for event in &events {
            let before = generation();
            let inventories = crate::tests::inventories_of(&root);
            let armed = match event {
                Event::FailsAtAStepAfterItsAdmission => {
                    Some((Step::Staging, BlockingAction::Fail(io::ErrorKind::Other)))
                }
                Event::PanicsAtAStepAfterItsAdmission => Some((
                    Step::Staging,
                    BlockingAction::Run(Box::new(|| {
                        std::panic::resume_unwind(Box::new("the step panics"))
                    })),
                )),
                Event::FailsAtTheLookupOfItsNames => {
                    Some((Step::Names, BlockingAction::Fail(io::ErrorKind::Other)))
                }
                _ => None,
            }
            .map(|(step, action)| {
                arm_blocking(BlockingStep::Publication(step), Key::path(&file), action)
            });
            let (page, body) = match event {
                Event::FailsAtAnOperationAfterItsAdmission => ("/broken", "new-body".to_owned()),
                Event::RefusedByTheLimits => ("/page", "x".repeat(8192)),
                Event::PublishedThroughAnotherStorage => ("/other", "other-body".to_owned()),
                _ => ("/page", "new-body".to_owned()),
            };
            if let Event::PublishedThroughAnotherStorage = event {
                let theirs =
                    policy::installed(&root, limits, true).expect("the second storage installs");
                let artifact = ArtifactPath::parse(page).expect("the fixture names a page");
                publication::publish(
                    storage::Publisher::Bound(&theirs),
                    &artifact,
                    &root.join("other.html"),
                    &body,
                    &crate::response::ResponseParts::default(),
                )
                .expect("the publication through the second storage");
            } else {
                let _ = write_at_site_root(
                    &options,
                    with_status(StatusCode::CREATED),
                    page.into(),
                    body,
                    Some(policy.clone()),
                    None,
                )
                .await;
            }
            drop(armed);
            observed.push((inventories.passes(), generation() - before));
        }
        observed
    }

    lets_expect! {
        expect(support::runtime::run(move || inventories_over(events.clone()))) as inventories_of_a_publication_under_a_policy {
            when it_follows_the_installation { let events = vec![Event::Published]; to takes_none { equal(vec![(0, 2)]) } }
            when it_follows_a_publication { let events = vec![Event::Published, Event::Published]; to takes_none { equal(vec![(0, 2), (0, 2)]) } }
            when it_follows_a_publication_that_failed_at_a_step_after_its_admission { let events = vec![Event::FailsAtAStepAfterItsAdmission, Event::Published]; to takes_none { equal(vec![(0, 2), (0, 2)]) } }
            when it_follows_a_publication_whose_operation_failed_after_its_admission { let events = vec![Event::FailsAtAnOperationAfterItsAdmission, Event::Published]; to takes_one { equal(vec![(0, 2), (1, 2)]) } }
            when it_follows_a_publication_that_panicked_after_its_admission { let events = vec![Event::PanicsAtAStepAfterItsAdmission, Event::Published]; to takes_one { equal(vec![(0, 1), (1, 2)]) } }
            when it_follows_a_publication_that_failed_at_the_lookup_of_its_names { let events = vec![Event::FailsAtTheLookupOfItsNames, Event::Published]; to takes_none_after_one_that_did_not_move_the_generation { equal(vec![(0, 0), (0, 2)]) } }
            when it_follows_a_publication_refused_by_the_limits { let events = vec![Event::RefusedByTheLimits, Event::Published]; to takes_none_after_one_that_did_not_move_the_generation { equal(vec![(0, 0), (0, 2)]) } }
            when it_follows_a_refusal_by_the_limits_that_took_an_inventory { let events = vec![Event::PanicsAtAStepAfterItsAdmission, Event::RefusedByTheLimits, Event::Published]; to takes_the_inventory_that_the_refusal_took { equal(vec![(0, 1), (1, 0), (0, 2)]) } }
            when it_follows_a_publication_through_another_storage { let events = vec![Event::PublishedThroughAnotherStorage, Event::Published]; to takes_one { equal(vec![(1, 2), (1, 2)]) } }
        }
    }

    // After a publisher process under the policy ended once its metadata
    // record was committed, the next publication takes one inventory of the
    // site root unless the storage keeps one at the generation it left.
    lets_expect! {
        expect(inventories_after_an_ended_publisher(installed, page, step)) as inventories_of_a_publication_after_a_publisher_process_that_ended_once_its_metadata_record_was_committed {
            let installed = Installed::BeforeThatPublisherBegan;
            let page = "/page";
            let step = None;
            to takes_one { equal((Outcome::Published, 1)) }
            // The publication reads an inventory before it removes a staged
            // file of the page, or else in its admission. The steps below end
            // it before both reads; for `/page`, at the removal of its staged
            // file and after it; and after both. `/other` has no staged file,
            // so its publication does not take `Step::Reclaim`. The steps
            // after `Step::Staging` read none, as it reads none.
            when the_lookup_of_the_names_fails { let step = Some(Step::Names); to takes_none { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 0)) } }
            when the_removal_of_the_staged_file_fails { let step = Some(Step::Reclaim); to takes_one_before_it { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 1)) } }
            when the_admission_fails { let step = Some(Step::Admission); to takes_one { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 1)) } }
            when the_staging_fails { let step = Some(Step::Staging); to takes_one { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 1)) } }
            when another_page_is_published {
                let page = "/other";
                to takes_one { equal((Outcome::Published, 1)) }
                when the_lookup_of_the_names_fails { let step = Some(Step::Names); to takes_none { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 0)) } }
                when the_admission_fails { let step = Some(Step::Admission); to takes_none { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 0)) } }
                when the_staging_fails { let step = Some(Step::Staging); to takes_one { equal((Outcome::Failed(IoValue::armed(io::ErrorKind::Other)), 1)) } }
            }
            // Here the storage keeps the inventory of the generation that the
            // record carries, so the whole publication takes none, and one that
            // a step ends takes only its steps up to that one; another page
            // here is `it_follows_the_installation`.
            when the_policy_is_installed_after_that_publisher_ended { let installed = Installed::AfterThatPublisherEnded; to takes_none { equal((Outcome::Published, 0)) } }
        }
    }
}

/// What a publication that one of its steps after the staging ends reports
/// of the files that it staged and does not rename into place, by whether the
/// directory of the page lets it remove them.
#[cfg(all(test, unix))]
mod staged_files_left {
    use super::*;
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    use crate::static_routes::PublicationStep as Step;
    use crate::tests::diagnostic_sites::{Reached, diagnosed};

    /// The staging name of the HTML of `page.html`: the SHA-256 digest of
    /// `page.html` between `.leptos-` and `.tmp`.
    const HTML_STAGING: &str =
        ".leptos-f2df9ef3a841d0bedc8043a847f93d51c2130ff2ab46f9d4c3750ebea994d365.tmp";
    /// The staging name of the metadata of `page.html`: the SHA-256 digest of
    /// `.leptos-static-metadata/page.html` between `.leptos-` and `.tmp`.
    const METADATA_STAGING: &str =
        ".leptos-e6a6c17930d925dad81e0f4ab83a672fee9be1e3421d58c7d0dcfaf54c32ad33.tmp";

    /// The steps after the staging, in the order the publication takes them
    /// in a site root without a metadata directory.
    const STEPS: [Step; 5] = [
        Step::LockAndMetadataDirectory,
        Step::MetadataDirectoryMade,
        Step::MetadataRename,
        Step::MetadataSync,
        Step::HtmlRename,
    ];

    /// What the directory of the page lets the publication do from the
    /// start of the step on.
    #[derive(Clone, Copy, Debug)]
    enum Directory {
        /// Make, rename and remove entries.
        AcceptsChanges,
        /// None of these: its mode is `0o555`.
        RefusesChanges,
    }

    /// How the step ends.
    #[derive(Clone, Copy, Debug)]
    enum Ends {
        /// With an I/O error of the kind `Other`, before its action.
        WithAnError,
        /// With a panic, before its action.
        WithAPanic,
        /// As its own action ends.
        ThroughItsAction,
    }

    #[derive(Clone, Copy, Debug)]
    struct Case {
        step: Step,
        ends: Ends,
        directory: Directory,
    }

    /// In a fresh site root, the publication of `/pages/page` without a
    /// policy whose `step` ends as `ends` says, with `pages` as `directory`
    /// says from that step on: how it ended and the staged files in `pages`
    /// once `pages` accepts changes again, with the site root as the varying
    /// text of its diagnostics.
    fn publication_at(case: Case) -> Reached {
        let Case {
            step,
            ends,
            directory,
        } = case;
        let root = TempRoot::new("staged_files_left");
        let pages = root.join("pages");
        let file = pages.join("page.html");
        let site = crate::fs_boundary::SiteRoot::existing(&root).expect("the site root resolves");
        let artifact = ArtifactPath::parse("/pages/page").expect("the fixture names a page");
        let refused = pages.clone();
        let action = BlockingAction::Run(Box::new(move || {
            if let Directory::RefusesChanges = directory {
                crate::tests::support::mode::set(&refused, 0o555)?;
            }
            match ends {
                Ends::WithAnError => Err(crate::checkpoint::failure(io::ErrorKind::Other)),
                Ends::WithAPanic => std::panic::resume_unwind(Box::new("the step panics")),
                Ends::ThroughItsAction => Ok(()),
            }
        }));
        let armed = arm_blocking(BlockingStep::Publication(step), Key::path(&file), action);
        let published = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::static_routes::publication::publish(
                crate::static_routes::storage::Publisher::Unbound(&site),
                &artifact,
                &file,
                "body",
                &crate::response::ResponseParts::default(),
            )
        }));
        drop(armed);
        crate::tests::support::mode::set(&pages, 0o755)
            .expect("the directory of the page accepts changes again");
        let outcome = match published {
            Ok(Ok(())) => "published".to_owned(),
            Ok(Err(StaticStorageError::Io(error))) => failed_with(&IoValue::of(&error)),
            Ok(Err(error)) => panic!("the publication failed outside I/O: {error}"),
            Err(payload) => {
                drop(payload);
                "panicked".to_owned()
            }
        };
        let mut left = fs::read_dir(&pages)
            .expect("the directory of the page lists")
            .map(|entry| {
                entry
                    .expect("an entry of the directory of the page")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.ends_with(".tmp"))
            .collect::<Vec<_>>();
        left.sort();
        Reached {
            outcome: format!("{outcome}, left {left:?}"),
            varying: Some(root.to_string_lossy().into_owned()),
        }
    }

    /// The diagnostics of [`publication_at`] at each of [`STEPS`], in the order
    /// of their text, and its outcome.
    fn at_each_step(directory: Directory, ends: Ends) -> Vec<(Vec<String>, Option<String>)> {
        let cases = STEPS.map(|step| Case {
            step,
            ends,
            directory,
        });
        cases
            .iter()
            .map(|case| {
                let (mut diagnostics, outcome) = diagnosed(&cases, *case, publication_at);
                diagnostics.sort();
                (diagnostics, outcome)
            })
            .collect()
    }

    /// The outcome of a publication that failed with `error`.
    fn failed_with(error: &IoValue) -> String {
        format!("failed with {error:?}")
    }

    /// The outcome of a publication whose step failed as
    /// [`Ends::WithAnError`] says.
    fn failed() -> String {
        failed_with(&IoValue::armed(io::ErrorKind::Other))
    }

    /// The outcome of a publication whose operation the directory of the
    /// page refused.
    fn denied() -> String {
        failed_with(&IoValue::os(rustix::io::Errno::ACCESS))
    }

    /// The warning about the staged file `staging` that cannot be removed.
    fn warning(staging: &str) -> String {
        format!(
            "warning: cannot remove {staging} beside the static page <root>/pages/page.html, a temporary file that its publication staged: Permission denied (os error 13)"
        )
    }

    /// A publication that ended as `outcome` says, left the staged files
    /// `left` and wrote `diagnostics`.
    fn ended(
        outcome: &str,
        left: &[&str],
        diagnostics: Vec<String>,
    ) -> (Vec<String>, Option<String>) {
        (diagnostics, Some(format!("{outcome}, left {left:?}")))
    }

    /// A publication that ended with `outcome` and removed its staged files.
    fn removed(outcome: &str) -> (Vec<String>, Option<String>) {
        ended(outcome, &[], vec![])
    }

    /// A publication that ended with `outcome` before it renamed either
    /// staged file into place, and could remove neither.
    fn both_left(outcome: &str) -> (Vec<String>, Option<String>) {
        ended(
            outcome,
            &[METADATA_STAGING, HTML_STAGING],
            vec![warning(METADATA_STAGING), warning(HTML_STAGING)],
        )
    }

    /// A publication that ended with `outcome` after it renamed the metadata
    /// record into place, and could not remove the staged HTML.
    fn html_left(outcome: &str) -> (Vec<String>, Option<String>) {
        ended(outcome, &[HTML_STAGING], vec![warning(HTML_STAGING)])
    }

    // Each leaf is a table over the steps after the staging, in the order of
    // `STEPS`; the metadata record is in place from `MetadataSync` on.
    lets_expect! {
        expect(at_each_step(directory, ends)) as a_publication_that_a_step_after_its_staging_ends {
            let directory = Directory::AcceptsChanges;
            let ends = Ends::WithAnError;
            to fails_after_removing_its_staged_files_and_reports_nothing {
                equal(vec![removed(&failed()), removed(&failed()), removed(&failed()), removed(&failed()), removed(&failed())])
            }
            when the_step_panics {
                let ends = Ends::WithAPanic;
                to stops_after_removing_its_staged_files_and_reports_nothing {
                    equal(vec![removed("panicked"), removed("panicked"), removed("panicked"), removed("panicked"), removed("panicked")])
                }
            }
            when the_step_takes_its_action {
                let ends = Ends::ThroughItsAction;
                to publishes_the_page_and_reports_nothing {
                    equal(vec![removed("published"), removed("published"), removed("published"), removed("published"), removed("published")])
                }
            }
            when the_directory_of_the_page_refuses_changes_from_that_step_on {
                let directory = Directory::RefusesChanges;
                to fails_and_reports_each_staged_file_that_it_cannot_remove {
                    equal(vec![both_left(&failed()), both_left(&failed()), both_left(&failed()), html_left(&failed()), html_left(&failed())])
                }
                when the_step_panics {
                    let ends = Ends::WithAPanic;
                    to stops_and_reports_each_staged_file_that_it_cannot_remove {
                        equal(vec![both_left("panicked"), both_left("panicked"), both_left("panicked"), html_left("panicked"), html_left("panicked")])
                    }
                }
                when the_step_takes_its_action {
                    let ends = Ends::ThroughItsAction;
                    to fails_with_the_refusal_of_its_operation_and_reports_each_staged_file_that_it_cannot_remove {
                        equal(vec![both_left(&denied()), both_left(&denied()), both_left(&denied()), html_left(&denied()), html_left(&denied())])
                    }
                }
            }
        }
    }
}
