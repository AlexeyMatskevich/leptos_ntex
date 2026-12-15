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

/// A directory of the lookups of [`kept_reads`].
#[derive(Clone, Copy, Debug)]
enum In {
    /// The directory `one`.
    One,
    /// The directory `two`.
    Two,
}

/// A step of [`kept_reads`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A lookup of the name in the directory.
    Look(In, &'static str),
    /// The removal of the name from the directory `one`.
    Remove(&'static str),
    /// A new file renamed over the name in the directory `one`.
    Replace(&'static str),
}

/// The entries of the directories `one` and `two` before the first step of
/// [`kept_reads`], and its steps.
#[derive(Clone, Copy, Debug)]
enum Kept {
    /// The file `Stored.html`, looked up twice by that name.
    File,
    /// One file under the names `Stored.html` and `Also.html`, looked up
    /// twice by `Stored.html`.
    TwoNames,
    /// The file `2024`, looked up twice by that name.
    NoAsciiLetter,
    /// The file `Stored.html`; `stored.html` is looked up twice.
    AsciiAlias,
    /// The file `Stored.html` and the directory `2024`; `Stored.html`,
    /// `2024` and `Stored.html` are looked up.
    NameWithoutALetterBetween,
    /// The entries of [`Kept::NameWithoutALetterBetween`]; `2024`,
    /// `Stored.html` and `2024` are looked up.
    NameWithoutALetterFirst,
    /// One file under the names `Stored.html` and `sTORED.HTML`, looked up
    /// twice by `Stored.html`.
    OppositeCaseName,
    /// The entries of [`Kept::OppositeCaseName`] and the file `Other.html`;
    /// `Other.html`, then `Stored.html` are looked up.
    OtherBeforeOppositeCaseName,
    /// The entries of [`Kept::OppositeCaseName`], looked up twice by
    /// `Stored.html`; the first lookup finds the entry under `sTORED.HTML`
    /// too, and that name is removed before the listing.
    OppositeCaseNameRemovedBeforeTheListing,
    /// The entries of [`Kept::OppositeCaseName`], looked up once by
    /// `Stored.html`; the lookup finds the entry under `sTORED.HTML` too,
    /// and `Stored.html` is removed before the listing.
    NameRemovedBeforeTheListing,
    /// The files `Stored.html` and `Other.html`; `Stored.html` is looked
    /// up, `Other.html` is removed, and `Stored.html` is looked up again.
    OtherRemovedBetween,
    /// The files `Stored.html` and `Other.html`; `Stored.html` is looked
    /// up, a new file is renamed over it, and it is looked up twice again.
    ReplacedBetween,
    /// One file under the names `Stored.html` and `Also.html`, and the file
    /// `Other.html`; `Other.html`, then `Stored.html` are looked up, and a
    /// new file is renamed over `Stored.html` while its lookup waits for
    /// the listing of the lookup of `Other.html`.
    ReplacedWhileTheListingIsAwaited,
    /// The files `Stored.html`, `Other.html` and `Third.html` in `one` and
    /// the file `Stored.html` in `two`; `Stored.html` is looked up in `one`,
    /// in `two`, and in `one`.
    TwoDirectories,
}

impl Kept {
    /// Makes the entries in `one` and `two`.
    fn make(self, one: &Path, two: &Path) {
        let file = |dir: &Path, name: &str| fs::write(dir.join(name), name).unwrap();
        let link = |name: &str| fs::hard_link(one.join("Stored.html"), one.join(name)).unwrap();
        match self {
            Self::NoAsciiLetter => file(one, "2024"),
            Self::File | Self::AsciiAlias => file(one, "Stored.html"),
            Self::TwoNames => {
                file(one, "Stored.html");
                link("Also.html");
            }
            Self::ReplacedWhileTheListingIsAwaited => {
                file(one, "Stored.html");
                link("Also.html");
                file(one, "Other.html");
            }
            Self::NameWithoutALetterBetween | Self::NameWithoutALetterFirst => {
                file(one, "Stored.html");
                fs::create_dir(one.join("2024")).unwrap();
            }
            Self::OppositeCaseName
            | Self::OppositeCaseNameRemovedBeforeTheListing
            | Self::NameRemovedBeforeTheListing => {
                file(one, "Stored.html");
                link("sTORED.HTML");
            }
            Self::OtherBeforeOppositeCaseName => {
                file(one, "Stored.html");
                link("sTORED.HTML");
                file(one, "Other.html");
            }
            Self::OtherRemovedBetween | Self::ReplacedBetween => {
                file(one, "Stored.html");
                file(one, "Other.html");
            }
            Self::TwoDirectories => {
                file(one, "Stored.html");
                file(one, "Other.html");
                file(one, "Third.html");
                file(two, "Stored.html");
            }
        }
    }

    fn steps(self) -> &'static [Step] {
        use {In::*, Step::*};
        match self {
            Self::File | Self::TwoNames | Self::OppositeCaseName => {
                &[Look(One, "Stored.html"), Look(One, "Stored.html")]
            }
            Self::OppositeCaseNameRemovedBeforeTheListing => {
                &[Look(One, "Stored.html"), Look(One, "Stored.html")]
            }
            Self::NameRemovedBeforeTheListing => &[Look(One, "Stored.html")],
            Self::NoAsciiLetter => &[Look(One, "2024"), Look(One, "2024")],
            Self::AsciiAlias => &[Look(One, "stored.html"), Look(One, "stored.html")],
            Self::NameWithoutALetterBetween => &[
                Look(One, "Stored.html"),
                Look(One, "2024"),
                Look(One, "Stored.html"),
            ],
            Self::NameWithoutALetterFirst => &[
                Look(One, "2024"),
                Look(One, "Stored.html"),
                Look(One, "2024"),
            ],
            Self::OtherBeforeOppositeCaseName | Self::ReplacedWhileTheListingIsAwaited => {
                &[Look(One, "Other.html"), Look(One, "Stored.html")]
            }
            Self::OtherRemovedBetween => &[
                Look(One, "Stored.html"),
                Remove("Other.html"),
                Look(One, "Stored.html"),
            ],
            Self::ReplacedBetween => &[
                Look(One, "Stored.html"),
                Replace("Stored.html"),
                Look(One, "Stored.html"),
                Look(One, "Stored.html"),
            ],
            Self::TwoDirectories => &[
                Look(One, "Stored.html"),
                Look(Two, "Stored.html"),
                Look(One, "Stored.html"),
            ],
        }
    }

    /// The name of `one` removed after the first lookup in `one` and before
    /// its listing.
    fn removed_before_the_listing(self) -> Option<&'static str> {
        match self {
            Self::OppositeCaseNameRemovedBeforeTheListing => Some("sTORED.HTML"),
            Self::NameRemovedBeforeTheListing => Some("Stored.html"),
            _ => None,
        }
    }

    /// The name of `one` that a new file is renamed over while the second
    /// lookup of [`lookups_at_once`] waits for the listing of the first.
    fn replaced_while_the_listing_is_awaited(self) -> Option<&'static str> {
        matches!(self, Self::ReplacedWhileTheListingIsAwaited).then_some("Stored.html")
    }
}

