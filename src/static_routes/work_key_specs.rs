use super::*;
use crate::platform::KeptState;
use crate::tests::support::root::{NameRule, TempRoot};
use lets_expect::*;
use std::os::unix::fs::symlink;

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

#[derive(Debug)]
struct Observation {
    /// Whether the key of the alias names the entry by the name that the key
    /// of the stored spelling names it by.
    alias_keys_the_stored_entry: bool,
    /// Whether the key of the alias shares a key with the key of the stored
    /// spelling.
    alias_shares_the_work: bool,
    /// The names of the published spelling in the key of the alias, when
    /// that key has them.
    published: Option<PathBuf>,
    root: Arc<crate::fs_boundary::SiteRoot>,
    stored: &'static str,
    stored_key: StaticWorkKey,
    alias_key: StaticWorkKey,
    other_key: Option<StaticWorkKey>,
    target_key: StaticWorkKey,
}

struct Site {
    _root: TempRoot,
    dir: PathBuf,
}

/// The empty directory `site` of a root that matches names as `rule` says,
/// with the file `seed.html` when `seeded`.
fn site(rule: NameRule, seeded: bool) -> Site {
    let root = TempRoot::with_name_rule("static_work_key", rule);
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

/// The page file `name` below the site root.
fn file(name: impl AsRef<Path>) -> crate::path::Relative {
    crate::path::AssetPath::parse(name.as_ref().to_str().unwrap(), 0)
        .unwrap()
        .relative()
        .clone()
}

/// The key of the work of the page file `name` below `root`.
fn key(root: &Arc<crate::fs_boundary::SiteRoot>, name: impl AsRef<Path>) -> StaticWorkKey {
    StaticWorkKey::of(root, &file(name), None)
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

fn observe(rule: NameRule, entry: Entry, spelling: Spelling, seeded: bool) -> Observation {
    let site = site(rule, seeded);
    let dir = &site.dir;
    let (stored, alias) = spellings(spelling);
    if !seeded {
        assert!(
            matches!(entry, Entry::Missing),
            "only missing entries observe an empty directory"
        );
    }
    match entry {
        Entry::Regular => fs::write(dir.join(stored), "stored").unwrap(),
        Entry::Symlink => {
            symlink("seed.html", dir.join(stored)).unwrap();
            symlink("seed.html", dir.join("Other.html")).unwrap();
        }
        Entry::Hardlinked => {
            symlink("seed.html", dir.join(stored)).unwrap();
            fs::hard_link(dir.join(stored), dir.join("Other.html")).unwrap();
            assert!(
                fs::symlink_metadata(dir.join("Other.html"))
                    .unwrap()
                    .is_symlink()
            );
        }
        Entry::Missing => {}
    }
    let root = crate::fs_boundary::SiteRoot::existing(dir).unwrap();
    let stored_key = key(&root, stored);
    let alias_key = key(&root, alias);
    Observation {
        alias_keys_the_stored_entry: entry_of(&alias_key) == entry_of(&stored_key),
        alias_shares_the_work: share(&alias_key, &stored_key),
        published: published_of(&alias_key).map(|(_, names)| names.clone()),
        stored,
        stored_key,
        alias_key,
        other_key: matches!(entry, Entry::Symlink | Entry::Hardlinked)
            .then(|| key(&root, "Other.html")),
        target_key: key(&root, "seed.html"),
        root,
    }
}

/// Whether the keys that each spelling takes later share a key with the key
/// of a work begun earlier.
#[derive(Debug, PartialEq)]
struct PendingWork {
    reached_through_the_alias: bool,
    reached_through_the_stored_spelling: bool,
}

/// Whether `alias` and `stored` share a key with `before`.
fn reached(before: &StaticWorkKey, alias: &StaticWorkKey, stored: &StaticWorkKey) -> PendingWork {
    PendingWork {
        reached_through_the_alias: share(before, alias),
        reached_through_the_stored_spelling: share(before, stored),
    }
}

fn observe_replacement(
    rule: NameRule,
    spelling: Spelling,
    adopts_published_spelling: bool,
) -> PendingWork {
    let site = site(rule, true);
    let dir = &site.dir;
    let (stored, alias) = spellings(spelling);
    symlink("seed.html", dir.join(stored)).unwrap();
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
    reached(&before, &key(&root, alias), &key(&root, stored))
}

fn observe_non_directory_parent() -> (Arc<crate::fs_boundary::SiteRoot>, StaticWorkKey) {
    let site = site(NameRule::Exact, true);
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
    /// The directories `101`, `102` and `103`.
    ThreeWithoutLetters,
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
/// the site root for [`Place::BelowMissing`], and of the directory that
/// holds that one.
#[derive(Debug)]
struct Reads {
    /// The passes of [`Observed::DirectoryListed`] for the directory.
    listings: u64,
    /// The passes of [`Observed::CaseRuleNameRead`] for the directory.
    rule_names: u64,
    /// The passes of [`Observed::CaseRuleEntryLookedUp`] for the directory.
    rule_lookups: u64,
    /// The passes of [`Observed::DirectoryListed`] for the directory that
    /// holds the directory.
    listings_above: u64,
}

fn reads(rule: NameRule, place: Place, kind: Kind, others: Others, request: Request) -> Reads {
    let site = site(rule, false);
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
    if matches!(others, Others::ThreeWithoutLetters) {
        for name in ["101", "102", "103"] {
            fs::create_dir(dir.join(name)).unwrap();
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
    let page = match place {
        Place::Root => PathBuf::from(requested),
        Place::Subdirectory | Place::BelowMissing => Path::new("sub").join(requested),
    };
    let object = crate::platform::object(&fs::metadata(&dir).unwrap()).unwrap();
    let listings = crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(object));
    let rule_names = crate::checkpoint::watch(Observed::CaseRuleNameRead, Key::Object(object));
    let rule_lookups =
        crate::checkpoint::watch(Observed::CaseRuleEntryLookedUp, Key::Object(object));
    let above = crate::platform::object(&fs::metadata(dir.parent().unwrap()).unwrap()).unwrap();
    let listings_above = crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(above));
    key(&root, page);
    Reads {
        listings: listings.passes(),
        rule_names: rule_names.passes(),
        rule_lookups: rule_lookups.passes(),
        listings_above: listings_above.passes(),
    }
}

/// The spelling of an existing directory as stored, and as the other request
/// names it.
fn directory_spellings(spelling: Spelling) -> (&'static str, &'static str) {
    match spelling {
        Spelling::Exact => ("Blog", "Blog"),
        Spelling::AsciiCase => ("Blog", "blog"),
        Spelling::DecomposedUnicode => ("caf\u{e9}", "cafe\u{301}"),
    }
}

/// How the other request reaches the existing directory.
#[derive(Clone, Copy, Debug)]
enum Reach {
    /// By its name in the other spelling.
    Direct,
    /// Through the symlink `link` next to it, whose target is its name in
    /// the other spelling.
    ThroughLink,
    /// By its name in the other spelling below `inner`, a directory of the
    /// site root that is a site root the process holds, whose work the
    /// other request takes; the request of the stored spelling goes
    /// through the site root above `inner`.
    BelowHeldRoot,
}

/// Where the existing directory lies on the path of the page `x.html`.
#[derive(Clone, Copy, Debug)]
enum Depth {
    /// It is the directory of the page and the site root holds it:
    /// `<directory>/x.html`.
    HeldByTheRoot,
    /// It is the directory of the page and the existing directory `a`
    /// holds it: `a/<directory>/x.html`.
    HeldByADirectory,
    /// It holds the existing directory `b` of the page:
    /// `<directory>/b/x.html`.
    AboveTheDirectoryOfThePage,
}

/// Whether the page `x.html` exists.
#[derive(Clone, Copy, Debug)]
enum Page {
    Exists,
    Missing,
}

#[derive(Debug)]
struct DirectoryKeys {
    /// Whether the key of the other request shares a key with the key of
    /// the stored spelling.
    alias_shares_the_work: bool,
    stored_key: StaticWorkKey,
    alias_key: StaticWorkKey,
    /// The key of the page in the existing directory `Other` next to the
    /// stored one.
    other_key: StaticWorkKey,
}

/// Whether the two keys have a key of one anchor in common.
fn share(first: &StaticWorkKey, second: &StaticWorkKey) -> bool {
    first
        .keys()
        .any(|key| second.keys().any(|other| other == key))
}

fn observe_directory(
    rule: NameRule,
    reach: Reach,
    spelling: Spelling,
    depth: Depth,
    page: Page,
) -> DirectoryKeys {
    let site = site(rule, false);
    let (stored, alias) = directory_spellings(spelling);
    let base = match reach {
        Reach::Direct | Reach::ThroughLink => site.dir.clone(),
        Reach::BelowHeldRoot => site.dir.join("inner"),
    };
    let holder = match depth {
        Depth::HeldByTheRoot | Depth::AboveTheDirectoryOfThePage => base.clone(),
        Depth::HeldByADirectory => base.join("a"),
    };
    fs::create_dir_all(&holder).unwrap();
    let page_of = |directory: &str| match depth {
        Depth::HeldByTheRoot => Path::new(directory).join("x.html"),
        Depth::HeldByADirectory => Path::new("a").join(directory).join("x.html"),
        Depth::AboveTheDirectoryOfThePage => Path::new(directory).join("b").join("x.html"),
    };
    for directory in [stored, "Other"] {
        let file = base.join(page_of(directory));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        if matches!(page, Page::Exists) {
            fs::write(&file, "page").unwrap();
        }
    }
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let (stored_key, alias_key, other_key) = match reach {
        Reach::Direct => (
            key(&root, page_of(stored)),
            key(&root, page_of(alias)),
            key(&root, page_of("Other")),
        ),
        Reach::ThroughLink => {
            symlink(alias, holder.join("link")).unwrap();
            (
                key(&root, page_of(stored)),
                key(&root, page_of("link")),
                key(&root, page_of("Other")),
            )
        }
        Reach::BelowHeldRoot => {
            let inner = crate::fs_boundary::SiteRoot::existing(&base).unwrap();
            (
                key(&root, Path::new("inner").join(page_of(stored))),
                key(&inner, page_of(alias)),
                key(&inner, page_of("Other")),
            )
        }
    };
    DirectoryKeys {
        alias_shares_the_work: share(&alias_key, &stored_key),
        stored_key,
        alias_key,
        other_key,
    }
}

fn keep_the_other_directory_apart(actual: &DirectoryKeys) -> AssertionResult {
    if !share(&actual.other_key, &actual.stored_key) && !share(&actual.other_key, &actual.alias_key)
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the page in Other keyed apart from the requested page; actual {actual:?}"
        )]))
    }
}

