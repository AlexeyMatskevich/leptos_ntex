use super::*;
use lets_expect::*;
use std::os::unix::fs::{MetadataExt, symlink};

#[derive(Clone, Copy, Debug)]
enum Entry {
    Regular,
    Symlink,
    Hardlinked,
    Missing,
}

#[derive(Clone, Copy, Debug)]
enum Spelling {
    Exact,
    AsciiCase,
    DecomposedUnicode,
}

/// Whether the filesystem under test resolves the alias to the stored entry.
/// Measured on the fixture itself, never assumed from the platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeNames {
    Equivalent,
    Distinct,
}

#[derive(Debug)]
struct Observation {
    names: NativeNames,
    root: Arc<crate::fs_boundary::SiteRoot>,
    stored: &'static str,
    stored_key: StaticWorkKey,
    alias_key: StaticWorkKey,
    other_key: Option<StaticWorkKey>,
    target_key: StaticWorkKey,
}

struct Site {
    _root: crate::tests::TempSiteRoot,
    dir: PathBuf,
}

fn site(seeded: bool) -> Site {
    let root = crate::tests::temp_site_root("static_work_key");
    let dir = root.join("site");
    fs::create_dir(&dir).unwrap();
    if seeded {
        fs::write(dir.join("seed.html"), "seed").unwrap();
    }
    Site { _root: root, dir }
}

fn spellings(spelling: Spelling) -> (&'static str, &'static str) {
    match spelling {
        Spelling::Exact => ("Stored.html", "Stored.html"),
        Spelling::AsciiCase => ("Stored.html", "stored.html"),
        Spelling::DecomposedUnicode => ("caf\u{e9}.html", "cafe\u{301}.html"),
    }
}

fn same_entry(dir: &Path, stored: &str, alias: &str) -> NativeNames {
    let first = fs::symlink_metadata(dir.join(stored)).unwrap();
    match fs::symlink_metadata(dir.join(alias)) {
        Ok(second) if (second.dev(), second.ino()) == (first.dev(), first.ino()) => {
            NativeNames::Equivalent
        }
        Ok(_) => NativeNames::Distinct,
        Err(error) if error.kind() == io::ErrorKind::NotFound => NativeNames::Distinct,
        Err(error) => panic!("native lookup fixture failed: {error}"),
    }
}

/// The page file `name` below the site root.
fn file(name: impl AsRef<Path>) -> crate::path::Relative {
    crate::path::AssetPath::parse(name.as_ref().to_str().unwrap(), 0)
        .unwrap()
        .relative()
        .clone()
}

/// The key of the work of the page file `name` below `root`.
fn key(root: &Arc<crate::fs_boundary::SiteRoot>, name: impl AsRef<Path>) -> StaticWorkKey {
    StaticWorkKey::of(root, &file(name))
}

/// The key of the stored spelling of the entry below the site root of the
/// work.
fn entry_of(key: &StaticWorkKey) -> &(RootKey, PathBuf) {
    &key.keys[0]
}

/// The key of the published spelling of the entry below the site root of
/// the work, when it differs from the stored one.
fn published_of(key: &StaticWorkKey) -> Option<&(RootKey, PathBuf)> {
    key.keys
        .get(1)
        .filter(|(anchor, _)| *anchor == entry_of(key).0)
}