/// Renames a new file over `name` in `dir`.
fn replace(dir: &Path, name: &str) -> std::io::Result<()> {
    let staged = dir.join("replacement");
    fs::write(&staged, "replacement")?;
    fs::rename(&staged, dir.join(name))
}

/// The room of the [`Listings`] of [`kept_reads`].
#[derive(Clone, Copy, Debug)]
enum Room {
    /// The room of [`Listings::default`].
    Default,
    /// What the names of the entries of `one` and `two` before the first
    /// step take: the bytes of each and [`KEPT_NAME_ALLOWANCE`].
    Exact,
    /// One byte less than [`Room::Exact`].
    OneByteShort,
    /// What the names of the entries of `two` take.
    OfTwo,
}

/// What the names of the entries of `dir` take of a room.
fn taken(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().len() + KEPT_NAME_ALLOWANCE)
        .sum()
}

/// What the lookups of the steps of `lookups` with one [`Listings`] of
/// `room` read in directories that tell names apart byte for byte.
#[derive(Debug)]
struct KeptReads {
    /// The name that each lookup gives.
    names: Vec<Option<OsString>>,
    /// The passes of [`crate::checkpoint::Observed::DirectoryListed`] for
    /// `one` and for `two`.
    listings: [u64; 2],
    /// What the [`Listings`] keeps of the directory of each lookup after
    /// it.
    kept: Vec<KeptState>,
}

