use super::*;
use crate::tests::support::root::TempRoot;
use lets_expect::lets_expect;

/// The staging name of the HTML of `page.html`: the SHA-256 digest of
/// `page.html` between `.leptos-` and `.tmp`.
const PAGE_STAGING_NAME: &str =
    ".leptos-f2df9ef3a841d0bedc8043a847f93d51c2130ff2ab46f9d4c3750ebea994d365.tmp";
/// The staging name of the metadata of `page.html`: the SHA-256 digest of
/// `.leptos-static-metadata/page.html` between `.leptos-` and `.tmp`.
const METADATA_STAGING_NAME: &str =
    ".leptos-e6a6c17930d925dad81e0f4ab83a672fee9be1e3421d58c7d0dcfaf54c32ad33.tmp";

// The number is the first byte of the SHA-256 digest of the name of the page
// file modulo 32: 0xf2 for `page.html` and 0x67 for `other.html`.
lets_expect! {
    expect(lock_name(Path::new(page_file))) as the_name_of_the_lock_file_of_a_page_file {
        let page_file = "page.html";
        to is_numbered_by_the_digest_of_its_name { equal(PathBuf::from(".leptos-static-18.lock")) }
        when the_number_has_one_digit {
            let page_file = "other.html";
            to is_padded_to_two_digits { equal(PathBuf::from(".leptos-static-07.lock")) }
        }
    }
}

/// What staging the HTML of `page.html` leaves when its staging name holds a
/// symlink to a file outside the root.
#[derive(Debug, PartialEq)]
struct ForeignEntry {
    /// What staging returned.
    staged: Result<(), io::ErrorKind>,
    /// The content of the file outside the root.
    outside: String,
    /// Whether the staging name still holds the symlink.
    symlink_kept: bool,
}

fn occupied_temporary() -> ForeignEntry {
    let root = TempRoot::new("occupied_temp_contract");
    let outside = root.join("outside.txt");
    fs::write(&outside, "UNRELATED").unwrap();
    let name = PathBuf::from(PAGE_STAGING_NAME);
    std::os::unix::fs::symlink(&outside, root.join(&name)).unwrap();
    let dir =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let ledger = storage::Ledger::new();
    let lock = ScratchLock::acquire(
        crate::fs_boundary::Reached::Opened(dir),
        Path::new("page.html"),
        &root.join("page.html"),
        &ledger,
    )
    .unwrap();
    let result = lock
        .stage(Part::Html, b"RENDER")
        .map(drop)
        .map_err(|error| error.kind());
    ForeignEntry {
        staged: result,
        outside: fs::read_to_string(&outside).unwrap(),
        symlink_kept: fs::symlink_metadata(root.join(name))
            .is_ok_and(|meta| meta.file_type().is_symlink()),
    }
}
lets_expect! {
    expect(occupied_temporary()) as the_preexisting_temporary_entry {
        to does_not_modify_or_remove_a_foreign_entry { equal(ForeignEntry { staged: Err(io::ErrorKind::AlreadyExists), outside: "UNRELATED".to_owned(), symlink_kept: true }) }
    }
}