/// Whether the keys of the page `x.html` in a directory of the site root,
/// taken for both spellings after the directory is made, reach the key taken
/// before it exists for the spelling it is then made under.
fn observe_creation(rule: NameRule, spelling: Spelling) -> PendingWork {
    let site = site(rule, false);
    let (stored, alias) = directory_spellings(spelling);
    let page_of = |directory: &str| Path::new(directory).join("x.html");
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let before = key(&root, page_of(stored));
    fs::create_dir(site.dir.join(stored)).unwrap();
    reached(
        &before,
        &key(&root, page_of(alias)),
        &key(&root, page_of(stored)),
    )
}

/// How the page `Stored.html` lies below the site root.
#[derive(Clone, Copy, Debug)]
enum Above {
    /// `sub/Stored.html`.
    One,
    /// `a/b/Stored.html`.
    Two,
    /// `link/Stored.html`, where the symlink `link` names the directory
    /// `sub`.
    OneThroughASymlink,
}

/// What one [`StaticWorkKey::of`] listed of the directories above the
/// directory of the page.
#[derive(Debug)]
struct ListingsAbove {
    /// The passes of [`Observed::DirectoryListed`] for the site root.
    root: u64,
    /// The passes of [`Observed::DirectoryListed`] for `a`, for
    /// [`Above::Two`].
    a: Option<u64>,
}

fn listings_above(above: Above) -> ListingsAbove {
    let site = site(NameRule::Exact, false);
    let directory = match above {
        Above::One | Above::OneThroughASymlink => site.dir.join("sub"),
        Above::Two => site.dir.join("a").join("b"),
    };
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("Stored.html"), "stored").unwrap();
    let page = match above {
        Above::One => PathBuf::from("sub/Stored.html"),
        Above::Two => PathBuf::from("a/b/Stored.html"),
        Above::OneThroughASymlink => {
            symlink("sub", site.dir.join("link")).unwrap();
            PathBuf::from("link/Stored.html")
        }
    };
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let watch = |dir: &Path| {
        let object = crate::platform::object(&fs::metadata(dir).unwrap()).unwrap();
        crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(object))
    };
    let root_listings = watch(&site.dir);
    let a_listings = matches!(above, Above::Two).then(|| watch(&site.dir.join("a")));
    key(&root, page);
    ListingsAbove {
        root: root_listings.passes(),
        a: a_listings.as_ref().map(crate::checkpoint::Watch::passes),
    }
}

/// The directory of the pages of [`shared_reads`].
#[derive(Clone, Copy, Debug)]
enum PagesIn {
    /// The site root.
    TheRoot,
    /// The directory `sub` of the site root.
    Sub,
    /// The directory `2024` of the site root, whose name has no ASCII
    /// letter.
    Year,
}