/// `names` as the names that lookups give.
fn named(names: &[&str]) -> Vec<Option<OsString>> {
    names
        .iter()
        .map(|name| Some(OsString::from(name)))
        .collect()
}

fn kept_reads(lookups: Kept, room: Room) -> KeptReads {
    use crate::checkpoint::{Observed, Watch, watch};
    use crate::tests::support::root::{NameRule, TempRoot};
    let root = TempRoot::with_name_rule("kept_listing", NameRule::Exact);
    let paths = [root.join("one"), root.join("two")];
    for path in &paths {
        fs::create_dir(path).unwrap();
    }
    lookups.make(&paths[0], &paths[1]);
    let objects = paths
        .each_ref()
        .map(|path| object(&fs::metadata(path).unwrap()).unwrap());
    let listed = objects.map(|object| watch(Observed::DirectoryListed, Key::Object(object)));
    let _removal = lookups.removed_before_the_listing().map(|name| {
        let path = paths[0].join(name);
        arm_blocking(
            BlockingStep::EntryLookedUp,
            Key::Object(objects[0]),
            BlockingAction::Run(Box::new(move || fs::remove_file(path))),
        )
    });
    let listings = match room {
        Room::Default => Listings::default(),
        Room::Exact => Listings::with_room(taken(&paths[0]) + taken(&paths[1])),
        Room::OneByteShort => Listings::with_room(taken(&paths[0]) + taken(&paths[1]) - 1),
        Room::OfTwo => Listings::with_room(taken(&paths[1])),
    };
    let dirs = paths
        .each_ref()
        .map(|path| Dir::open_ambient_dir(path, cap_std::ambient_authority()).unwrap());
    let mut names = Vec::new();
    let mut kept = Vec::new();
    for step in lookups.steps() {
        match *step {
            Step::Look(within, name) => {
                let dir = match within {
                    In::One => &dirs[0],
                    In::Two => &dirs[1],
                };
                names.push(
                    stored_entry_name(dir, OsStr::new(name), OsStr::to_os_string, Some(&listings))
                        .map(ListedName::into_name),
                );
                kept.push(listings.kept(dir));
            }
            Step::Remove(name) => fs::remove_file(paths[0].join(name)).unwrap(),
            Step::Replace(name) => replace(&paths[0], name).unwrap(),
        }
    }
    KeptReads {
        names,
        listings: listed.each_ref().map(Watch::passes),
        kept,
    }
}

/// How the second of the two lookups of [`lookups_at_once`] met the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Met {
    /// It waited for the listing of the first.
    WaitedForTheListing,
    /// It looked the entry up and listed the directory too.
    LookedUpToo,
}

/// What [`lookups_at_once`] has the [`Listings`] keep of the directory
/// before its two lookups.
#[derive(Clone, Copy, Debug)]
enum Before {
    Nothing,
    /// A listing that did not fit refused the directory.
    Refused,
}

/// What two lookups with one [`Listings`] read when the second starts on
/// another thread while the first waits between its lookup of the entry and
/// its listing of the directory.
#[derive(Debug)]
struct Meeting {
    /// The first [`Met`] within the step deadline.
    met: Option<Met>,
    /// The name that each lookup gives.
    names: Vec<Option<OsString>>,
}

