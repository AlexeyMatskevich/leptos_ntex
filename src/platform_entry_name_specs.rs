//! The name that `stored_entry_name` gives an entry of a directory, by the
//! entries of the directory, the change to them between a lookup of the
//! entry and the listing of the directory, the fold of the caller and
//! whether the directory reads.

use super::*;
use crate::checkpoint::{Armed, BlockingAction, BlockingStep, Key, arm_blocking};
use lets_expect::lets_expect;
use std::{
    ffi::{OsStr, OsString},
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

/// The entries of the directory before the lookup, and the name looked up.
#[derive(Clone, Copy, Debug)]
enum Entries {
    /// The file `Stored.html`, looked up by that name.
    File,
    /// The directory `Blog`, looked up by that name.
    Directory,
    /// The symlink `Link.html` to the file `seed.html`, looked up by
    /// `Link.html`.
    Symlink,
    /// The file `seed.html`; `Stored.html` is looked up.
    Missing,
    /// One file under the names `a` and `b`, looked up by `a`.
    TwoNames,
}

impl Entries {
    /// Makes the entries in `dir`; the name looked up.
    fn make(self, dir: &Path) -> &'static str {
        match self {
            Self::File => {
                fs::write(dir.join("Stored.html"), "stored").unwrap();
                "Stored.html"
            }
            Self::Directory => {
                fs::create_dir(dir.join("Blog")).unwrap();
                "Blog"
            }
            Self::Symlink => {
                fs::write(dir.join("seed.html"), "seed").unwrap();
                symlink("seed.html", dir.join("Link.html")).unwrap();
                "Link.html"
            }
            Self::Missing => {
                fs::write(dir.join("seed.html"), "seed").unwrap();
                "Stored.html"
            }
            Self::TwoNames => {
                fs::write(dir.join("a"), "a").unwrap();
                fs::hard_link(dir.join("a"), dir.join("b")).unwrap();
                "a"
            }
        }
    }
}

/// What happens to the entries of the directory after a lookup of the
/// entry and before the listing of the directory.
#[derive(Clone, Copy, Debug)]
enum Change {
    None,
    /// After each of two lookups, a new file is renamed over the name looked
    /// up.
    ReplacedAfterEachLookup,
    /// After the first lookup only, a new file is renamed over the name
    /// looked up.
    ReplacedAfterTheFirstLookup,
    /// After the first lookup, the file `Stored.html` gets the names
    /// `Other.html` and `STORED.HTML` and loses the name `Stored.html`.
    RenamedToTwoOtherNames,
}

impl Change {
    /// The actions that make the change at the lookups of the entries of
    /// `dir`, whose object is `object`, each counting its run in `ran`.
    fn arm(self, dir: &Path, object: Object, ran: &Arc<AtomicUsize>) -> Vec<Armed> {
        let replace = || {
            let dir = dir.to_path_buf();
            let ran = Arc::clone(ran);
            BlockingAction::Run(Box::new(move || {
                let staged = dir.join("replacement");
                fs::write(&staged, "replacement").unwrap();
                fs::rename(&staged, dir.join("Stored.html")).unwrap();
                ran.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }))
        };
        let rename = || {
            let dir = dir.to_path_buf();
            let ran = Arc::clone(ran);
            BlockingAction::Run(Box::new(move || {
                fs::hard_link(dir.join("Stored.html"), dir.join("Other.html")).unwrap();
                fs::remove_file(dir.join("Stored.html")).unwrap();
                fs::hard_link(dir.join("Other.html"), dir.join("STORED.HTML")).unwrap();
                ran.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }))
        };
        let actions = match self {
            Self::None => Vec::new(),
            Self::ReplacedAfterEachLookup => vec![replace(), replace()],
            Self::ReplacedAfterTheFirstLookup => vec![replace()],
            Self::RenamedToTwoOtherNames => vec![rename()],
        };
        actions
            .into_iter()
            .map(|action| arm_blocking(BlockingStep::EntryLookedUp, Key::Object(object), action))
            .collect()
    }