/// An entry under the staging name of a file of `page.html` before that
/// file is staged.
#[derive(Clone, Copy, Debug)]
enum Occupant {
    Nothing,
    Remnant,
    HardLinkOfAnotherFile,
    RemnantOfAnEarlierVersion,
    Directory,
    Fifo,
}
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    File,
    Directory,
    Fifo,
}
#[derive(Debug)]
struct StagingOverOccupant {
    /// The bytes under the staging name while the staged file lives, or
    /// the error of staging.
    staged: Result<String, io::ErrorKind>,
    /// The bytes of the other file of the fixture: the other name of a
    /// hard-linked occupant, or the file that an earlier version staged.
    other_name: Option<String>,
    /// The entry under the staging name once staging has ended.
    left: Option<Kind>,
}
fn staging_over(part: Part, occupant: Occupant) -> StagingOverOccupant {
    let root = TempRoot::new("staging_over_occupant");
    let staging_name = match part {
        Part::Html => PAGE_STAGING_NAME,
        Part::Metadata => METADATA_STAGING_NAME,
    };
    let staging = root.join(staging_name);
    let other = match occupant {
        // 0.8.0 appended its process identifier and a counter.
        Occupant::RemnantOfAnEarlierVersion => root.join(format!("{staging_name}.4242.0")),
        _ => root.join("other.txt"),
    };
    match occupant {
        Occupant::Nothing => {}
        Occupant::Remnant => fs::write(&staging, "STALE").unwrap(),
        Occupant::HardLinkOfAnotherFile => {
            fs::write(&other, "UNRELATED").unwrap();
            fs::hard_link(&other, &staging).unwrap();
        }
        Occupant::RemnantOfAnEarlierVersion => fs::write(&other, "STALE").unwrap(),
        Occupant::Directory => fs::create_dir(&staging).unwrap(),
        Occupant::Fifo => crate::tests::support::fifo::fifo(&staging, 0o600),
    }
    let dir =
        cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority()).unwrap();
    let ledger = storage::Ledger::new();
    let lock = ScratchLock::acquire(
        crate::fs_boundary::Reached::Opened(dir),
        Path::new("page.html"),
        &root.join("page.html"),
        &ledger,
    )
    .unwrap();
    let staged = lock
        .stage(part, b"RENDER")
        .and_then(|staged| {
            let bytes = fs::read_to_string(&staging);
            drop(staged);
            bytes
        })
        .map_err(|error| error.kind());
    let left = fs::symlink_metadata(&staging).ok().map(|metadata| {
        use std::os::unix::fs::FileTypeExt;
        match metadata.file_type() {
            kind if kind.is_dir() => Kind::Directory,
            kind if kind.is_fifo() => Kind::Fifo,
            _ => Kind::File,
        }
    });
    StagingOverOccupant {
        staged,
        other_name: fs::read_to_string(&other).ok(),
        left,
    }
}
lets_expect! {
    expect(crate::tests::support::blocking::bounded("the staging of a file of a page", move || staging_over(part, occupant))) as the_staging_name_of_a_page {
        let part = Part::Html;
        let occupant = Occupant::Nothing;
        to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
        to is_removed_with_the_staged_file { have(left) equal(None) }
        when a_remnant_of_an_earlier_holder_is_there {
            let occupant = Occupant::Remnant;
            to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to is_removed_with_the_staged_file { have(left) equal(None) }
        }
        when the_remnant_is_a_hard_link_of_another_file {
            let occupant = Occupant::HardLinkOfAnotherFile;
            to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to leaves_the_other_file_unchanged { have(other_name) equal(Some("UNRELATED".to_owned())) }
        }
        when a_file_that_0_8_0_staged_is_beside_it {
            let occupant = Occupant::RemnantOfAnEarlierVersion;
            to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to leaves_the_file_of_0_8_0 { have(other_name) equal(Some("STALE".to_owned())) }
        }
        when a_directory_is_there {
            let occupant = Occupant::Directory;
            to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
            to keeps_the_directory { have(left) equal(Some(Kind::Directory)) }
        }
        when a_fifo_is_there {
            let occupant = Occupant::Fifo;
            to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
            to keeps_the_fifo { have(left) equal(Some(Kind::Fifo)) }
        }
        when the_staged_file_is_the_metadata {
            let part = Part::Metadata;
            to holds_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
            to is_removed_with_the_staged_file { have(left) equal(None) }
            when a_remnant_of_an_earlier_holder_is_there {
                let occupant = Occupant::Remnant;
                to is_taken_over_by_the_staged_bytes { have(staged) equal(Ok("RENDER".to_owned())) }
                to is_removed_with_the_staged_file { have(left) equal(None) }
            }
            when a_directory_is_there {
                let occupant = Occupant::Directory;
                to refuses_to_stage { have(staged) equal(Err(io::ErrorKind::AlreadyExists)) }
                to keeps_the_directory { have(left) equal(Some(Kind::Directory)) }
            }
        }
    }
}

/// The staging name of the HTML of `other.html`, another page of the same
/// directory: the SHA-256 digest of `other.html` between `.leptos-` and
/// `.tmp`.
const OTHER_PAGE_STAGING_NAME: &str =
    ".leptos-672d3b0aa81be24bc158aafcf59984192bd1686cb14b7682545ac5cf9d0e6bee.tmp";