/// [`Meeting`] of the first two steps of `lookups`, which are lookups in
/// `one`, with the [`Listings`] keeping `before` of `one`.
fn lookups_at_once(lookups: Kept, before: Before) -> Meeting {
    use crate::tests::support::root::{NameRule, TempRoot};
    let root = TempRoot::with_name_rule("kept_meeting", NameRule::Exact);
    let (one, two) = (root.join("one"), root.join("two"));
    fs::create_dir(&one).unwrap();
    fs::create_dir(&two).unwrap();
    lookups.make(&one, &two);
    let [Step::Look(In::One, first), Step::Look(In::One, second), ..] = *lookups.steps() else {
        panic!("the first two steps are lookups in `one`");
    };
    let object = object(&fs::metadata(&one).unwrap()).unwrap();
    let dir = Arc::new(Dir::open_ambient_dir(&one, cap_std::ambient_authority()).unwrap());
    let listings = Arc::new(match before {
        Before::Nothing => Listings::default(),
        Before::Refused => Listings::with_room(0),
    });
    let look = {
        let (dir, listings) = (Arc::clone(&dir), Arc::clone(&listings));
        move |requested: &str| {
            stored_entry_name(
                &dir,
                OsStr::new(requested),
                OsStr::to_os_string,
                Some(&*listings),
            )
            .map(ListedName::into_name)
        }
    };
    if let Before::Refused = before {
        // The names of the listing do not fit the empty room. This lookup
        // comes before the steps are armed, so that it takes none of them.
        look(first);
    }
    assert_eq!(
        listings.kept(&dir),
        match before {
            Before::Nothing => KeptState::Nothing,
            Before::Refused => KeptState::Refused,
        },
        "the listings keep what the lookups start with"
    );
    let replaced = lookups
        .replaced_while_the_listing_is_awaited()
        .map(|name| (one.clone(), name));
    let met = Arc::new(std::sync::OnceLock::new());
    let (second_name, second_names) = std::sync::mpsc::channel();
    let (meeting, meetings) = std::sync::mpsc::channel();
    let waited = meeting.clone();
    let _armed = [
        arm_blocking(
            BlockingStep::EntryLookedUp,
            Key::Object(object),
            BlockingAction::Run(Box::new({
                let look = look.clone();
                let met = Arc::clone(&met);
                move || {
                    std::thread::spawn(move || {
                        let _ = second_name.send(look(second));
                    });
                    if let Ok(how) = meetings.recv_timeout(crate::tests::step_deadline()) {
                        let _ = met.set(how);
                    }
                    Ok(())
                }
            })),
        ),
        arm_blocking(
            BlockingStep::ListingAwaited,
            Key::Object(object),
            BlockingAction::Run(Box::new(move || {
                if let Some((dir, name)) = &replaced {
                    replace(dir, name)?;
                }
                let _ = waited.send(Met::WaitedForTheListing);
                Ok(())
            })),
        ),
        arm_blocking(
            BlockingStep::EntryLookedUp,
            Key::Object(object),
            BlockingAction::Run(Box::new(move || {
                let _ = meeting.send(Met::LookedUpToo);
                Ok(())
            })),
        ),
    ];
    let first = look(first);
    let second = second_names
        .recv_timeout(crate::tests::step_deadline())
        .ok()
        .flatten();
    Meeting {
        met: met.get().copied(),
        names: vec![first, second],
    }
}

/// A value that reads its room when it drops.
struct ReadsTheRoom {
    room: Arc<AtomicUsize>,
    read: Arc<AtomicUsize>,
}