    /// The number of actions of the change.
    fn runs(self) -> usize {
        match self {
            Self::None => 0,
            Self::ReplacedAfterEachLookup => 2,
            Self::ReplacedAfterTheFirstLookup | Self::RenamedToTwoOtherNames => 1,
        }
    }
}

/// The fold that the caller passes.
#[derive(Clone, Copy, Debug)]
enum Fold {
    Identity,
    AsciiLower,
}

impl Fold {
    fn apply(self, name: &OsStr) -> OsString {
        match self {
            Self::Identity => name.to_os_string(),
            Self::AsciiLower => map_ascii_case(name, |byte| byte.to_ascii_lowercase()),
        }
    }
}

/// Whether the directory reads during the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    Readable,
    /// The directory has the mode `0o300`: it is searched, not read.
    SearchableOnly,
}

/// Gives the directory of its path the mode `0o755` back when it drops.
struct Readable(PathBuf);

impl Drop for Readable {
    fn drop(&mut self) {
        let _ = crate::tests::support::mode::set(&self.0, 0o755);
    }
}

/// The name that `stored_entry_name` gives the entry that `entries` looks
/// up in a directory of them.
fn listed_name(entries: Entries, change: Change, fold: Fold, holder: Holder) -> Option<OsString> {
    let root = crate::tests::support::root::TempRoot::new("listed_name");
    let path = root.join("dir");
    fs::create_dir(&path).unwrap();
    let requested = entries.make(&path);
    let object = object(&fs::metadata(&path).unwrap()).unwrap();
    let ran = Arc::new(AtomicUsize::new(0));
    let armed = change.arm(&path, object, &ran);
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
    let readable = Readable(path.clone());
    if holder == Holder::SearchableOnly {
        crate::tests::support::mode::set(&path, 0o300).unwrap();
    }
    let name = stored_entry_name(&dir, OsStr::new(requested), |name| fold.apply(name), None)
        .map(ListedName::into_name);
    drop(readable);
    assert_eq!(
        ran.load(Ordering::SeqCst),
        change.runs(),
        "each action of the change runs at a lookup"
    );
    drop(armed);
    name
}

/// The entries of the directory before the first of two lookups with one
/// [`Listings`], and the name looked up.
#[derive(Clone, Copy, Debug)]
enum Kept {
    /// The file `Stored.html`, looked up by that name.
    File,
    /// One file under the names `Stored.html` and `Also.html`, looked up by
    /// `Stored.html`.
    TwoNames,
    /// The file `2024`, looked up by that name.
    NoAsciiLetter,
    /// The file `Stored.html`; `stored.html` is looked up.
    AsciiAlias,
}

impl Kept {
    /// Makes the entries in `dir`; the name looked up.
    fn make(self, dir: &Path) -> &'static str {
        match self {
            Self::File | Self::AsciiAlias => fs::write(dir.join("Stored.html"), "stored").unwrap(),
            Self::TwoNames => {
                fs::write(dir.join("Stored.html"), "stored").unwrap();
                fs::hard_link(dir.join("Stored.html"), dir.join("Also.html")).unwrap();
            }
            Self::NoAsciiLetter => fs::write(dir.join("2024"), "year").unwrap(),
        }
        match self {
            Self::File | Self::TwoNames => "Stored.html",
            Self::NoAsciiLetter => "2024",
            Self::AsciiAlias => "stored.html",
        }
    }
}

/// What two calls of `stored_entry_name` with one [`Listings`] read in a
/// directory that tells names apart byte for byte.
#[derive(Debug)]
struct KeptReads {
    /// The name that each call gives.
    names: [Option<OsString>; 2],
    /// The passes of [`crate::checkpoint::Observed::DirectoryListed`] for
    /// the directory.
    listings: u64,
}