fn observe(entry: Entry, spelling: Spelling, seeded: bool) -> Observation {
    let site = site(seeded);
    let dir = &site.dir;
    let (stored, alias) = spellings(spelling);
    if !seeded {
        assert!(
            matches!(entry, Entry::Missing),
            "only missing entries observe an empty directory"
        );
    }
    let names = match entry {
        Entry::Regular => {
            fs::write(dir.join(stored), "stored").unwrap();
            same_entry(dir, stored, alias)
        }
        Entry::Symlink => {
            symlink("seed.html", dir.join(stored)).unwrap();
            symlink("seed.html", dir.join("Other.html")).unwrap();
            same_entry(dir, stored, alias)
        }
        Entry::Hardlinked => {
            symlink("seed.html", dir.join(stored)).unwrap();
            fs::hard_link(dir.join(stored), dir.join("Other.html")).unwrap();
            assert!(
                fs::symlink_metadata(dir.join("Other.html"))
                    .unwrap()
                    .is_symlink()
            );
            same_entry(dir, stored, alias)
        }
        Entry::Missing => {
            // The rule is measured on a short-lived probe and every probe
            // entry is removed before the subject observes the directory.
            fs::write(dir.join(stored), "probe").unwrap();
            let names = same_entry(dir, stored, alias);
            fs::remove_file(dir.join(stored)).unwrap();
            for name in [stored, alias] {
                assert_eq!(
                    fs::symlink_metadata(dir.join(name)).unwrap_err().kind(),
                    io::ErrorKind::NotFound
                );
            }
            names
        }
    };
    let root = crate::fs_boundary::SiteRoot::existing(dir).unwrap();
    Observation {
        names,
        stored,
        stored_key: key(&root, stored),
        alias_key: key(&root, alias),
        other_key: matches!(entry, Entry::Symlink | Entry::Hardlinked)
            .then(|| key(&root, "Other.html")),
        target_key: key(&root, "seed.html"),
        root,
    }
}

#[derive(Debug)]
struct Replacement {
    names: NativeNames,
    before: StaticWorkKey,
    alias_after: StaticWorkKey,
    stored_after: StaticWorkKey,
}

fn observe_replacement(spelling: Spelling, adopts_published_spelling: bool) -> Replacement {
    let site = site(true);
    let dir = &site.dir;
    let (stored, alias) = spellings(spelling);
    symlink("seed.html", dir.join(stored)).unwrap();
    let names = same_entry(dir, stored, alias);
    let root = crate::fs_boundary::SiteRoot::existing(dir).unwrap();
    let before = key(&root, alias);
    // Publication prepares a temporary file and renames it over the entry
    // under the requested spelling.
    fs::write(dir.join(".leptos-temp.tmp"), "published").unwrap();
    fs::rename(dir.join(".leptos-temp.tmp"), dir.join(alias)).unwrap();
    assert!(fs::symlink_metadata(dir.join(alias)).unwrap().is_file());
    if adopts_published_spelling {
        // A filesystem may store the replacing name instead of keeping the
        // replaced one. Give the regular entry the published spelling.
        fs::rename(dir.join(alias), dir.join(".leptos-temp.tmp")).unwrap();
        fs::rename(dir.join(".leptos-temp.tmp"), dir.join(alias)).unwrap();
        let listed = fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .find(|name| name == alias);
        assert_eq!(listed.as_deref(), Some(std::ffi::OsStr::new(alias)));
    }
    Replacement {
        names,
        before,
        alias_after: key(&root, alias),
        stored_after: key(&root, stored),
    }
}

fn observe_non_directory_parent() -> (Arc<crate::fs_boundary::SiteRoot>, StaticWorkKey) {
    let site = site(true);
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let key = key(&root, "seed.html/child.html");
    (root, key)
}

fn be_anchored_in_the_directory(actual: &Observation) -> AssertionResult {
    let (anchor, names) = entry_of(&actual.stored_key);
    let anchored = *anchor == RootKey::of_root(&actual.root)
        && names
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(actual.stored))
        && published_of(&actual.stored_key).is_none();
    if anchored {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the key of {} anchored in the site root; actual {actual:?}",
            actual.stored,
        )]))
    }
}

fn respect_native_names(actual: &Observation) -> AssertionResult {
    let shared = entry_of(&actual.alias_key) == entry_of(&actual.stored_key);
    let expected = match actual.names {
        NativeNames::Equivalent => shared,
        NativeNames::Distinct => !shared,
    };
    if expected {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected {:?} native names to give {} work key; actual {actual:?}",
            actual.names,
            if shared { "distinct" } else { "one" }
        )]))
    }
}

fn not_follow_the_link(actual: &Observation) -> AssertionResult {
    if entry_of(&actual.stored_key) != entry_of(&actual.target_key) {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the symlink entry to be keyed apart from its target; actual {actual:?}"
        )]))
    }
}