impl PagesIn {
    /// The name of the directory in the site root, unless it is the site
    /// root.
    fn name(self) -> Option<&'static str> {
        match self {
            Self::TheRoot => None,
            Self::Sub => Some("sub"),
            Self::Year => Some("2024"),
        }
    }
}

/// The pages of the directory of the pages before the first key.
#[derive(Clone, Copy, Debug)]
enum Pages {
    /// The regular files `Page1.html`, `Page2.html` and `Page3.html`.
    Three,
    /// The regular files `Page1.html` to `Page5.html`.
    Five,
    /// The directories `Page1.html`, `Page2.html` and `Page3.html`.
    Directories,
    /// The symlinks `Page1.html`, `Page2.html` and `Page3.html`, each to a
    /// missing target.
    Symlinks,
    /// [`Pages::Three`], where `Page2.html` has the second name
    /// `Also.html`.
    SecondName,
    /// [`Pages::Three`], where each page has a second name in the directory
    /// `links` beside the site root.
    SecondNamesOutside,
    /// [`Pages::Three`] and the other regular file `pAGE2.HTML`.
    OppositeCaseBeside,
}

impl Pages {
    fn names(self) -> &'static [&'static str] {
        match self {
            Self::Five => &[
                "Page1.html",
                "Page2.html",
                "Page3.html",
                "Page4.html",
                "Page5.html",
            ],
            _ => &["Page1.html", "Page2.html", "Page3.html"],
        }
    }

    /// Makes the pages in `dir`, and the second names of
    /// [`Pages::SecondNamesOutside`] in `beside`.
    fn make(self, dir: &Path, beside: &Path) {
        for name in self.names() {
            let entry = dir.join(name);
            match self {
                Self::Directories => fs::create_dir(&entry).unwrap(),
                Self::Symlinks => symlink(format!("missing-{name}"), &entry).unwrap(),
                Self::Three
                | Self::Five
                | Self::SecondName
                | Self::SecondNamesOutside
                | Self::OppositeCaseBeside => fs::write(&entry, name).unwrap(),
            }
        }
        match self {
            Self::SecondName => {
                fs::hard_link(dir.join("Page2.html"), dir.join("Also.html")).unwrap();
            }
            Self::SecondNamesOutside => {
                let links = beside.join("links");
                fs::create_dir(&links).unwrap();
                for name in self.names() {
                    fs::hard_link(dir.join(name), links.join(name)).unwrap();
                }
            }
            Self::OppositeCaseBeside => fs::write(dir.join("pAGE2.HTML"), "other").unwrap(),
            Self::Three | Self::Five | Self::Directories | Self::Symlinks => {}
        }
    }
}

/// What happens to the directory of the pages while or after the page
/// keyed first is keyed, and which page is keyed next. The page keyed
/// first is `Page1.html`, unless the variant says otherwise.
#[derive(Clone, Copy, Debug)]
enum Meanwhile {
    /// Nothing; `Page2.html` is keyed next.
    Nothing,
    /// A new file is renamed over `Page2.html`, which is keyed next.
    Replaced,
    /// The file `New.html` is made, and keyed next.
    Created,
    /// `Page2.html` is renamed to `Moved.html`, which is keyed next.
    Renamed,
    /// `Page2.html` gets the second name `Linked.html`, which is keyed
    /// next.
    Linked,
    /// While the key of `Page1.html` lists the directory, the key of
    /// `Page2.html` starts on another thread; `Page2.html` is keyed next.
    KeyedWhileListed,
    /// The directory `sub` of the pages is renamed through another name to
    /// `SUB`; `Page2.html` is keyed next, below `sub`. Only a directory
    /// that folds case finds the pages below `sub` then.
    #[cfg_attr(
        all(test, not(leptos_ntex_case_folding_directory)),
        expect(
            dead_code,
            reason = "only the leaves of a directory that folds case take it"
        )
    )]
    DirectoryRespelled,
    /// The file `caf\u{e9}.html`, made with the pages, is keyed first, then
    /// renamed through another name to `cafe\u{301}.html`, and keyed next as
    /// `caf\u{e9}.html`. Only a directory that folds case finds it then.
    #[cfg_attr(
        all(test, not(leptos_ntex_case_folding_directory)),
        expect(
            dead_code,
            reason = "only the leaves of a directory that folds case take it"
        )
    )]
    FirstPageRespelled,
}

/// The spelling that the page keyed next is requested by.
#[derive(Clone, Copy, Debug)]
enum Next {
    Stored,
    /// Its name in ASCII lower case.
    AsciiAlias,
}

/// The spelling that the keys request the directory of the pages and the
/// pages by.
#[derive(Clone, Copy, Debug)]
enum Spelled {
    AsStored,
    /// Under the opposite ASCII case of the names of the entries.
    #[cfg_attr(
        all(test, not(leptos_ntex_case_folding_directory)),
        expect(
            dead_code,
            reason = "only the leaves of a directory that folds case take it"
        )
    )]
    UnderTheOppositeCase,
}

impl Spelled {
    fn spell(self, name: &str) -> String {
        match self {
            Self::AsStored => name.to_owned(),
            Self::UnderTheOppositeCase => name
                .chars()
                .map(|letter| {
                    if letter.is_ascii_uppercase() {
                        letter.to_ascii_lowercase()
                    } else {
                        letter.to_ascii_uppercase()
                    }
                })
                .collect(),
        }
    }
}

/// How the key of the page keyed next on another thread met the listing
/// of the directory by the key of `Page1.html`, for
/// [`Meanwhile::KeyedWhileListed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Met {
    /// It found that listing under way and waited for it.
    WaitedForTheListing,
    /// It listed the directory too.
    ListedTheDirectoryToo,
}

/// What the keys of the pages of one call of `try_generate` read, taken one
/// after another with one [`crate::platform::Listings`]: the key of the
/// page keyed first, the key of the page keyed next twice, and the keys of
/// the other pages after `Page2.html`.
#[derive(Debug)]
struct SharedReads {
    /// The names below the site root of the entry of each key, in the order
    /// of the keys.
    keys: Vec<PathBuf>,
    /// The passes of [`Observed::DirectoryListed`] for the directory of the
    /// pages.
    listings: u64,
    /// The passes of [`Observed::DirectoryListed`] for the site root, when
    /// the directory of the pages is a directory of it.
    listings_above: Option<u64>,
    /// For [`Meanwhile::KeyedWhileListed`], the first [`Met`] within the
    /// step deadline.
    met: Option<Met>,
    /// What the [`crate::platform::Listings`] keeps of the directory of
    /// the pages after the last key.
    kept: KeptState,
    /// What it keeps of the site root, when the directory of the pages is
    /// a directory of it.
    kept_above: Option<KeptState>,
}