fn kept_reads(entries: Kept) -> KeptReads {
    use crate::tests::support::root::{NameRule, TempRoot};
    let root = TempRoot::with_name_rule("kept_listing", NameRule::Exact);
    let path = root.join("dir");
    fs::create_dir(&path).unwrap();
    let requested = entries.make(&path);
    let object = object(&fs::metadata(&path).unwrap()).unwrap();
    let listed = crate::checkpoint::watch(
        crate::checkpoint::Observed::DirectoryListed,
        Key::Object(object),
    );
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority()).unwrap();
    let listings = Listings::default();
    let read = || {
        stored_entry_name(
            &dir,
            OsStr::new(requested),
            OsStr::to_os_string,
            Some(&listings),
        )
        .map(ListedName::into_name)
    };
    let names = [read(), read()];
    KeptReads {
        names,
        listings: listed.passes(),
    }
}

lets_expect! {
    expect(kept_reads(entries)) as the_name_of_an_entry_from_a_kept_listing {
        let entries = Kept::File;
        to is_the_name_of_the_file_from_one_listing {
            have(&names) equal([Some(OsString::from("Stored.html")), Some(OsString::from("Stored.html"))]),
            have(listings) equal(1)
        }
        when the_entry_has_two_names {
            let entries = Kept::TwoNames;
            to is_the_name_looked_up_from_one_listing {
                have(&names) equal([Some(OsString::from("Stored.html")), Some(OsString::from("Stored.html"))]),
                have(listings) equal(1)
            }
        }
        // Without an ASCII letter, no lookup tells whether the directory
        // folds case.
        when the_name_has_no_ascii_letter {
            let entries = Kept::NoAsciiLetter;
            to is_the_name_of_the_file_from_a_listing_at_each_lookup {
                have(&names) equal([Some(OsString::from("2024")), Some(OsString::from("2024"))]),
                have(listings) equal(2)
            }
        }
        when the_name_is_an_ascii_case_alias_of_the_entry {
            let entries = Kept::AsciiAlias;
            to is_none_without_a_listing {
                have(&names) equal([None, None]),
                have(listings) equal(0)
            }
        }
    }
    expect(listed_name(entries, change, fold, holder)) as the_name_of_an_entry_listed_by_its_directory {
        let entries = Entries::File;
        let change = Change::None;
        let fold = Fold::Identity;
        let holder = Holder::Readable;
        to is_the_name_of_the_file { equal(Some(OsString::from("Stored.html"))) }
        when the_entry_is_a_directory {
            let entries = Entries::Directory;
            to is_the_name_of_the_directory { equal(Some(OsString::from("Blog"))) }
        }
        when the_entry_is_a_symlink {
            let entries = Entries::Symlink;
            to is_the_name_of_the_symlink { equal(Some(OsString::from("Link.html"))) }
        }
        when the_entry_is_missing {
            let entries = Entries::Missing;
            to is_none { equal(None) }
        }
        when the_entry_has_two_names {
            let entries = Entries::TwoNames;
            to is_the_name_looked_up { equal(Some(OsString::from("a"))) }
        }
        when the_entry_is_replaced_after_each_lookup {
            let change = Change::ReplacedAfterEachLookup;
            to is_none { equal(None) }
        }
        when the_entry_is_replaced_after_the_first_lookup_only {
            let change = Change::ReplacedAfterTheFirstLookup;
            to is_the_name_of_the_replacing_file { equal(Some(OsString::from("Stored.html"))) }
        }
        when the_entry_takes_two_other_names_in_place_of_its_own {
            let change = Change::RenamedToTwoOtherNames;
            to is_none { equal(None) }
            when the_caller_folds_ascii_case {
                let fold = Fold::AsciiLower;
                to is_the_name_whose_fold_is_the_fold_of_the_name_looked_up { equal(Some(OsString::from("STORED.HTML"))) }
            }
        }
        when the_directory_is_searched_but_not_read {
            let holder = Holder::SearchableOnly;
            to is_none { equal(None) }
        }
    }
}