/// What an earlier publisher of `page.html` left when it was killed: it
/// stages the HTML first and the metadata second, and publishes the
/// metadata before the HTML, so its HTML is staged whenever anything is.
#[derive(Clone, Copy, Debug)]
enum Left {
    Nothing,
    Html,
    HtmlAndMetadata,
}
/// An entry beside `page.html` that its publication does not own.
#[derive(Clone, Copy, Debug)]
enum Beside {
    Nothing,
    RemnantOfAnotherPage,
    HiddenFileOfNoPublisher,
}
#[derive(Debug)]
struct PublicationAfterAKilledPublisher {
    /// The outcome of the next publication of `page.html` in that process.
    published: Result<(), StaticStorageError>,
    /// The staging names of `page.html` still in its directory afterwards.
    staging_of_the_page: usize,
    /// Whether the entry beside the page is still there afterwards.
    kept_beside: bool,
    /// The number of entries in the site root afterwards.
    entries_in_the_root: usize,
}
/// A publisher of `page.html` was killed after staging: its scratch lock
/// file and 17-byte staged files are in the site root when a process opens
/// a policy with `limits` and publishes the 7-byte page `written`. With
/// [`Left::Nothing`], the site root holds only the entry `beside`.
fn after_a_killed_publisher(
    left: Left,
    beside: Beside,
    limits: StaticStorageLimits,
) -> PublicationAfterAKilledPublisher {
    let root = TempRoot::new("staging_after_a_killed_publisher");
    if !matches!(left, Left::Nothing) {
        fs::write(root.join(lock_name(Path::new("page.html"))), b"").unwrap();
        fs::write(root.join(PAGE_STAGING_NAME), [0; 17]).unwrap();
    }
    if matches!(left, Left::HtmlAndMetadata) {
        fs::write(root.join(METADATA_STAGING_NAME), [0; 17]).unwrap();
    }
    let beside = match beside {
        Beside::Nothing => None,
        Beside::RemnantOfAnotherPage => Some(root.join(OTHER_PAGE_STAGING_NAME)),
        Beside::HiddenFileOfNoPublisher => Some(root.join(".leptos-unrelated")),
    };
    if let Some(beside) = &beside {
        fs::write(beside, [0; 17]).unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("staging_after_a_killed_publisher")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let site = root.to_path_buf();
    let published = crate::tests::support::runtime::run(move || async move {
        let policy = StaticRoutePolicy::open(&site, limits, StaticWorkLimits::new())
            .await
            .unwrap();
        write_at_site_root(
            &options,
            None,
            "/page".into(),
            "written".into(),
            Some(policy),
            None,
        )
        .await
    })
    .map_err(|error| match error {
        StaticPolicyError::Storage(error) => error,
        other => panic!("the publication failed outside storage: {other}"),
    });
    let staging_of_the_page = [PAGE_STAGING_NAME, METADATA_STAGING_NAME]
        .into_iter()
        .filter(|name| fs::symlink_metadata(root.join(name)).is_ok())
        .count();
    PublicationAfterAKilledPublisher {
        published,
        staging_of_the_page,
        kept_beside: beside.is_none_or(|beside| fs::symlink_metadata(beside).is_ok()),
        entries_in_the_root: fs::read_dir(&*root).unwrap().count(),
    }
}
fn entries(limit: u64) -> StaticStorageLimits {
    StaticStorageLimits::new().with_namespace_entries(limit)
}
fn bytes(limit: u64) -> StaticStorageLimits {
    StaticStorageLimits::new().with_logical_file_bytes(limit)
}
fn exceeded(resource: &'static str, limit: u64, required: u64) -> Result<(), StaticStorageError> {
    Err(StaticStorageError::LimitExceeded {
        resource,
        limit,
        required,
    })
}
// The peak of the publication of `page.html` in a site root that holds no
// other entry: six entries, which are the control file, the scratch and
// publication locks, the metadata directory and the two staged files, and
// 125 bytes, which are the 40-byte control record, the 7-byte HTML and its
// 78-byte metadata. An entry beside the page adds one entry.
lets_expect! {
    expect(after_a_killed_publisher(left, beside, limits)) as a_publication_after_a_publisher_killed_after_staging {
        let left = Left::Html;
        let beside = Beside::Nothing;
        let limits = entries(6);
        to publishes_the_page_at_the_peak_of_its_own_files { have(published) equal(Ok(())) }
        to leaves_no_staging_entry_of_the_page { have(staging_of_the_page) equal(0) }
        when one_entry_is_missing {
            let limits = entries(5);
            to refuses_the_peak_of_its_own_files { have(published) equal(exceeded("namespace entries", 5, 6)) }
            to removes_the_staged_files_all_the_same { have(staging_of_the_page) equal(0) }
        }
        when bytes_are_bounded {
            let limits = bytes(125);
            to publishes_the_page_at_the_peak_of_its_own_files { have(published) equal(Ok(())) }
            to leaves_no_staging_entry_of_the_page { have(staging_of_the_page) equal(0) }
            when one_byte_is_missing {
                let limits = bytes(124);
                to refuses_the_peak_of_its_own_files { have(published) equal(exceeded("logical file bytes", 124, 125)) }
                to removes_the_staged_files_all_the_same { have(staging_of_the_page) equal(0) }
            }
        }
        when the_metadata_was_staged_too {
            let left = Left::HtmlAndMetadata;
            to publishes_the_page_at_the_peak_of_its_own_files { have(published) equal(Ok(())) }
            to leaves_no_staging_entry_of_the_page { have(staging_of_the_page) equal(0) }
            when one_entry_is_missing {
                let limits = entries(5);
                to refuses_the_peak_of_its_own_files { have(published) equal(exceeded("namespace entries", 5, 6)) }
                to removes_the_staged_files_all_the_same { have(staging_of_the_page) equal(0) }
            }
            when bytes_are_bounded {
                let limits = bytes(125);
                to publishes_the_page_at_the_peak_of_its_own_files { have(published) equal(Ok(())) }
            }
        }
        when nothing_was_left {
            let left = Left::Nothing;
            to publishes_the_page_at_the_peak_of_its_own_files { have(published) equal(Ok(())) }
            when one_entry_is_missing {
                let limits = entries(5);
                to refuses_the_peak_of_its_own_files { have(published) equal(exceeded("namespace entries", 5, 6)) }
                to creates_no_entry { have(entries_in_the_root) equal(1) }
            }
        }
        when a_remnant_of_another_page_is_beside_it {
            let beside = Beside::RemnantOfAnotherPage;
            let limits = entries(7);
            to publishes_the_page_and_counts_the_other_remnant { have(published) equal(Ok(())) }
            to keeps_the_other_remnant { have(kept_beside) equal(true) }
            when one_entry_is_missing {
                let limits = entries(6);
                to refuses_the_peak_with_the_other_remnant { have(published) equal(exceeded("namespace entries", 6, 7)) }
                to keeps_the_other_remnant { have(kept_beside) equal(true) }
            }
        }
        when a_hidden_file_of_no_publisher_is_beside_it {
            let beside = Beside::HiddenFileOfNoPublisher;
            let limits = entries(7);
            to publishes_the_page_and_counts_the_hidden_file { have(published) equal(Ok(())) }
            to keeps_the_hidden_file { have(kept_beside) equal(true) }
            when one_entry_is_missing {
                let limits = entries(6);
                to refuses_the_peak_with_the_hidden_file { have(published) equal(exceeded("namespace entries", 6, 7)) }
                to keeps_the_hidden_file { have(kept_beside) equal(true) }
            }
        }
    }
}

#[derive(Debug)]
struct PublicationIntoAManagedDirectory {
    /// The outcome of the publication.
    published: Result<(), StaticStorageError>,
    /// Whether the staged HTML that a killed publisher left is still there.
    kept_the_staged_file: bool,
}
/// A publisher of `sub/page.html` was killed after staging its HTML, and
/// `sub` is the root of a storage policy. A publisher that no policy binds
/// publishes the page with the parent of `sub` as its site root.
fn unbound_into_a_managed_directory() -> PublicationIntoAManagedDirectory {
    let root = TempRoot::new("staging_into_a_managed_directory");
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join(lock_name(Path::new("page.html"))), b"").unwrap();
    fs::write(sub.join(PAGE_STAGING_NAME), [0; 17]).unwrap();
    let options = LeptosOptions::builder()
        .output_name("staging_into_a_managed_directory")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let managed = sub.clone();
    let published = crate::tests::support::runtime::run(move || async move {
        let _policy = StaticRoutePolicy::open(
            &managed,
            StaticStorageLimits::new(),
            StaticWorkLimits::new(),
        )
        .await
        .unwrap();
        write_at_site_root(
            &options,
            None,
            "/sub/page".into(),
            "written".into(),
            None,
            None,
        )
        .await
    })
    .map_err(|error| match error {
        StaticPolicyError::Storage(error) => error,
        other => panic!("the publication failed outside storage: {other}"),
    });
    PublicationIntoAManagedDirectory {
        published,
        kept_the_staged_file: fs::symlink_metadata(sub.join(PAGE_STAGING_NAME)).is_ok(),
    }
}
lets_expect! {
    expect(unbound_into_a_managed_directory()) as a_publication_that_no_policy_binds_into_a_directory_that_a_policy_manages {
        to is_refused_for_want_of_the_policy { have(published) equal(Err(StaticStorageError::BindingRequired)) }
        to leaves_the_staged_file_of_the_page { have(kept_the_staged_file) equal(true) }
    }
}