/// Renames `from` to `to` through another name in the directory of `from`.
fn respell(from: &Path, to: &Path) {
    let through = from.with_file_name("respelling");
    fs::rename(from, &through).unwrap();
    fs::rename(&through, to).unwrap();
}

fn shared_reads(
    rule: NameRule,
    place: PagesIn,
    pages: Pages,
    meanwhile: Meanwhile,
    next: Next,
    spelled: Spelled,
) -> SharedReads {
    let site = site(rule, false);
    let dir = place
        .name()
        .map_or_else(|| site.dir.clone(), |name| site.dir.join(name));
    fs::create_dir_all(&dir).unwrap();
    pages.make(&dir, site.dir.parent().unwrap());
    let first = match meanwhile {
        Meanwhile::FirstPageRespelled => {
            fs::write(dir.join("caf\u{e9}.html"), "accented").unwrap();
            "caf\u{e9}.html"
        }
        _ => "Page1.html",
    };
    let root = crate::fs_boundary::SiteRoot::existing(&site.dir).unwrap();
    let listings = Arc::new(crate::platform::Listings::default());
    let open =
        |dir: &Path| cap_std::fs::Dir::open_ambient_dir(dir, cap_std::ambient_authority()).unwrap();
    let held = open(&dir);
    let held_above = place.name().map(|_| open(&site.dir));
    let page = |name: &str| {
        let name = spelled.spell(name);
        place.name().map_or_else(
            || PathBuf::from(&name),
            |dir| Path::new(&spelled.spell(dir)).join(&name),
        )
    };
    let keyed = |name: &str| {
        entry_of(&StaticWorkKey::of(
            &root,
            &file(page(name)),
            Some(&listings),
        ))
        .1
        .clone()
    };
    let watch = |dir: &Path| {
        let object = crate::platform::object(&fs::metadata(dir).unwrap()).unwrap();
        crate::checkpoint::watch(Observed::DirectoryListed, Key::Object(object))
    };
    let listed = watch(&dir);
    let listed_above = place.name().map(|_| watch(&site.dir));
    let object = crate::platform::object(&fs::metadata(&dir).unwrap()).unwrap();
    let met = Arc::new(std::sync::OnceLock::new());
    let (keyed_meanwhile, meanwhile_key) = std::sync::mpsc::channel();
    let _armed = matches!(meanwhile, Meanwhile::KeyedWhileListed).then(|| {
        let root = Arc::clone(&root);
        let listings = Arc::clone(&listings);
        let second = page("Page2.html");
        let met = Arc::clone(&met);
        let (meeting, meetings) = std::sync::mpsc::channel();
        let listed_too = meeting.clone();
        let listing = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::EntryLookedUp,
            Key::Object(object),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                std::thread::spawn(move || {
                    let key = entry_of(&StaticWorkKey::of(&root, &file(second), Some(&listings)))
                        .1
                        .clone();
                    let _ = keyed_meanwhile.send(key);
                });
                if let Ok(how) = meetings.recv_timeout(crate::tests::step_deadline()) {
                    let _ = met.set(how);
                }
                Ok(())
            })),
        );
        let awaited = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::ListingAwaited,
            Key::Object(object),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                let _ = meeting.send(Met::WaitedForTheListing);
                Ok(())
            })),
        );
        let other = crate::checkpoint::arm_blocking(
            crate::checkpoint::BlockingStep::EntryLookedUp,
            Key::Object(object),
            crate::checkpoint::BlockingAction::Run(Box::new(move || {
                let _ = listed_too.send(Met::ListedTheDirectoryToo);
                Ok(())
            })),
        );
        (listing, awaited, other)
    });
    let mut keys = vec![keyed(first)];
    let name = match meanwhile {
        Meanwhile::Nothing => "Page2.html",
        Meanwhile::Replaced => {
            fs::write(dir.join("replacement"), "replacement").unwrap();
            fs::rename(dir.join("replacement"), dir.join("Page2.html")).unwrap();
            "Page2.html"
        }
        Meanwhile::Created => {
            fs::write(dir.join("New.html"), "new").unwrap();
            "New.html"
        }
        Meanwhile::Renamed => {
            fs::rename(dir.join("Page2.html"), dir.join("Moved.html")).unwrap();
            "Moved.html"
        }
        Meanwhile::Linked => {
            fs::hard_link(dir.join("Page2.html"), dir.join("Linked.html")).unwrap();
            "Linked.html"
        }
        Meanwhile::KeyedWhileListed => {
            if let Ok(other) = meanwhile_key.recv_timeout(crate::tests::step_deadline()) {
                keys.push(other);
            }
            "Page2.html"
        }
        Meanwhile::DirectoryRespelled => {
            assert!(matches!(place, PagesIn::Sub), "the pages are in sub");
            respell(&dir, &site.dir.join("SUB"));
            "Page2.html"
        }
        Meanwhile::FirstPageRespelled => {
            respell(&dir.join(first), &dir.join("cafe\u{301}.html"));
            first
        }
    };
    let next = match next {
        Next::Stored => name.to_owned(),
        Next::AsciiAlias => name.to_ascii_lowercase(),
    };
    keys.push(keyed(&next));
    if !matches!(meanwhile, Meanwhile::KeyedWhileListed) {
        keys.push(keyed(&next));
    }
    for name in pages.names().iter().skip(2) {
        keys.push(keyed(name));
    }
    SharedReads {
        keys,
        listings: listed.passes(),
        listings_above: listed_above.as_ref().map(crate::checkpoint::Watch::passes),
        met: met.get().copied(),
        kept: listings.kept(&held),
        kept_above: held_above.as_ref().map(|above| listings.kept(above)),
    }
}