fn keep_other_entry_distinct(actual: &Observation) -> AssertionResult {
    let other = actual
        .other_key
        .as_ref()
        .expect("fixture creates Other.html");
    if entry_of(other) != entry_of(&actual.stored_key)
        && entry_of(other) != entry_of(&actual.alias_key)
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected Other.html keyed apart from the requested entry; actual {actual:?}"
        )]))
    }
}

fn keep_the_key_stable(actual: &Replacement) -> AssertionResult {
    let shares = |after: &StaticWorkKey| {
        actual
            .before
            .keys()
            .any(|key| after.keys().any(|after| after == key))
    };
    let expected = match actual.names {
        NativeNames::Equivalent => shares(&actual.alias_after) && shares(&actual.stored_after),
        NativeNames::Distinct => shares(&actual.alias_after) && !shares(&actual.stored_after),
    };
    if expected {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected {:?} names to keep the pending work reachable exactly through its own entry after replacement; actual {actual:?}",
            actual.names
        )]))
    }
}

fn keep_the_requested_names_below_the_root(
    actual: &(Arc<crate::fs_boundary::SiteRoot>, StaticWorkKey),
) -> AssertionResult {
    let (root, key) = actual;
    if key.keys
        == [(
            RootKey::of_root(root),
            PathBuf::from("seed.html/child.html"),
        )]
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the requested names below the site root as best-effort key; actual {actual:?}"
        )]))
    }
}

/// Where the page file lies below the site root.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// In the site root.
    Root,
    /// In the existing directory `sub` of the site root.
    Subdirectory,
    /// In the directory `sub` of the site root, which does not exist.
    BelowMissing,
}

/// What the entry `Stored.html` of the directory of the page is.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Regular,
    Directory,
    /// A symlink to a missing `target.html`.
    Symlink,
    /// A regular file with the second name `Other.html`.
    Hardlinked,
    Missing,
}

/// The other entries of the directory of the page.
#[derive(Clone, Copy, Debug)]
enum Others {
    None,
    /// The regular files `w1.html`, `w2.html` and `w3.html`.
    Three,
}

/// The spelling of the last name of the page file that the key is taken
/// for.
#[derive(Clone, Copy, Debug)]
enum Request {
    /// `Stored.html`.
    Stored,
    /// `stored.html`.
    AsciiAlias,
}

/// What one [`StaticWorkKey::of`] read of the directory of the page, or of
/// the site root for [`Place::BelowMissing`].
#[derive(Debug)]
struct Reads {
    /// The passes of [`Observed::DirectoryListed`] for the directory.
    listings: u64,
    /// The passes of [`Observed::CaseRuleNameRead`] for the directory.
    rule_names: u64,
    /// For [`Request::AsciiAlias`], whether the alias names `Stored.html`.
    names: Option<NativeNames>,
}

fn reads(place: Place, kind: Kind, others: Others, request: Request) -> Reads {
    let site = site(false);
    let dir = match place {
        Place::Root | Place::BelowMissing => site.dir.clone(),
        Place::Subdirectory => {
            let sub = site.dir.join("sub");
            fs::create_dir(&sub).unwrap();
            sub
        }
    };
    let entry = dir.join("Stored.html");
    let mut expected = std::collections::BTreeSet::new();
    match kind {
        Kind::Regular => fs::write(&entry, "stored").unwrap(),
        Kind::Directory => fs::create_dir(&entry).unwrap(),
        Kind::Symlink => symlink("target.html", &entry).unwrap(),
        Kind::Hardlinked => {
            fs::write(&entry, "stored").unwrap();
            fs::hard_link(&entry, dir.join("Other.html")).unwrap();
            expected.insert("Other.html");
        }
        Kind::Missing => {}
    }
    if !matches!(kind, Kind::Missing) {
        expected.insert("Stored.html");
    }
    if matches!(others, Others::Three) {
        for name in ["w1.html", "w2.html", "w3.html"] {
            fs::write(dir.join(name), name).unwrap();
            expected.insert(name);
        }
    }
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let listed = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        listed,
        expected.into_iter().map(str::to_owned).collect(),
        "the directory of the fixture holds the entries of its row"
    );
    let requested = match request {
        Request::Stored => "Stored.html",
        Request::AsciiAlias => "stored.html",
    };
    let names =
        matches!(request, Request::AsciiAlias).then(|| same_entry(&dir, "Stored.html", requested));
    let page = match place {
        Place::Root => PathBuf::from(requested),
        Place::Subdirectory | Place::BelowMissing => Path::new("sub").join(requested),
    };
    let object = crate::platform::object(&fs::metadata(&dir).unwrap()).unwrap();
    let listings = crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(object));
    let rule_names = crate::checkpoint::watch(Observed::CaseRuleNameRead, Key::Object(object));
    key(&root, page);
    Reads {
        listings: listings.passes(),
        rule_names: rule_names.passes(),
        names,
    }
}