/// Restores the permissions of a directory that a fixture made read-only.
struct Writable(PathBuf);
impl Drop for Writable {
    fn drop(&mut self) {
        let _ = crate::tests::support::mode::set(&self.0, 0o755);
    }
}
#[derive(Debug)]
struct PublicationsOverAFixedRemnant {
    /// The error of the first publication, as displayed.
    refused: Option<String>,
    /// Whether the staged HTML is still there after that publication.
    kept_the_staged_file: bool,
    /// The outcome of the next publication of the page in the same process,
    /// once the staged HTML has been removed by hand.
    published_once_removed: Result<(), StaticStorageError>,
}
/// A publisher of `pages/page.html` was killed after staging its HTML, and
/// the directory `pages` no longer lets this process remove entries. A
/// process publishes `pages/page.html` under a policy with `limits`, or
/// without a policy; then `pages` lets it remove entries again, the staged
/// HTML is removed by hand, and the process publishes the page again.
///
/// Once the staged HTML is gone, the peak of that publication is seven
/// entries: the control file, the directory `pages` and the scratch lock of
/// the page, which are there, and the two staged files, the publication
/// lock and the metadata directory.
fn over_a_remnant_that_cannot_be_removed(
    limits: Option<StaticStorageLimits>,
) -> PublicationsOverAFixedRemnant {
    let root = TempRoot::new("staging_over_a_fixed_remnant");
    let pages = root.join("pages");
    fs::create_dir(&pages).unwrap();
    fs::write(pages.join(lock_name(Path::new("page.html"))), b"").unwrap();
    fs::write(pages.join(PAGE_STAGING_NAME), [0; 17]).unwrap();
    crate::tests::support::mode::set(&pages, 0o555).unwrap();
    let _writable = Writable(pages.clone());
    let options = LeptosOptions::builder()
        .output_name("staging_over_a_fixed_remnant")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let site = root.to_path_buf();
    let storage = |error: StaticPolicyError| match error {
        StaticPolicyError::Storage(error) => error,
        other => panic!("the publication failed outside storage: {other}"),
    };
    crate::tests::support::runtime::run(move || async move {
        let policy = match limits {
            Some(limits) => Some(
                StaticRoutePolicy::open(&site, limits, StaticWorkLimits::new())
                    .await
                    .unwrap(),
            ),
            None => None,
        };
        let refused = write_at_site_root(
            &options,
            None,
            "/pages/page".into(),
            "written".into(),
            policy.clone(),
            None,
        )
        .await
        .err()
        .map(|error| storage(error).to_string());
        let kept_the_staged_file = fs::symlink_metadata(pages.join(PAGE_STAGING_NAME)).is_ok();
        crate::tests::support::mode::set(&pages, 0o755).unwrap();
        fs::remove_file(pages.join(PAGE_STAGING_NAME)).unwrap();
        let published_once_removed = write_at_site_root(
            &options,
            None,
            "/pages/page".into(),
            "written".into(),
            policy,
            None,
        )
        .await
        .map_err(storage);
        PublicationsOverAFixedRemnant {
            refused,
            kept_the_staged_file,
            published_once_removed,
        }
    })
}
lets_expect! {
    expect(over_a_remnant_that_cannot_be_removed(limits)) as a_publication_over_a_staged_file_it_cannot_remove {
        let limits = None;
        to fails_with_an_error_that_names_the_staged_file { have(refused) equal(Some(format!("cannot remove {PAGE_STAGING_NAME} beside page.html, a temporary file that an earlier publication of the page left: Permission denied (os error 13)"))) }
        to keeps_the_staged_file { have(kept_the_staged_file) equal(true) }
        to publishes_the_page_once_the_file_is_removed { have(published_once_removed) equal(Ok(())) }
        when a_policy_bounds_the_site {
            let limits = Some(entries(7));
            to fails_with_an_error_that_names_the_staged_file { have(refused) equal(Some(format!("cannot remove {PAGE_STAGING_NAME} beside page.html, a temporary file that an earlier publication of the page left: Permission denied (os error 13)"))) }
            to keeps_the_staged_file { have(kept_the_staged_file) equal(true) }
            to publishes_the_page_at_the_peak_of_its_own_files_once_the_file_is_removed { have(published_once_removed) equal(Ok(())) }
            when one_entry_is_missing {
                let limits = Some(entries(6));
                to fails_with_an_error_that_names_the_staged_file { have(refused) equal(Some(format!("cannot remove {PAGE_STAGING_NAME} beside page.html, a temporary file that an earlier publication of the page left: Permission denied (os error 13)"))) }
                to refuses_the_peak_of_its_own_files_once_the_file_is_removed { have(published_once_removed) equal(exceeded("namespace entries", 6, 7)) }
            }
        }
    }
}