/// `names` as the names below the site root of the entries of keys.
fn keyed(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

lets_expect! {
    expect(observe(rule, entry, spelling, seeded)) as static_work_entry_key {
        let rule = NameRule::Exact;
        let entry = Entry::Regular;
        let spelling = Spelling::Exact;
        let seeded = true;
        to identifies_the_entry_by_its_stored_spelling { be_anchored_in_the_directory }
        when request_uses_ascii_case_alias {
            let spelling = Spelling::AsciiCase;
            to keys_each_spelling_apart {
                have(alias_keys_the_stored_entry) equal(false),
                have(alias_shares_the_work) equal(false),
                have(&published) equal(None)
            }
        }
        when request_uses_decomposed_unicode {
            let spelling = Spelling::DecomposedUnicode;
            to keys_each_spelling_apart {
                have(alias_keys_the_stored_entry) equal(false),
                have(alias_shares_the_work) equal(false),
                have(&published) equal(None)
            }
        }
        when entry_is_a_symlink {
            let entry = Entry::Symlink;
            to keys_the_link_entry_apart_from_its_target {
                not_follow_the_link,
                keep_other_entry_distinct
            }
            when request_uses_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_each_spelling_apart {
                    have(alias_keys_the_stored_entry) equal(false),
                    have(alias_shares_the_work) equal(false),
                    have(&published) equal(None),
                    keep_other_entry_distinct
                }
            }
            when request_uses_decomposed_unicode {
                let spelling = Spelling::DecomposedUnicode;
                to keys_each_spelling_apart {
                    have(alias_keys_the_stored_entry) equal(false),
                    have(alias_shares_the_work) equal(false),
                    have(&published) equal(None),
                    keep_other_entry_distinct
                }
            }
        }
        when entries_are_hardlinked {
            let entry = Entry::Hardlinked;
            to keys_each_entry_by_its_exact_name { keep_other_entry_distinct }
            when request_uses_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_each_spelling_apart {
                    have(alias_keys_the_stored_entry) equal(false),
                    have(alias_shares_the_work) equal(false),
                    have(&published) equal(None),
                    keep_other_entry_distinct
                }
            }
        }
        when entry_is_missing {
            let entry = Entry::Missing;
            let spelling = Spelling::AsciiCase;
            to keys_each_future_spelling_apart {
                have(alias_keys_the_stored_entry) equal(false),
                have(alias_shares_the_work) equal(false),
                have(&published) equal(None)
            }
            when the_directory_is_empty {
                let seeded = false;
                to keys_each_future_spelling_apart {
                    have(alias_keys_the_stored_entry) equal(false),
                    have(alias_shares_the_work) equal(false),
                    have(&published) equal(None)
                }
            }
        }
    }
    expect(observe_replacement(rule, spelling, adopts_published_spelling)) as static_work_entry_key_after_replacement {
        let rule = NameRule::Exact;
        let spelling = Spelling::AsciiCase;
        let adopts_published_spelling = false;
        to keeps_the_pending_work_reachable_only_through_the_alias {
            equal(PendingWork {
                reached_through_the_alias: true,
                reached_through_the_stored_spelling: false,
            })
        }
        when the_filesystem_adopts_the_published_spelling {
            let adopts_published_spelling = true;
            to keeps_the_pending_work_reachable_only_through_the_alias {
                equal(PendingWork {
                    reached_through_the_alias: true,
                    reached_through_the_stored_spelling: false,
                })
            }
        }
        when request_uses_decomposed_unicode {
            let spelling = Spelling::DecomposedUnicode;
            to keeps_the_pending_work_reachable_only_through_the_alias {
                equal(PendingWork {
                    reached_through_the_alias: true,
                    reached_through_the_stored_spelling: false,
                })
            }
            when the_filesystem_adopts_the_published_spelling {
                let adopts_published_spelling = true;
                to keeps_the_pending_work_reachable_only_through_the_alias {
                    equal(PendingWork {
                        reached_through_the_alias: true,
                        reached_through_the_stored_spelling: false,
                    })
                }
            }
        }
    }
    expect(observe_non_directory_parent()) as static_work_entry_key_lookup_error {
        to keeps_the_requested_names_below_the_site_root { keep_the_requested_names_below_the_root }
    }
    expect(reads(rule, place, kind, others, request)) as the_directory_reads_of_a_static_work_key {
        let rule = NameRule::Exact;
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
            to reads_one_name_of_the_directory_for_its_case_rule {
                have(listings) equal(1),
                have(rule_names) equal(1)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to reads_one_name_of_the_directory_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(1)
                }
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
            to reads_the_rule_from_the_directory_above_the_site_root {
                have(listings_above) equal(1)
            }
            when the_directory_holds_three_other_entries {
                let others = Others::Three;
                to reads_one_name_of_the_directory_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(1)
                }
                to does_not_list_the_directory_above_the_site_root {
                    have(listings_above) equal(0)
                }
            }
            when the_page_is_in_a_subdirectory {
                let place = Place::Subdirectory;
                to lists_the_empty_directory_once_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                to lists_the_site_root_for_the_name_of_the_directory_and_for_its_case_rule {
                    have(listings_above) equal(2)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to reads_one_name_of_the_directory_for_its_case_rule {
                        have(listings) equal(1),
                        have(rule_names) equal(1)
                    }
                    to lists_the_site_root_only_for_the_name_of_the_directory {
                        have(listings_above) equal(1)
                    }
                }
            }
            when the_directory_of_the_page_is_missing {
                let place = Place::BelowMissing;
                to lists_the_empty_directory_once_for_its_case_rule {
                    have(listings) equal(1),
                    have(rule_names) equal(0)
                }
                to reads_the_rule_from_the_directory_above_the_site_root {
                    have(listings_above) equal(1)
                }
                when the_directory_holds_three_other_entries {
                    let others = Others::Three;
                    to reads_one_name_of_the_directory_for_its_case_rule {
                        have(listings) equal(1),
                        have(rule_names) equal(1)
                    }
                    to does_not_list_the_directory_above_the_site_root {
                        have(listings_above) equal(0)
                    }
                }
                when the_other_entries_have_no_ascii_letter {
                    let others = Others::ThreeWithoutLetters;
                    to reads_their_names_and_looks_up_none {
                        have(rule_names) equal(3),
                        have(rule_lookups) equal(0)
                    }
                }
            }
        }
    }
    expect(observe_directory(rule, reach, spelling, depth, page)) as static_work_directory_key {
        let rule = NameRule::Exact;
        let reach = Reach::Direct;
        let spelling = Spelling::Exact;
        let depth = Depth::HeldByTheRoot;
        let page = Page::Exists;
        to keys_one_work_for_one_spelling_of_the_directory {
            have(alias_shares_the_work) equal(true),
            keep_the_other_directory_apart
        }
        when the_directory_is_requested_by_its_ascii_case_alias {
            let spelling = Spelling::AsciiCase;
            to keys_a_work_for_each_spelling_of_the_directory {
                have(alias_shares_the_work) equal(false),
                keep_the_other_directory_apart
            }
            when the_page_is_missing {
                let page = Page::Missing;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_is_held_by_a_directory_below_the_site_root {
                let depth = Depth::HeldByADirectory;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_holds_the_directory_of_the_page {
                let depth = Depth::AboveTheDirectoryOfThePage;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
        }
        when the_directory_is_requested_by_its_decomposed_unicode_alias {
            let spelling = Spelling::DecomposedUnicode;
            to keys_a_work_for_each_spelling_of_the_directory {
                have(alias_shares_the_work) equal(false),
                keep_the_other_directory_apart
            }
            when the_page_is_missing {
                let page = Page::Missing;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
        }
        when the_directory_is_reached_through_a_symlink {
            let reach = Reach::ThroughLink;
            to keys_one_work_by_the_target_directory {
                have(alias_shares_the_work) equal(true),
                keep_the_other_directory_apart
            }
            when the_link_names_the_directory_by_its_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
            when the_link_names_the_directory_by_its_decomposed_unicode_alias {
                let spelling = Spelling::DecomposedUnicode;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
        }
        when the_directory_is_below_a_site_root_the_process_holds {
            let reach = Reach::BelowHeldRoot;
            to keys_one_work_through_either_site_root {
                have(alias_shares_the_work) equal(true),
                keep_the_other_directory_apart
            }
            when the_directory_is_requested_by_its_ascii_case_alias {
                let spelling = Spelling::AsciiCase;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_is_requested_by_its_decomposed_unicode_alias {
                let spelling = Spelling::DecomposedUnicode;
                to keys_a_work_for_each_spelling_of_the_directory {
                    have(alias_shares_the_work) equal(false),
                    keep_the_other_directory_apart
                }
            }
        }
    }
    expect(observe_creation(rule, spelling)) as static_work_directory_key_after_creation {
        let rule = NameRule::Exact;
        let spelling = Spelling::AsciiCase;
        to keeps_the_pending_work_reachable_only_through_the_spelling_it_began_under {
            equal(PendingWork {
                reached_through_the_alias: false,
                reached_through_the_stored_spelling: true,
            })
        }
        when the_directory_is_requested_by_its_decomposed_unicode_alias {
            let spelling = Spelling::DecomposedUnicode;
            to keeps_the_pending_work_reachable_only_through_the_spelling_it_began_under {
                equal(PendingWork {
                    reached_through_the_alias: false,
                    reached_through_the_stored_spelling: true,
                })
            }
        }
    }
    expect(listings_above(above)) as the_directories_above_the_page_listed_by_a_static_work_key {
        let above = Above::One;
        to lists_the_site_root_once_for_the_name_of_the_directory_of_the_page {
            have(root) equal(1)
        }
        when the_page_is_two_directories_below_the_site_root {
            let above = Above::Two;
            to lists_each_directory_above_the_directory_of_the_page_once {
                have(root) equal(1),
                have(a) equal(Some(1))
            }
        }
        when the_directory_of_the_page_is_reached_through_a_symlink {
            let above = Above::OneThroughASymlink;
            to lists_the_site_root_once_for_the_name_of_the_target_directory {
                have(root) equal(1)
            }
        }
    }
    // The keys of the pages of one call of `try_generate` share the
    // listings of their directories: a key takes the stored spelling of a
    // name from the kept listing of its directory when that listing gives
    // the name as requested and the lookup of the name under the opposite
    // ASCII case finds another entry or none; otherwise it lists the
    // directory again.
    expect(shared_reads(rule, place, pages, meanwhile, next, spelled)) as the_directory_reads_of_the_keys_of_one_generation {
        let rule = NameRule::Exact;
        let place = PagesIn::TheRoot;
        let pages = Pages::Three;
        let meanwhile = Meanwhile::Nothing;
        let next = Next::Stored;
        let spelled = Spelled::AsStored;
        to lists_the_directory_once_for_every_key {
            have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
            have(listings) equal(1),
            have(kept) equal(KeptState::Names(3))
        }
        when the_directory_holds_five_pages {
            let pages = Pages::Five;
            to lists_the_directory_once_for_every_key {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html", "Page4.html", "Page5.html"])),
                have(listings) equal(1)
            }
        }
        when the_pages_are_directories {
            let pages = Pages::Directories;
            to lists_the_directory_once_for_every_key {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(1)
            }
        }
        when the_pages_are_symlinks {
            let pages = Pages::Symlinks;
            to lists_the_directory_once_for_every_key {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(1)
            }
        }
        when the_next_page_has_a_second_name {
            let pages = Pages::SecondName;
            // The case rule of a page with two names is read from a listing
            // at each of its keys.
            to lists_the_directory_once_for_the_stored_spellings {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(3)
            }
        }
        when the_pages_have_second_names_outside_the_directory {
            let pages = Pages::SecondNamesOutside;
            // One listing for the stored spellings, and one for the case rule
            // of a page with two names at each of the four keys.
            to lists_the_directory_once_for_the_stored_spellings {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(5)
            }
        }
        when the_directory_holds_another_entry_under_the_opposite_case_of_the_next_page {
            let pages = Pages::OppositeCaseBeside;
            to lists_the_directory_once_for_every_key {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(1)
            }
        }
        when the_next_page_is_requested_by_its_ascii_case_alias {
            let next = Next::AsciiAlias;
            // The alias names a missing entry, whose key takes no stored
            // spelling and reads the case rule from a listing.
            to keys_the_alias_as_requested {
                have(&keys) equal(keyed(&["Page1.html", "page2.html", "page2.html", "Page3.html"])),
                have(listings) equal(3)
            }
        }
        when the_next_page_is_replaced_after_the_first_key {
            let meanwhile = Meanwhile::Replaced;
            to lists_the_directory_again_for_the_replacing_file {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(2)
            }
        }
        when a_page_is_created_after_the_first_key {
            let meanwhile = Meanwhile::Created;
            to lists_the_directory_again_for_the_new_page {
                have(&keys) equal(keyed(&["Page1.html", "New.html", "New.html", "Page3.html"])),
                have(listings) equal(2)
            }
        }
        when the_next_page_is_renamed_after_the_first_key {
            let meanwhile = Meanwhile::Renamed;
            to keys_the_page_by_its_new_name_from_a_new_listing {
                have(&keys) equal(keyed(&["Page1.html", "Moved.html", "Moved.html", "Page3.html"])),
                have(listings) equal(2)
            }
        }
        when the_next_page_gets_a_second_name_after_the_first_key {
            let meanwhile = Meanwhile::Linked;
            // One listing for the first key, one for the new name, and one
            // for the case rule of the page with two names at each of its
            // keys.
            to keys_the_page_by_its_new_name_from_a_new_listing {
                have(&keys) equal(keyed(&["Page1.html", "Linked.html", "Linked.html", "Page3.html"])),
                have(listings) equal(4)
            }
        }
        when the_next_page_is_keyed_while_the_first_key_lists_the_directory {
            let meanwhile = Meanwhile::KeyedWhileListed;
            to lists_the_directory_once_for_both_keys {
                have(&keys) equal(keyed(&["Page1.html", "Page2.html", "Page2.html", "Page3.html"])),
                have(listings) equal(1),
                have(met) equal(Some(Met::WaitedForTheListing))
            }
        }
        // The kind of a page decides how its own directory is listed, not
        // how the site root is listed for `sub`: the kinds stay in the site
        // root.
        when the_pages_are_in_a_subdirectory {
            let place = PagesIn::Sub;
            to lists_the_directory_and_the_site_root_once_for_every_key {
                have(&keys) equal(keyed(&["sub/Page1.html", "sub/Page2.html", "sub/Page2.html", "sub/Page3.html"])),
                have(listings) equal(1),
                have(listings_above) equal(Some(1)),
                have(kept) equal(KeptState::Names(3)),
                have(kept_above) equal(Some(KeptState::Names(1)))
            }
            when the_directory_holds_five_pages {
                let pages = Pages::Five;
                to lists_the_directory_and_the_site_root_once_for_every_key {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/Page2.html", "sub/Page2.html", "sub/Page3.html", "sub/Page4.html", "sub/Page5.html"])),
                    have(listings) equal(1),
                    have(listings_above) equal(Some(1))
                }
            }
            when the_next_page_is_replaced_after_the_first_key {
                let meanwhile = Meanwhile::Replaced;
                to lists_the_directory_again_for_the_replacing_file {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/Page2.html", "sub/Page2.html", "sub/Page3.html"])),
                    have(listings) equal(2),
                    have(listings_above) equal(Some(1))
                }
            }
            when a_page_is_created_after_the_first_key {
                let meanwhile = Meanwhile::Created;
                to lists_the_directory_again_for_the_new_page {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/New.html", "sub/New.html", "sub/Page3.html"])),
                    have(listings) equal(2),
                    have(listings_above) equal(Some(1))
                }
            }
            when the_next_page_is_renamed_after_the_first_key {
                let meanwhile = Meanwhile::Renamed;
                to keys_the_page_by_its_new_name_from_a_new_listing {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/Moved.html", "sub/Moved.html", "sub/Page3.html"])),
                    have(listings) equal(2),
                    have(listings_above) equal(Some(1))
                }
            }
            when the_next_page_gets_a_second_name_after_the_first_key {
                let meanwhile = Meanwhile::Linked;
                to keys_the_page_by_its_new_name_from_a_new_listing {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/Linked.html", "sub/Linked.html", "sub/Page3.html"])),
                    have(listings) equal(4),
                    have(listings_above) equal(Some(1))
                }
            }
            when the_next_page_is_keyed_while_the_first_key_lists_the_directory {
                let meanwhile = Meanwhile::KeyedWhileListed;
                to lists_the_directory_and_the_site_root_once_for_every_key {
                    have(&keys) equal(keyed(&["sub/Page1.html", "sub/Page2.html", "sub/Page2.html", "sub/Page3.html"])),
                    have(listings) equal(1),
                    have(listings_above) equal(Some(1)),
                    have(met) equal(Some(Met::WaitedForTheListing))
                }
            }
        }
        // Without an ASCII letter, the lookup of a name cannot tell whether
        // the site root folds case.
        when the_pages_are_in_a_directory_whose_name_has_no_ascii_letter {
            let place = PagesIn::Year;
            to lists_the_site_root_at_each_key {
                have(&keys) equal(keyed(&["2024/Page1.html", "2024/Page2.html", "2024/Page2.html", "2024/Page3.html"])),
                have(listings) equal(1),
                have(listings_above) equal(Some(4)),
                have(kept) equal(KeptState::Names(3)),
                have(kept_above) equal(Some(KeptState::Nothing))
            }
        }
    }
}

/// The leaves that need a directory with [`NameRule::Folding`]. They
/// compile with `--cfg leptos_ntex_case_folding_directory` and take their
/// directories in the directory that
/// [`crate::tests::support::root::CASE_FOLDING_DIRECTORY_VARIABLE`] names.
#[cfg(all(test, unix, leptos_ntex_case_folding_directory))]
mod in_a_directory_that_folds_case {
    use super::*;

    lets_expect! {
        expect(observe(rule, entry, spelling, seeded)) as static_work_entry_key {
            let rule = NameRule::Folding;
            let entry = Entry::Regular;
            let spelling = Spelling::AsciiCase;
            let seeded = true;
            to keys_one_entry {
                have(alias_keys_the_stored_entry) equal(true),
                have(&published) equal(None)
            }
            when request_uses_decomposed_unicode {
                let spelling = Spelling::DecomposedUnicode;
                to keys_one_entry_and_the_published_spelling {
                    have(alias_keys_the_stored_entry) equal(true),
                    have(&published) equal(Some(PathBuf::from("cafe\u{301}.html")))
                }
            }
            when entry_is_a_symlink {
                let entry = Entry::Symlink;
                to keys_one_entry {
                    have(alias_keys_the_stored_entry) equal(true),
                    have(&published) equal(None),
                    keep_other_entry_distinct
                }
                when request_uses_decomposed_unicode {
                    let spelling = Spelling::DecomposedUnicode;
                    to keys_one_entry_and_the_published_spelling {
                        have(alias_keys_the_stored_entry) equal(true),
                        have(&published) equal(Some(PathBuf::from("cafe\u{301}.html"))),
                        keep_other_entry_distinct
                    }
                }
            }
            when entries_are_hardlinked {
                let entry = Entry::Hardlinked;
                to keys_one_entry {
                    have(alias_keys_the_stored_entry) equal(true),
                    have(&published) equal(None),
                    keep_other_entry_distinct
                }
            }
            when entry_is_missing {
                let entry = Entry::Missing;
                to keys_one_future_entry {
                    have(alias_keys_the_stored_entry) equal(true),
                    have(&published) equal(None)
                }
                when the_directory_is_empty {
                    let seeded = false;
                    to keys_one_future_entry {
                        have(alias_keys_the_stored_entry) equal(true),
                        have(&published) equal(None)
                    }
                }
            }
        }
        expect(observe_replacement(rule, spelling, adopts_published_spelling)) as static_work_entry_key_after_replacement {
            let rule = NameRule::Folding;
            let spelling = Spelling::AsciiCase;
            let adopts_published_spelling = false;
            to keeps_the_pending_work_reachable_through_both_spellings {
                equal(PendingWork {
                    reached_through_the_alias: true,
                    reached_through_the_stored_spelling: true,
                })
            }
            when the_filesystem_adopts_the_published_spelling {
                let adopts_published_spelling = true;
                to keeps_the_pending_work_reachable_through_both_spellings {
                    equal(PendingWork {
                        reached_through_the_alias: true,
                        reached_through_the_stored_spelling: true,
                    })
                }
            }
            when request_uses_decomposed_unicode {
                let spelling = Spelling::DecomposedUnicode;
                to keeps_the_pending_work_reachable_through_both_spellings {
                    equal(PendingWork {
                        reached_through_the_alias: true,
                        reached_through_the_stored_spelling: true,
                    })
                }
                when the_filesystem_adopts_the_published_spelling {
                    let adopts_published_spelling = true;
                    to keeps_the_pending_work_reachable_through_both_spellings {
                        equal(PendingWork {
                            reached_through_the_alias: true,
                            reached_through_the_stored_spelling: true,
                        })
                    }
                }
            }
        }
        expect(reads(rule, place, kind, others, request)) as the_directory_reads_of_a_static_work_key {
            let rule = NameRule::Folding;
            let place = Place::Root;
            let kind = Kind::Regular;
            let others = Others::None;
            let request = Request::AsciiAlias;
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
        expect(shared_reads(rule, place, pages, meanwhile, next, spelled)) as the_directory_reads_of_the_keys_of_one_generation {
            let rule = NameRule::Folding;
            let place = PagesIn::TheRoot;
            let pages = Pages::Three;
            let meanwhile = Meanwhile::Nothing;
            let next = Next::Stored;
            let spelled = Spelled::AsStored;
            // A lookup in a directory that folds case finds an entry under
            // a former spelling of its name too, so a listing kept from an
            // earlier key cannot give the spelling that the entry has now.
            to lists_the_directory_at_each_key {
                have(&keys) equal(keyed(&["page1.html", "page2.html", "page2.html", "page3.html"])),
                have(listings) equal(4),
                have(kept) equal(KeptState::Refused)
            }
            when the_next_page_is_requested_by_its_ascii_case_alias {
                let next = Next::AsciiAlias;
                to lists_the_directory_at_each_key {
                    have(&keys) equal(keyed(&["page1.html", "page2.html", "page2.html", "page3.html"])),
                    have(listings) equal(4)
                }
            }
            when the_first_page_is_respelled_after_its_key {
                let meanwhile = Meanwhile::FirstPageRespelled;
                to keys_the_page_by_its_new_spelling {
                    have(&keys) equal(keyed(&["caf\u{e9}.html", "cafe\u{301}.html", "cafe\u{301}.html", "page3.html"])),
                    have(listings) equal(4)
                }
            }
            when the_pages_are_in_a_subdirectory {
                let place = PagesIn::Sub;
                to lists_the_directory_and_the_site_root_at_each_key {
                    have(&keys) equal(keyed(&["sub/page1.html", "sub/page2.html", "sub/page2.html", "sub/page3.html"])),
                    have(listings) equal(4),
                    have(listings_above) equal(Some(4)),
                    have(kept) equal(KeptState::Refused),
                    have(kept_above) equal(Some(KeptState::Refused))
                }
                when the_subdirectory_is_respelled_in_upper_case_after_the_first_key {
                    let meanwhile = Meanwhile::DirectoryRespelled;
                    to keys_the_directory_by_its_new_spelling {
                        have(&keys) equal(keyed(&["sub/page1.html", "SUB/page2.html", "SUB/page2.html", "SUB/page3.html"])),
                        have(listings) equal(4),
                        have(listings_above) equal(Some(4))
                    }
                }
                // Each lookup finds its entry under the spelling that the
                // entry has, which is the opposite case of the name looked
                // up.
                when the_keys_request_each_name_under_the_opposite_case_of_its_entry {
                    let spelled = Spelled::UnderTheOppositeCase;
                    to lists_the_directory_and_the_site_root_at_each_key {
                        have(&keys) equal(keyed(&["sub/page1.html", "sub/page2.html", "sub/page2.html", "sub/page3.html"])),
                        have(listings) equal(4),
                        have(listings_above) equal(Some(4)),
                        have(kept) equal(KeptState::Refused),
                        have(kept_above) equal(Some(KeptState::Refused))
                    }
                }
            }
        }
        expect(observe_directory(rule, reach, spelling, depth, page)) as static_work_directory_key {
            let rule = NameRule::Folding;
            let reach = Reach::Direct;
            let spelling = Spelling::AsciiCase;
            let depth = Depth::HeldByTheRoot;
            let page = Page::Exists;
            to keys_one_work_for_both_spellings_of_the_directory {
                have(alias_shares_the_work) equal(true),
                keep_the_other_directory_apart
            }
            when the_page_is_missing {
                let page = Page::Missing;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_is_held_by_a_directory_below_the_site_root {
                let depth = Depth::HeldByADirectory;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_holds_the_directory_of_the_page {
                let depth = Depth::AboveTheDirectoryOfThePage;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
            }
            when the_directory_is_requested_by_its_decomposed_unicode_alias {
                let spelling = Spelling::DecomposedUnicode;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
                when the_page_is_missing {
                    let page = Page::Missing;
                    to keys_one_work_for_both_spellings_of_the_directory {
                        have(alias_shares_the_work) equal(true),
                        keep_the_other_directory_apart
                    }
                }
            }
            when the_directory_is_reached_through_a_symlink {
                let reach = Reach::ThroughLink;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
                when the_link_names_the_directory_by_its_decomposed_unicode_alias {
                    let spelling = Spelling::DecomposedUnicode;
                    to keys_one_work_for_both_spellings_of_the_directory {
                        have(alias_shares_the_work) equal(true),
                        keep_the_other_directory_apart
                    }
                }
            }
            when the_directory_is_below_a_site_root_the_process_holds {
                let reach = Reach::BelowHeldRoot;
                to keys_one_work_for_both_spellings_of_the_directory {
                    have(alias_shares_the_work) equal(true),
                    keep_the_other_directory_apart
                }
                when the_directory_is_requested_by_its_decomposed_unicode_alias {
                    let spelling = Spelling::DecomposedUnicode;
                    to keys_one_work_for_both_spellings_of_the_directory {
                        have(alias_shares_the_work) equal(true),
                        keep_the_other_directory_apart
                    }
                }
            }
        }
        expect(observe_creation(rule, spelling)) as static_work_directory_key_after_creation {
            let rule = NameRule::Folding;
            let spelling = Spelling::AsciiCase;
            to keeps_the_pending_work_reachable_through_both_spellings {
                equal(PendingWork {
                    reached_through_the_alias: true,
                    reached_through_the_stored_spelling: true,
                })
            }
            when the_directory_is_requested_by_its_decomposed_unicode_alias {
                let spelling = Spelling::DecomposedUnicode;
                to keeps_the_pending_work_reachable_through_both_spellings {
                    equal(PendingWork {
                        reached_through_the_alias: true,
                        reached_through_the_stored_spelling: true,
                    })
                }
            }
        }
    }
}