/// One listing of the directory, with no name read for its case rule where
/// the alias names `Stored.html`, and one name where it names a missing
/// entry.
fn read_as_the_native_names_say(actual: &Reads) -> AssertionResult {
    let expected = match actual.names {
        Some(NativeNames::Equivalent) => (1, 0),
        Some(NativeNames::Distinct) => (1, 1),
        None => panic!("the fixture measures the names of an alias request"),
    };
    if (actual.listings, actual.rule_names) == expected {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected {expected:?} listings and case rule names; actual {actual:?}"
        )]))
    }
}

lets_expect! {
    expect(observe(entry, spelling, seeded)) as static_work_entry_key {
        let entry = Entry::Regular;
        let spelling = Spelling::Exact;
        let seeded = true;
        to identifies_the_entry_by_its_stored_spelling { be_anchored_in_the_directory }
        when request_uses_ascii_case_alias {
            let spelling = Spelling::AsciiCase;
            to keys_one_entry_only_where_the_directory_folds_case { respect_native_names }
        }
        when request_uses_decomposed_unicode {
            let spelling = Spelling::DecomposedUnicode;
            to keys_one_entry_only_where_the_directory_normalizes { respect_native_names }
        }
        when entry_is_a_symlink {
            let entry = Entry::Symlink;
            to keys_the_link_entry_apart_from_its_target {
                not_follow_the_link,
                keep_other_entry_distinct
            }
            when request_uses_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_one_entry_only_where_the_directory_folds_case {
                    respect_native_names,
                    keep_other_entry_distinct
                }
            }
            when request_uses_decomposed_unicode {
                let spelling = Spelling::DecomposedUnicode;
                to keys_one_entry_only_where_the_directory_normalizes {
                    respect_native_names,
                    keep_other_entry_distinct
                }
            }
        }
        when entries_are_hardlinked {
            let entry = Entry::Hardlinked;
            to keys_each_entry_by_its_exact_name { keep_other_entry_distinct }
            when request_uses_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_one_entry_only_where_the_directory_folds_case {
                    respect_native_names,
                    keep_other_entry_distinct
                }
            }
        }
        when entry_is_missing {
            let entry = Entry::Missing;
            let spelling = Spelling::AsciiCase;
            to keys_one_future_entry_only_where_the_directory_folds_case { respect_native_names }
            when the_directory_is_empty {
                let seeded = false;
                to observes_the_rule_from_the_parent_directory { respect_native_names }
            }
        }
    }
    expect(observe_replacement(spelling, adopts_published_spelling)) as static_work_entry_key_after_replacement {
        let spelling = Spelling::AsciiCase;
        let adopts_published_spelling = false;
        to keeps_the_key_of_the_pending_work { keep_the_key_stable }
        when the_filesystem_adopts_the_published_spelling {
            let adopts_published_spelling = true;
            to keeps_the_key_of_the_pending_work { keep_the_key_stable }
        }
        when request_uses_decomposed_unicode {
            let spelling = Spelling::DecomposedUnicode;
            to keeps_the_key_of_the_pending_work { keep_the_key_stable }
            when the_filesystem_adopts_the_published_spelling {
                let adopts_published_spelling = true;
                to keeps_the_key_of_the_pending_work { keep_the_key_stable }
            }
        }
    }
    expect(observe_non_directory_parent()) as static_work_entry_key_lookup_error {
        to keeps_the_requested_names_below_the_site_root { keep_the_requested_names_below_the_root }
    }
    expect(reads(place, kind, others, request)) as the_directory_reads_of_a_static_work_key {
        let place = Place::Root;
        let kind = Kind::Regular;
        let others = Others::None;
        let request = Request::Stored;

        to lists_the_directory_only_for_the_stored_spelling {
            have(listings) equal(1),
            have(rule_names) equal(0)
        }
        when the_directory_holds_three_other_entries {
            let others = Others::Three;
            to lists_the_directory_only_for_the_stored_spelling {
                have(listings) equal(1),
                have(rule_names) equal(0)
            }
        }
        when the_page_is_in_a_subdirectory {
            let place = Place::Subdirectory;
            to lists_the_directory_only_for_the_stored_spelling {
                have(listings) equal(1),
                have(rule_names) equal(0)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to lists_the_directory_only_for_the_stored_spelling {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
            }
        }
        when the_page_is_requested_by_its_ascii_case_alias {
            let request = Request::AsciiAlias;
            to reads_the_directory_as_its_native_names_say { read_as_the_native_names_say }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to reads_the_directory_as_its_native_names_say { read_as_the_native_names_say }
            }
        }
        when the_entry_is_a_directory {
            let kind = Kind::Directory;
            to lists_the_directory_only_for_the_stored_spelling {
                have(listings) equal(1),
                have(rule_names) equal(0)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to lists_the_directory_only_for_the_stored_spelling {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
            }
            when the_page_is_in_a_subdirectory {
                let place = Place::Subdirectory;
                to lists_the_directory_only_for_the_stored_spelling {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to lists_the_directory_only_for_the_stored_spelling {
                        have(listings) equal(1),
                        have(rule_names) equal(0)
                    }
                }
            }
        }
        when the_entry_is_a_symlink {
            let kind = Kind::Symlink;
            to lists_the_directory_only_for_the_stored_spelling {
                have(listings) equal(1),
                have(rule_names) equal(0)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to lists_the_directory_only_for_the_stored_spelling {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
            }
            when the_page_is_in_a_subdirectory {
                let place = Place::Subdirectory;
                to lists_the_directory_only_for_the_stored_spelling {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to lists_the_directory_only_for_the_stored_spelling {
                        have(listings) equal(1),
                        have(rule_names) equal(0)
                    }
                }
            }
        }
        when the_entry_has_a_second_name {
            let kind = Kind::Hardlinked;
            to lists_the_directory_for_its_case_rule_and_for_the_stored_spelling {
                have(listings) equal(2),
                have(rule_names) equal(2)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to lists_the_directory_for_its_case_rule_and_for_the_stored_spelling {
                    have(listings) equal(2)
                }
            }
            when the_page_is_in_a_subdirectory {
                let place = Place::Subdirectory;
                to lists_the_directory_for_its_case_rule_and_for_the_stored_spelling {
                    have(listings) equal(2),
                    have(rule_names) equal(2)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to lists_the_directory_for_its_case_rule_and_for_the_stored_spelling {
                        have(listings) equal(2)
                    }
                }
            }
        }
        when the_entry_is_missing {
            let kind = Kind::Missing;
            to lists_the_empty_directory_once_for_its_case_rule {
                have(listings) equal(1),
                have(rule_names) equal(0)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to reads_one_name_of_the_directory_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(1)
                }
            }
            when the_page_is_in_a_subdirectory {
                let place = Place::Subdirectory;
                to lists_the_empty_directory_once_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to reads_one_name_of_the_directory_for_its_case_rule {
                        have(listings) equal(1),
                        have(rule_names) equal(1)
                    }
                }
            }
            when the_directory_of_the_page_is_missing {
                let place = Place::BelowMissing;
                to lists_the_empty_directory_once_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to reads_one_name_of_the_directory_for_its_case_rule {
                        have(listings) equal(1),
                        have(rule_names) equal(1)
                    }
                }
            }
        }
    }
}