impl Drop for ReadsTheRoom {
    fn drop(&mut self) {
        self.read
            .store(self.room.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}

/// What a room of 100 bytes holds while a [`Roomed`] value that took
/// `taken` of them drops, and after it dropped.
fn room_around_the_drop(taken: usize) -> (usize, usize) {
    let room = Arc::new(AtomicUsize::new(100));
    let read = Arc::new(AtomicUsize::new(usize::MAX));
    let value = ReadsTheRoom {
        room: Arc::clone(&room),
        read: Arc::clone(&read),
    };
    let mut roomed = Roomed::new(value, &room);
    assert!(
        roomed.take(taken),
        "the room has the bytes that the value takes"
    );
    drop(roomed);
    (read.load(Ordering::SeqCst), room.load(Ordering::SeqCst))
}

lets_expect! {
    expect(kept_reads(lookups, room)) as the_name_of_an_entry_from_a_kept_listing {
        let lookups = Kept::File;
        let room = Room::Default;
        to is_the_name_of_the_file_from_one_listing {
            have(&names) equal(named(&["Stored.html", "Stored.html"])),
            have(listings) equal([1, 0]),
            have(&kept) equal(vec![KeptState::Names(1), KeptState::Names(1)])
        }
        when the_entry_has_two_names {
            let lookups = Kept::TwoNames;
            to is_the_name_looked_up_from_one_listing {
                have(&names) equal(named(&["Stored.html", "Stored.html"])),
                have(listings) equal([1, 0]),
                have(&kept) equal(vec![KeptState::Names(2), KeptState::Names(2)])
            }
        }
        // Without an ASCII letter, no lookup tells whether the directory
        // folds case, so no kept listing can give the name.
        when the_name_has_no_ascii_letter {
            let lookups = Kept::NoAsciiLetter;
            to is_the_name_of_the_file_from_a_listing_at_each_lookup {
                have(&names) equal(named(&["2024", "2024"])),
                have(listings) equal([2, 0]),
                have(&kept) equal(vec![KeptState::Nothing, KeptState::Nothing])
            }
        }
        when the_directory_holds_a_name_without_an_ascii_letter_beside_one_with_a_letter {
            let lookups = Kept::NameWithoutALetterBetween;
            to keeps_the_listing_of_the_lookup_of_the_name_with_a_letter {
                have(&names) equal(named(&["Stored.html", "2024", "Stored.html"])),
                have(listings) equal([2, 0]),
                have(&kept) equal(vec![KeptState::Names(2), KeptState::Names(2), KeptState::Names(2)])
            }
            when the_name_without_an_ascii_letter_is_looked_up_first {
                let lookups = Kept::NameWithoutALetterFirst;
                to keeps_the_listing_of_the_lookup_of_the_name_with_a_letter {
                    have(&names) equal(named(&["2024", "Stored.html", "2024"])),
                    have(listings) equal([3, 0]),
                    have(&kept) equal(vec![KeptState::Nothing, KeptState::Names(2), KeptState::Names(2)])
                }
            }
        }
        when the_name_is_an_ascii_case_alias_of_the_entry {
            let lookups = Kept::AsciiAlias;
            to is_none_without_a_listing {
                have(&names) equal(vec![None, None]),
                have(listings) equal([0, 0]),
                have(&kept) equal(vec![KeptState::Nothing, KeptState::Nothing])
            }
        }
        // A lookup under the opposite case finds the entry: the directory
        // either folds case or holds a second name of the entry there.
        when the_entry_has_a_second_name_under_the_opposite_case {
            let lookups = Kept::OppositeCaseName;
            to is_the_name_looked_up_from_a_listing_at_each_lookup_that_none_keeps {
                have(&names) equal(named(&["Stored.html", "Stored.html"])),
                have(listings) equal([2, 0]),
                have(&kept) equal(vec![KeptState::Nothing, KeptState::Nothing])
            }
            when another_entry_is_looked_up_first {
                let lookups = Kept::OtherBeforeOppositeCaseName;
                to leaves_the_listing_of_the_other_entry_kept {
                    have(&names) equal(named(&["Other.html", "Stored.html"])),
                    have(listings) equal([2, 0]),
                    have(&kept) equal(vec![KeptState::Names(3), KeptState::Names(3)])
                }
            }
            // The listing shows no entry under the opposite case that the
            // lookup found, as in a directory that folds case.
            when the_second_name_is_removed_before_the_listing {
                let lookups = Kept::OppositeCaseNameRemovedBeforeTheListing;
                to keeps_no_listing_of_the_directory_from_then_on {
                    have(&names) equal(named(&["Stored.html", "Stored.html"])),
                    have(listings) equal([2, 0]),
                    have(&kept) equal(vec![KeptState::Refused, KeptState::Refused])
                }
            }
            // The listing shows the entry under the opposite case only, as a
            // directory that folds case shows an entry stored under that
            // case.
            when the_name_looked_up_is_removed_before_the_listing {
                let lookups = Kept::NameRemovedBeforeTheListing;
                to keeps_no_listing_of_the_directory_from_then_on {
                    have(&names) equal(named(&["sTORED.HTML"])),
                    have(listings) equal([1, 0]),
                    have(&kept) equal(vec![KeptState::Refused])
                }
            }
        }
        when the_names_of_the_directory_take_the_room_exactly {
            let lookups = Kept::OtherRemovedBetween;
            let room = Room::Exact;
            to is_the_name_of_the_file_from_one_listing {
                have(&names) equal(named(&["Stored.html", "Stored.html"])),
                have(listings) equal([1, 0]),
                have(&kept) equal(vec![KeptState::Names(2), KeptState::Names(2)])
            }
            when the_entry_is_replaced_between_the_lookups {
                let lookups = Kept::ReplacedBetween;
                to keeps_the_new_listing_in_place_of_the_former {
                    have(&names) equal(named(&["Stored.html", "Stored.html", "Stored.html"])),
                    have(listings) equal([2, 0]),
                    have(&kept) equal(vec![KeptState::Names(2), KeptState::Names(2), KeptState::Names(2)])
                }
            }
        }
        // `Other.html` is removed between the lookups, so that the names
        // left would fit.
        when the_room_is_one_byte_short_of_the_names_of_the_directory {
            let lookups = Kept::OtherRemovedBetween;
            let room = Room::OneByteShort;
            to keeps_no_listing_of_the_directory_from_then_on {
                have(&names) equal(named(&["Stored.html", "Stored.html"])),
                have(listings) equal([2, 0]),
                have(&kept) equal(vec![KeptState::Refused, KeptState::Refused])
            }
        }
        when two_directories_share_the_room {
            let lookups = Kept::TwoDirectories;
            let room = Room::Exact;
            to keeps_the_listings_of_both {
                have(&names) equal(named(&["Stored.html", "Stored.html", "Stored.html"])),
                have(listings) equal([1, 1]),
                have(&kept) equal(vec![KeptState::Names(3), KeptState::Names(1), KeptState::Names(3)])
            }
            when the_room_is_one_byte_short_of_their_names {
                let room = Room::OneByteShort;
                to keeps_the_listing_of_the_first_only {
                    have(&names) equal(named(&["Stored.html", "Stored.html", "Stored.html"])),
                    have(listings) equal([1, 1]),
                    have(&kept) equal(vec![KeptState::Names(3), KeptState::Refused, KeptState::Names(3)])
                }
            }
            when the_room_holds_the_names_of_the_second_only {
                let room = Room::OfTwo;
                to keeps_the_listing_of_the_second_whole {
                    have(&names) equal(named(&["Stored.html", "Stored.html", "Stored.html"])),
                    have(listings) equal([2, 1]),
                    have(&kept) equal(vec![KeptState::Refused, KeptState::Names(1), KeptState::Refused])
                }
            }
        }
    }
    expect(lookups_at_once(lookups, before)) as two_lookups_of_one_name_at_once {
        let lookups = Kept::File;
        let before = Before::Nothing;
        to waits_for_the_listing_that_the_first_keeps {
            have(met) equal(Some(Met::WaitedForTheListing)),
            have(&names) equal(named(&["Stored.html", "Stored.html"]))
        }
        when the_name_has_no_ascii_letter {
            let lookups = Kept::NoAsciiLetter;
            to lists_the_directory_for_each_without_a_wait {
                have(met) equal(Some(Met::LookedUpToo)),
                have(&names) equal(named(&["2024", "2024"]))
            }
        }
        when the_entry_has_a_second_name_under_the_opposite_case {
            let lookups = Kept::OppositeCaseName;
            to lists_the_directory_for_each_without_a_wait {
                have(met) equal(Some(Met::LookedUpToo)),
                have(&names) equal(named(&["Stored.html", "Stored.html"]))
            }
        }
        when the_listings_keep_no_more_listings_of_the_directory {
            let before = Before::Refused;
            to lists_the_directory_for_each_without_a_wait {
                have(met) equal(Some(Met::LookedUpToo)),
                have(&names) equal(named(&["Stored.html", "Stored.html"]))
            }
        }
        // The second lookup looks its name up once the listing of the first
        // is kept.
        when the_name_is_replaced_while_its_lookup_waits_for_the_listing_of_another_name {
            let lookups = Kept::ReplacedWhileTheListingIsAwaited;
            to is_the_name_of_the_replacing_file {
                have(met) equal(Some(Met::WaitedForTheListing)),
                have(&names) equal(named(&["Other.html", "Stored.html"]))
            }
        }
    }
    expect(room_around_the_drop(taken)) as the_room_of_a_value_while_it_drops {
        let taken = 60;
        to has_the_bytes_of_the_value_back_only_after_the_value_dropped {
            equal((40, 100))
        }
        when the_value_took_the_whole_room {
            let taken = 100;
            to has_the_bytes_of_the_value_back_only_after_the_value_dropped {
                equal((0, 100))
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
