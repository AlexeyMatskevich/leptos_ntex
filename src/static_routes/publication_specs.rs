//! The publication of a static page and the read of the page it stored, by
//! what the name of the page and its directories hold before.

use super::*;
use crate::tests::{run_ntex, temp_site_root};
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

/// The kind of the filesystem error that a publication failed with; `None`
/// for a failure of another kind.
fn io_kind(error: StaticPolicyError) -> Option<io::ErrorKind> {
    match error {
        StaticPolicyError::Storage(StaticStorageError::Io(error)) => Some(error.kind()),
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
    published: Result<(), Option<io::ErrorKind>>,
    stored: Page,
    stray_entries: Result<usize, io::ErrorKind>,
    directory_kept: bool,
}

async fn publication(before: Before) -> Publication {
    let root = temp_site_root("static_publication");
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
    let published = publish(
        &options,
        with_status(StatusCode::CREATED),
        page,
        "new-body".into(),
    )
    .await
    .map_err(io_kind);
    let dir = file.parent().expect("a page file is in a directory");
    Publication {
        published,
        stored: stored(&root, &file),
        stray_entries: stray_entries(dir),
        directory_kept: file.is_dir(),
    }
}

lets_expect! {
    expect(run_ntex(publication(before))) as the_publication_of_a_static_page {
        let before = Before::Nothing;
        to stores_the_body_with_its_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
        to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        when the_directories_of_the_page_are_missing {
            let before = Before::MissingDirectories;
            to creates_them_inside_the_root_and_stores_the_page { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
        when an_earlier_page_is_stored {
            let before = Before::EarlierPage;
            to replaces_its_body_and_status { have(published) equal(Ok(())), have(stored) equal(Ok(("new-body".to_owned(), Some(StatusCode::CREATED)))) }
            to leaves_no_staged_file { have(stray_entries) equal(Ok(0_usize)) }
        }
        when a_directory_has_the_name_of_the_page {
            let before = Before::Directory;
            to refuses_the_publication { have(published) be_err }
            to keeps_the_directory { have(directory_kept) be_true }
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
    let parent = temp_site_root("static_read");
    let root = parent.join("site");
    let file = root.join("page.html");
    if !matches!(on_disk, OnDisk::NoSiteRoot) {
        fs::create_dir(&root).expect("the site root of the fixture");
    }
    match on_disk {
        OnDisk::Published => {
            let options = options(&root);
            run_ntex(async move {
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

    #[derive(Debug)]
    struct Escape {
        published: Result<(), Option<io::ErrorKind>>,
        created_outside: bool,
        read_outside: Page,
    }

    /// A publication of `/escape/new/deep/page` and a read of the page
    /// `/escape/secret`, where `escape` in the site root is a symlink to a
    /// directory outside it that holds `secret.html`.
    async fn through_an_escaping_symlink() -> Escape {
        let parent = temp_site_root("static_publication_escape");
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
        .map_err(io_kind);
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

    /// Where the publication of `/page` put the page, or the installation
    /// of a policy its control file: the entry of the row.
    #[derive(Debug, PartialEq)]
    struct Landing {
        /// The outcome of the publication or of the installation.
        published: Result<(), Option<io::ErrorKind>>,
        /// The directory that was at the path when the fixture took the
        /// site root holds the entry.
        in_the_first_directory: bool,
        /// The entry is at the path of the site root.
        at_the_path: bool,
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
        let parent = temp_site_root("static_publication_root");
        let (site, first) = site_root(&parent, since);
        let held = crate::fs_boundary::SiteRoot::resolve(&site).expect("the site root resolves");
        let policy = match publisher {
            Publisher::WithoutAPolicy => None,
            Publisher::UnderThePolicy => Some(
                StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                    .await
                    .expect("the policy installs"),
            ),
        };
        let first = change(&parent, &site, first, since);
        let published = write_static_route_managed(
            &options(&site),
            None,
            "/page".into(),
            "PAGE".into(),
            policy,
            None,
        )
        .await
        .map_err(io_kind);
        drop(held);
        Landing {
            published,
            in_the_first_directory: first.join("page.html").is_file(),
            at_the_path: site.join("page.html").is_file(),
        }
    }

    /// The installation of a policy for the site root after it changed as
    /// `since` says, and where its control file is.
    async fn installation_into(since: Since) -> Landing {
        const CONTROL: &str = ".leptos-static-policy.lock";
        let parent = temp_site_root("static_installation_root");
        let (site, first) = site_root(&parent, since);
        let held = crate::fs_boundary::SiteRoot::resolve(&site).expect("the site root resolves");
        let first = change(&parent, &site, first, since);
        let installed =
            StaticRoutePolicy::open(&site, StaticStorageLimits::new(), StaticWorkLimits::new())
                .await
                .map(drop)
                .map_err(io_kind);
        drop(held);
        Landing {
            published: installed,
            in_the_first_directory: first.join(CONTROL).is_file(),
            at_the_path: site.join(CONTROL).is_file(),
        }
    }

    lets_expect! {
        expect(run_ntex(publication_into(publisher, since))) as the_publication_root {
            let since = Since::Nothing;
            when the_publisher_has_no_policy {
                let publisher = Publisher::WithoutAPolicy;
                to publishes_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true }) }
                when the_directory_is_replaced {
                    let since = Since::Replaced;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
                }
                when the_directory_is_removed {
                    let since = Since::Removed;
                    to fails_without_making_a_directory_at_the_path { equal(Landing { published: Err(Some(io::ErrorKind::NotFound)), in_the_first_directory: false, at_the_path: false }) }
                }
                when the_root_symlink_is_repointed {
                    let since = Since::Repointed;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
                }
            }
            when the_publisher_is_under_the_policy {
                let publisher = Publisher::UnderThePolicy;
                to publishes_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true }) }
                when the_directory_is_replaced {
                    let since = Since::Replaced;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
                }
                when the_directory_is_removed {
                    let since = Since::Removed;
                    to fails_without_making_a_directory_at_the_path { equal(Landing { published: Err(Some(io::ErrorKind::NotFound)), in_the_first_directory: false, at_the_path: false }) }
                }
                when the_root_symlink_is_repointed {
                    let since = Since::Repointed;
                    to publishes_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
                }
            }
        }
    }

    lets_expect! {
        expect(run_ntex(installation_into(since))) as the_installation_root {
            let since = Since::Nothing;
            to installs_into_the_site_root { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: true }) }
            when the_directory_is_replaced {
                let since = Since::Replaced;
                to installs_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
            }
            when the_directory_is_removed {
                let since = Since::Removed;
                to fails_and_installs_nothing_at_the_path { equal(Landing { published: Err(Some(io::ErrorKind::NotFound)), in_the_first_directory: false, at_the_path: false }) }
            }
            when the_root_symlink_is_repointed {
                let since = Since::Repointed;
                to installs_into_the_first_directory { equal(Landing { published: Ok(()), in_the_first_directory: true, at_the_path: false }) }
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
        published: Result<(), Option<io::ErrorKind>>,
        /// `page.html` is in the directory that the path of the page names,
        /// with `c` followed to its target.
        at_the_target: bool,
        /// The number of entries of the directory outside the site root.
        outside: Result<usize, io::ErrorKind>,
    }

    async fn placement(publisher: Publisher, component: Component, below: Below) -> Placement {
        let parent = temp_site_root("static_publication_component");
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
        let published = write_static_route_managed(
            &options(&site),
            None,
            route.into(),
            "PAGE".into(),
            policy,
            None,
        )
        .await
        .map_err(io_kind);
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

    fn denied() -> Placement {
        Placement {
            published: Err(Some(io::ErrorKind::PermissionDenied)),
            at_the_target: false,
            outside: Ok(0),
        }
    }

    lets_expect! {
        expect(run_ntex(placement(publisher, component, below))) as the_directory_of_a_published_page {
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
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied()) } }
                }
                when it_is_an_absolute_symlink_out_of_the_root {
                    let component = Component::AbsoluteLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied()) } }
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
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied()) } }
                }
                when it_is_an_absolute_symlink_out_of_the_root {
                    let component = Component::AbsoluteLinkOutOfTheRoot;
                    to refuses_as_denied_and_writes_nothing_outside { equal(denied()) }
                    when the_page_is_in_a_missing_directory_below_it { let below = Below::InAMissingDirectory; to refuses_as_denied_and_writes_nothing_outside { equal(denied()) } }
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
        let site = temp_site_root("static_publication_managed_ancestry");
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
        let published = write_static_route_managed(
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
        expect(run_ntex(admission(managed, reach, below))) as a_page_published_without_a_policy_into_the_directory_d {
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
        let parent = temp_site_root("static_publication_ancestor");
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
        expect(run_ntex(probes_above_the_root(page))) as a_publication_without_a_policy {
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
        expect(run_ntex(through_an_escaping_symlink())) as a_page_behind_a_symlink_that_leaves_the_root {
            to refuses_the_publication_as_denied { have(published) equal(Err(Some(io::ErrorKind::PermissionDenied))) }
            to creates_no_directory_outside_the_root { have(created_outside) be_false }
            to refuses_the_read_as_denied { have(read_outside) equal(Err(io::ErrorKind::PermissionDenied)) }
        }
    }
}
