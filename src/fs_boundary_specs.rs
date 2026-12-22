//! What [`Directory::locate`] finds, by what the path names, and what
//! [`Directory::read`] reads, by what becomes of the entry and its directory
//! after a locate, and what [`Located::beside`] gives, by what its open
//! gives and whether the directory of the entry is kept, renamed or removed
//! after it; what
//! the operations of a site root reach through a
//! symlink below it, by what becomes of the path of the root after it is
//! opened, by the path of the root that an absolute target names it by,
//! by what a target names after the path of the site root and how the
//! target is written, and by the number of symlinks of a chain and the
//! length of their targets;
//! which root [`SiteRoot::of`] returns, by the path
//! that it is given and by what becomes of the path while another call
//! for it runs; and which directory the readers of the site root read:
//! the answer of a reader after a first answer of the same or another
//! reader, by what the path of the site root names after the first answer;
//! what [`open_lock_entry`] returns for a lock entry, by what its name holds
//! and whether it is created; what [`Anchor::accept`] returns, by the result
//! of the open that it is given and what the name holds after the open; what [`Anchor::open`] through either [`Anchor`]
//! opens for a lock entry, by what its name holds and the access asked; and
//! what
//! [`FileLock::acquire`] and [`FileLock::try_acquire`] return, by what the
//! locking thread holds.

use super::*;
use crate::LeptosRoutes;
use crate::platform::Access;
use crate::tests::Answered;
use crate::tests::support::{self, root::TempRoot, taken::Taken};
use leptos::{config::LeptosOptions, prelude::*};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::lets_expect;
use ntex::web::{App, test};

/// What the path that [`Directory::locate`] is given names, in a site
/// root `site` that holds the regular file `file` ("INSIDE") and the
/// directory `folder` with the regular file `folder/file` ("INSIDE"),
/// next to a directory `outside` with the regular file `outside/file`
/// ("OUTSIDE").
#[derive(Clone, Copy)]
enum Entry {
    /// `file`.
    RegularFile,
    /// `missing`, which is not there.
    Missing,
    /// `missing/file`, below a directory that is not there.
    BelowAMissingDirectory,
    /// `file/below`, below a regular file.
    BelowARegularFile,
    /// A name of 256 bytes, longer than a name of the filesystem can be.
    OverlongName,
    /// `folder`.
    Directory,
    /// `pipe`, a FIFO.
    Fifo,
    /// `link`, a relative symlink to `file`.
    RelativeSymlink,
    /// `link`, an absolute symlink to `file`.
    AbsoluteSymlink,
    /// `link`, a symlink to `nothing`, which is not there.
    DanglingSymlink,
    /// `link`, a symlink to `folder`.
    SymlinkToADirectory,
    /// `link`, a symlink to `.`, the site root.
    SymlinkToTheRoot,
    /// `link`, a symlink to `outside/file`.
    SymlinkOutOfTheRoot,
    /// `alias/file`, where `alias` is a relative symlink to `folder`.
    BehindARelativeDirectorySymlink,
    /// `alias/file`, where `alias` is an absolute symlink to `folder`.
    BehindAnAbsoluteDirectorySymlink,
    /// `alias/file`, where `alias` is a symlink to `outside`.
    BehindADirectorySymlinkOutOfTheRoot,
    /// `locked/file`, where `locked` is a directory without search
    /// permission.
    InADirectoryWithoutSearchPermission,
    /// `link`, a symlink to the absolute path of `nothing` under the path
    /// of the site root, which is not there.
    AbsoluteSymlinkToNothing,
    /// `link`, a symlink to the path of the site root.
    AbsoluteSymlinkToTheRoot,
    /// `link`, a symlink to `../site/file`, which leaves the site root and
    /// comes back to `file`.
    SymlinkOutOfTheRootAndBack,
    /// `alias/file`, where `alias` is a symlink to `../site/folder`, which
    /// leaves the site root and comes back to `folder`.
    BehindADirectorySymlinkOutOfTheRootAndBack,
    /// `up/file`, where `up` is a symlink to `alias/../sibling` and
    /// `alias` a symlink to the absolute path of `deep/inner` under the path
    /// of the site root; `deep/sibling/file` holds "INSIDE" and
    /// `sibling/file` "LEXICAL".
    BehindASymlinkUpFromTheTargetOfAnAbsoluteOne,
    /// `link`, a symlink to `abs/`, where `abs` is a symlink to the
    /// absolute path of `file` under the path of the site root.
    SymlinkWithATrailingSeparatorToAnAbsoluteSymlinkToAFile,
    /// `link`, a symlink to `link`.
    SymlinkToItself,
    /// `link`, a symlink to `other`, a symlink to `link`.
    SymlinksInACycle,
    /// `link`, a symlink to the absolute path of `other` under the path of
    /// the site root, which is a symlink to the absolute path of `link`.
    AbsoluteSymlinksInACycle,
    /// `alias/file`, where `alias` is a symlink to the absolute path of
    /// `alias` under the path of the site root.
    BehindAnAbsoluteDirectorySymlinkToItself,
}

/// The class of an [`OpenFault`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Fault {
    Absent,
    Refused,
    Failed,
}

struct RestoreMode(PathBuf);
impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = crate::tests::support::mode::set(&self.0, 0o700);
    }
}

/// The class of `fault`.
fn class(fault: OpenFault) -> Fault {
    match fault {
        OpenFault::Absent(_) => Fault::Absent,
        OpenFault::Refused(_) => Fault::Refused,
        OpenFault::Failed(_) => Fault::Failed,
    }
}

/// What the file that [`Located::open`] opens for `located` is, or the
/// class of the fault of the open or of the read.
fn entry_of(located: &Located) -> Result<OpenedEntry, Fault> {
    use std::io::Read;
    let mut opened = located.open().map_err(class)?;
    let (nonblocking, writable) = descriptor_of(&opened.file);
    let mut text = String::new();
    opened
        .file
        .read_to_string(&mut text)
        .map_err(|error| class(OpenFault::of(error)))?;
    Ok(OpenedEntry {
        text,
        nonblocking,
        writable,
    })
}

/// The content of the file of [`entry_of`].
fn content_of(located: &Located) -> Result<String, Fault> {
    entry_of(located).map(|entry| entry.text)
}

/// The content `content` that an operation reads.
fn found(content: &str) -> Result<String, Fault> {
    Ok(content.to_owned())
}

/// The content of the file at the [`Located::path`] of the file that
/// [`Directory::locate`] finds for `entry`, or the kind of the error of
/// its read, or the class of the fault of the locate.
fn located(entry: Entry) -> Result<String, Fault> {
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("located_entry");
    let site = parent.join("site");
    fs::create_dir_all(site.join("folder")).unwrap();
    fs::create_dir(parent.join("outside")).unwrap();
    fs::write(site.join("file"), "INSIDE").unwrap();
    fs::write(site.join("folder/file"), "INSIDE").unwrap();
    fs::write(parent.join("outside/file"), "OUTSIDE").unwrap();
    let overlong = "n".repeat(256);
    let mut _restore = None;
    let path = match entry {
        Entry::RegularFile => "file",
        Entry::Missing => "missing",
        Entry::BelowAMissingDirectory => "missing/file",
        Entry::BelowARegularFile => "file/below",
        Entry::OverlongName => &overlong,
        Entry::Directory => "folder",
        Entry::Fifo => {
            support::fifo::fifo(&site.join("pipe"), 0o600);
            "pipe"
        }
        Entry::RelativeSymlink => {
            symlink("file", site.join("link")).unwrap();
            "link"
        }
        Entry::AbsoluteSymlink => {
            symlink(site.join("file"), site.join("link")).unwrap();
            "link"
        }
        Entry::DanglingSymlink => {
            symlink("nothing", site.join("link")).unwrap();
            "link"
        }
        Entry::SymlinkToADirectory => {
            symlink("folder", site.join("link")).unwrap();
            "link"
        }
        Entry::SymlinkToTheRoot => {
            symlink(".", site.join("link")).unwrap();
            "link"
        }
        Entry::SymlinkOutOfTheRoot => {
            symlink("../outside/file", site.join("link")).unwrap();
            "link"
        }
        Entry::BehindARelativeDirectorySymlink => {
            symlink("folder", site.join("alias")).unwrap();
            "alias/file"
        }
        Entry::BehindAnAbsoluteDirectorySymlink => {
            symlink(site.join("folder"), site.join("alias")).unwrap();
            "alias/file"
        }
        Entry::BehindADirectorySymlinkOutOfTheRoot => {
            symlink(parent.join("outside"), site.join("alias")).unwrap();
            "alias/file"
        }
        Entry::InADirectoryWithoutSearchPermission => {
            fs::create_dir(site.join("locked")).unwrap();
            fs::write(site.join("locked/file"), "INSIDE").unwrap();
            _restore = Some(RestoreMode(site.join("locked")));
            crate::tests::support::mode::set(site.join("locked"), 0o0).unwrap();
            "locked/file"
        }
        Entry::AbsoluteSymlinkToNothing => {
            symlink(site.join("nothing"), site.join("link")).unwrap();
            "link"
        }
        Entry::AbsoluteSymlinkToTheRoot => {
            symlink(&site, site.join("link")).unwrap();
            "link"
        }
        Entry::SymlinkOutOfTheRootAndBack => {
            symlink("../site/file", site.join("link")).unwrap();
            "link"
        }
        Entry::BehindADirectorySymlinkOutOfTheRootAndBack => {
            symlink("../site/folder", site.join("alias")).unwrap();
            "alias/file"
        }
        Entry::SymlinkWithATrailingSeparatorToAnAbsoluteSymlinkToAFile => {
            symlink(site.join("file"), site.join("abs")).unwrap();
            symlink("abs/", site.join("link")).unwrap();
            "link"
        }
        Entry::BehindASymlinkUpFromTheTargetOfAnAbsoluteOne => {
            fs::create_dir_all(site.join("deep/inner")).unwrap();
            fs::create_dir_all(site.join("deep/sibling")).unwrap();
            fs::create_dir(site.join("sibling")).unwrap();
            fs::write(site.join("deep/sibling/file"), "INSIDE").unwrap();
            fs::write(site.join("sibling/file"), "LEXICAL").unwrap();
            symlink(site.join("deep/inner"), site.join("alias")).unwrap();
            symlink("alias/../sibling", site.join("up")).unwrap();
            "up/file"
        }
        Entry::SymlinkToItself => {
            symlink("link", site.join("link")).unwrap();
            "link"
        }
        Entry::SymlinksInACycle => {
            symlink("other", site.join("link")).unwrap();
            symlink("link", site.join("other")).unwrap();
            "link"
        }
        Entry::AbsoluteSymlinksInACycle => {
            symlink(site.join("other"), site.join("link")).unwrap();
            symlink(site.join("link"), site.join("other")).unwrap();
            "link"
        }
        Entry::BehindAnAbsoluteDirectorySymlinkToItself => {
            symlink(site.join("alias"), site.join("alias")).unwrap();
            "alias/file"
        }
    };
    let relative = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    let root = SiteRoot::existing(&site).unwrap();
    let located = root
        .directory()
        .locate(relative.relative())
        .map_err(class)?;
    Ok(fs::read_to_string(located.path())
        .unwrap_or_else(|error| format!("unreadable: {:?}", error.kind())))
}

/// What becomes of the entry `folder/file` of a site root `site`, or of
/// its directory `folder`, after the first locate of [`Directory::read`]
/// found it as a regular file. The site root also holds `folder/target`
/// ("TARGET") and `other/target` ("OTHER"), and lies next to a directory
/// `outside` with the regular file `outside/file` ("OUTSIDE");
/// `folder/file` holds "INSIDE".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Since {
    /// Nothing.
    Nothing,
    /// Another regular file, "REPLACED", is renamed over the entry.
    ReplacedByAnotherRegularFile,
    /// The entry loses the permission to be read.
    MadeUnreadable,
    /// `folder` is renamed to `kept` in the site root, and a symlink to
    /// `outside` takes its name.
    DirectoryMovedWithinTheRoot,
    /// `folder` is renamed to `elsewhere` beside the site root, and a
    /// symlink to `outside` takes its name.
    DirectoryMovedOutOfTheRoot,
    /// `folder` is removed with its files, and a symlink to `outside`
    /// takes its name.
    DirectoryRemoved,
    /// `folder` loses the permission to be searched.
    DirectoryMadeUnsearchable,
    /// A directory takes the name of the entry.
    ReplacedByADirectory,
    /// A directory whose mode is `000` takes the name of the entry.
    ReplacedByADirectoryWithoutPermissions,
    /// A symlink to `locked`, a directory of `folder` whose mode is `000`,
    /// takes the name of the entry.
    ReplacedByASymlinkToADirectoryWithoutPermissions,
    /// A FIFO takes the name of the entry.
    ReplacedByAFifo,
    /// A listening socket takes the name of the entry.
    ReplacedByASocket,
    /// A symlink to the absolute path of `outside/file` takes the name of
    /// the entry.
    ReplacedByASymlinkOutOfTheRoot,
    /// A symlink to `socket`, a listening socket of `folder`, takes the
    /// name of the entry.
    ReplacedByASymlinkToASocket,
    /// A symlink to `target` takes the name of the entry.
    ReplacedByARelativeSymlinkToAFileOfItsDirectory,
    /// A symlink to `../other/target` takes the name of the entry.
    ReplacedByARelativeSymlinkToAFileOfAnotherDirectory,
    /// A symlink to `folder/target` under the canonical path of the site
    /// root takes the name of the entry.
    ReplacedByAnAbsoluteSymlinkToAFileOfTheRoot,
    /// The entry is removed.
    Removed,
}

/// What becomes of the name `folder/file` when an open of a [`Located`]
/// has failed and its error is not yet classified: each value other than
/// `Nothing` removes what the name holds, if anything, and then puts what
/// it says at the name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterTheFailedOpen {
    /// Nothing.
    Nothing,
    /// Nothing is put at the name.
    Removed,
    /// A directory.
    ReplacedByADirectory,
    /// A FIFO.
    ReplacedByAFifo,
    /// A symlink to `inner`, a directory that is made in `folder` with it.
    ReplacedByASymlinkToADirectory,
    /// A symlink to `target`, the readable regular file `folder/target`.
    ReplacedByASymlinkToARegularFile,
    /// Nothing is put at the name, and then `folder` loses the permission
    /// to be searched.
    DirectoryMadeUnsearchable,
}

/// What `since` does to the site root `site` beside `parent`, and what the
/// rest of the read keeps of it: the listener of a socket, and the guard
/// that gives a mode back.
fn becomes(
    since: Since,
    parent: &Path,
) -> (
    Option<std::os::unix::net::UnixListener>,
    Option<RestoreMode>,
) {
    use std::os::unix::fs::symlink;
    let site = parent.join("site");
    let folder = site.join("folder");
    let entry = folder.join("file");
    let link_out_of_the_root = || symlink(parent.join("outside"), &folder).unwrap();
    let mut listener = None;
    let mut restore = None;
    match since {
        Since::Nothing => {}
        Since::ReplacedByAnotherRegularFile => {
            fs::write(folder.join("replacement"), "REPLACED").unwrap();
            fs::rename(folder.join("replacement"), &entry).unwrap();
        }
        Since::MadeUnreadable => {
            crate::tests::support::mode::set(&entry, 0o0).unwrap();
        }
        Since::DirectoryMovedWithinTheRoot => {
            fs::rename(&folder, site.join("kept")).unwrap();
            link_out_of_the_root();
        }
        Since::DirectoryMovedOutOfTheRoot => {
            fs::rename(&folder, parent.join("elsewhere")).unwrap();
            link_out_of_the_root();
        }
        Since::DirectoryRemoved => {
            fs::remove_dir_all(&folder).unwrap();
            link_out_of_the_root();
        }
        Since::DirectoryMadeUnsearchable => {
            restore = Some(RestoreMode(folder.clone()));
            crate::tests::support::mode::set(&folder, 0o0).unwrap();
        }
        Since::ReplacedByADirectory => {
            fs::remove_file(&entry).unwrap();
            fs::create_dir(&entry).unwrap();
        }
        Since::ReplacedByADirectoryWithoutPermissions => {
            fs::remove_file(&entry).unwrap();
            fs::create_dir(&entry).unwrap();
            restore = Some(RestoreMode(entry.clone()));
            crate::tests::support::mode::set(&entry, 0o0).unwrap();
        }
        Since::ReplacedByASymlinkToADirectoryWithoutPermissions => {
            let locked = folder.join("locked");
            fs::create_dir(&locked).unwrap();
            restore = Some(RestoreMode(locked.clone()));
            crate::tests::support::mode::set(&locked, 0o0).unwrap();
            fs::remove_file(&entry).unwrap();
            symlink("locked", &entry).unwrap();
        }
        Since::ReplacedByAFifo => {
            fs::remove_file(&entry).unwrap();
            support::fifo::fifo(&entry, 0o600);
        }
        Since::ReplacedByASocket => {
            listener =
                Some(support::socket::socket(parent, &entry).expect("the socket of the fixture"));
        }
        Since::ReplacedByASymlinkOutOfTheRoot => {
            fs::remove_file(&entry).unwrap();
            symlink(parent.join("outside/file"), &entry).unwrap();
        }
        Since::ReplacedByASymlinkToASocket => {
            listener = Some(
                support::socket::socket(parent, &folder.join("socket"))
                    .expect("the socket of the fixture"),
            );
            fs::remove_file(&entry).unwrap();
            symlink("socket", &entry).unwrap();
        }
        Since::ReplacedByARelativeSymlinkToAFileOfItsDirectory => {
            fs::remove_file(&entry).unwrap();
            symlink("target", &entry).unwrap();
        }
        Since::ReplacedByARelativeSymlinkToAFileOfAnotherDirectory => {
            fs::remove_file(&entry).unwrap();
            symlink("../other/target", &entry).unwrap();
        }
        Since::ReplacedByAnAbsoluteSymlinkToAFileOfTheRoot => {
            let canonical = site.canonicalize().expect("the canonical path of the site");
            fs::remove_file(&entry).unwrap();
            symlink(canonical.join("folder/target"), &entry).unwrap();
        }
        Since::Removed => fs::remove_file(&entry).unwrap(),
    }
    (listener, restore)
}

/// What [`Directory::read`] of the entry `folder/file` gives with
/// [`entry_of`] as its read, when `since` says what becomes of the entry
/// after the first locate of the read, `again`, when set, what becomes of
/// it after the second locate, and `after` what becomes of its name when
/// the open after the last of these locates failed: what the file is, or
/// the class of the fault.
fn opened(
    since: Since,
    again: Option<Since>,
    after: AfterTheFailedOpen,
) -> Result<OpenedEntry, Fault> {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("opened_entry");
    let site = parent.join("site");
    let folder = site.join("folder");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir(site.join("other")).unwrap();
    fs::create_dir(parent.join("outside")).unwrap();
    fs::write(folder.join("file"), "INSIDE").unwrap();
    fs::write(folder.join("target"), "TARGET").unwrap();
    fs::write(site.join("other/target"), "OTHER").unwrap();
    fs::write(parent.join("outside/file"), "OUTSIDE").unwrap();
    let root = SiteRoot::existing(&site).unwrap();
    let file = crate::path::AssetPath::parse("folder/file", 0).expect("an accepted path");
    let entry = folder.join("file");
    let (kept, keeps) = std::sync::mpsc::channel();
    let becoming = |since: Since| {
        let (parent, kept) = (parent.to_path_buf(), kept.clone());
        arm_blocking(
            BlockingStep::EntryLocated,
            Key::path(&root.directory().canonical().join("folder/file")),
            BlockingAction::Run(Box::new(move || {
                kept.send(becomes(since, &parent)).map_err(io::Error::other)
            })),
        )
    };
    let _since = becoming(since);
    let _again = again.map(becoming);
    let at_open = if again.is_some() { 2 } else { 1 };
    let _unsearchable = (after == AfterTheFailedOpen::DirectoryMadeUnsearchable)
        .then(|| RestoreMode(folder.clone()));
    let (changed, change_seen) = std::sync::mpsc::channel();
    let calls = std::cell::Cell::new(0);
    let read = root.directory().read(file.relative(), |located| {
        calls.set(calls.get() + 1);
        let _armed = (after != AfterTheFailedOpen::Nothing && calls.get() == at_open).then(|| {
            arm_blocking(
                BlockingStep::OpenFailed,
                Key::address(located.dir()),
                BlockingAction::Run(Box::new({
                    let entry = entry.clone();
                    let folder = folder.clone();
                    let changed = changed.clone();
                    move || {
                        match fs::remove_file(&entry) {
                            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                                return Err(error);
                            }
                            _ => {}
                        }
                        match after {
                            AfterTheFailedOpen::Nothing | AfterTheFailedOpen::Removed => {}
                            AfterTheFailedOpen::ReplacedByADirectory => fs::create_dir(&entry)?,
                            AfterTheFailedOpen::ReplacedByAFifo => {
                                support::fifo::fifo(&entry, 0o600)
                            }
                            AfterTheFailedOpen::ReplacedByASymlinkToADirectory => {
                                fs::create_dir(entry.with_file_name("inner"))?;
                                symlink("inner", &entry)?
                            }
                            AfterTheFailedOpen::ReplacedByASymlinkToARegularFile => {
                                symlink("target", &entry)?
                            }
                            AfterTheFailedOpen::DirectoryMadeUnsearchable => {
                                crate::tests::support::mode::set(&folder, 0o0)?
                            }
                        }
                        changed.send(()).map_err(io::Error::other)
                    }
                })),
            )
        });
        entry_of(located)
    });
    let kept: Vec<_> = keeps.try_iter().collect();
    assert_eq!(
        kept.len(),
        1 + usize::from(again.is_some()),
        "the entry changes after each of its locates that the read is given"
    );
    if let Since::DirectoryMovedWithinTheRoot
    | Since::DirectoryMovedOutOfTheRoot
    | Since::DirectoryRemoved
    | Since::ReplacedByASymlinkOutOfTheRoot = since
    {
        assert_eq!(
            fs::read_to_string(&entry).expect("the path of the entry is readable"),
            "OUTSIDE",
            "the path of the entry leads out of the site root"
        );
    }
    if after != AfterTheFailedOpen::Nothing {
        change_seen
            .try_recv()
            .expect("the name changes after the open failed");
    }
    read.unwrap_or_else(|fault| Err(class(fault)))
}

/// The site root `site` of [`taken_read`], beside `parent`, and the path of the
/// file `folder/file` below it: `folder` and `other` each hold `file`
/// ("FOLDER-FILE", "OTHER-FILE") and `target` ("FOLDER-TARGET",
/// "OTHER-TARGET"), and `outside`, next to `site`, holds `file`
/// ("OUTSIDE").
fn taken_site(parent: &Path) -> (Arc<SiteRoot>, crate::path::AssetPath) {
    let site = parent.join("site");
    for (dir, name) in [("folder", "FOLDER"), ("other", "OTHER")] {
        fs::create_dir_all(site.join(dir)).unwrap();
        fs::write(site.join(dir).join("file"), format!("{name}-FILE")).unwrap();
        fs::write(site.join(dir).join("target"), format!("{name}-TARGET")).unwrap();
    }
    fs::create_dir(parent.join("outside")).unwrap();
    fs::write(parent.join("outside/file"), "OUTSIDE").unwrap();
    let root = SiteRoot::existing(&site).unwrap();
    let file = crate::path::AssetPath::parse("folder/file", 0).expect("an accepted path");
    (root, file)
}

/// What [`Directory::read`] of `folder/file` in the site of [`taken_site`],
/// laid out by [`Taken::prepare`], gives with [`content_of`] as its read,
/// when `taken` takes the name after the first locate of the read, or,
/// without `after_the_locate`, before the read.
fn taken_read(taken: Taken, after_the_locate: bool) -> Result<String, Fault> {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    let parent = TempRoot::new("taken_entry");
    let (root, file) = taken_site(&parent);
    let (site, outside) = (parent.join("site"), parent.join("outside"));
    let _laid = taken.prepare(&site).expect("the site is laid out");
    let take = {
        let site = site.clone();
        move || taken.take(&site, &outside, "file", "target")
    };
    let (took, takes) = std::sync::mpsc::channel();
    let _armed = if after_the_locate {
        Some(arm_blocking(
            BlockingStep::EntryLocated,
            Key::path(&root.directory().canonical().join("folder/file")),
            BlockingAction::Run(Box::new(move || {
                take()?;
                took.send(()).map_err(io::Error::other)
            })),
        ))
    } else {
        take().expect("the name is taken before the read");
        took.send(()).expect("the receiver is alive");
        None
    };
    let read = root.directory().read(file.relative(), content_of);
    takes.try_recv().expect("the name is taken");
    read.unwrap_or_else(|fault| Err(class(fault)))
}

/// The values of [`Taken`] for which [`taken_read`] after the first locate gives
/// what it does not give before the read.
fn unlike_a_later_read() -> Vec<Taken> {
    Taken::ALL
        .into_iter()
        .filter(|&value| taken_read(value, true) != taken_read(value, false))
        .collect()
}

/// What becomes of the file `folder/file` of the site of [`taken_site`] in
/// [`counted_read`].
#[derive(Clone, Copy)]
enum Counted {
    /// Nothing.
    Kept,
    /// The file loses the permission to be read before the read.
    Unreadable,
    /// After each locate of the read, a symlink takes the name of the file
    /// that the locate found: `target` after the first, `../other/target`
    /// after the second.
    RelinkedAfterEachLocate,
}

/// What [`Directory::read`] of `folder/file` in the site of [`taken_site`]
/// gives with [`content_of`] as its read, when `counted` says what becomes
/// of the file, and the number of the locates of `folder/file` that the
/// read made.
fn counted_read(counted: Counted) -> (Result<String, Fault>, usize) {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    let parent = TempRoot::new("counted_entry");
    let (root, file) = taken_site(&parent);
    let folder = parent.join("site/folder");
    if let Counted::Unreadable = counted {
        crate::tests::support::mode::set(folder.join("file"), 0o0).unwrap();
    }
    let key = Key::path(&root.directory().canonical().join("folder/file"));
    let (located, locates) = std::sync::mpsc::channel();
    let after_a_locate = |relinked: Option<(&str, &'static str)>| {
        let located = located.clone();
        let relinked = relinked.map(|(name, to)| (folder.join(name), to));
        BlockingAction::Run(Box::new(move || {
            if let Some((at, to)) = &relinked {
                fs::remove_file(at)?;
                std::os::unix::fs::symlink(to, at)?;
            }
            located.send(()).map_err(io::Error::other)
        }))
    };
    let relinks = matches!(counted, Counted::RelinkedAfterEachLocate);
    let _first = arm_blocking(
        BlockingStep::EntryLocated,
        key.clone(),
        after_a_locate(relinks.then_some(("file", "target"))),
    );
    let _second = arm_blocking(
        BlockingStep::EntryLocated,
        key.clone(),
        after_a_locate(relinks.then_some(("target", "../other/target"))),
    );
    let _third = arm_blocking(BlockingStep::EntryLocated, key, after_a_locate(None));
    let read = root
        .directory()
        .read(file.relative(), content_of)
        .unwrap_or_else(|fault| Err(class(fault)));
    (read, locates.try_iter().count())
}

/// What the open that the first read of [`beside_read`] gives to
/// [`Located::beside`] gives.
#[derive(Clone, Copy)]
enum Opens {
    /// The content of the entry, read through the directory and the name
    /// that it is given.
    TheEntry,
    /// `Ok(None)`.
    Nothing,
    /// [`Fault::Failed`].
    AFailure,
}

impl From<OpenFault> for Fault {
    fn from(fault: OpenFault) -> Self {
        class(fault)
    }
}

/// What becomes of `folder` after the open of the first read of
/// [`beside_read`].
#[derive(Clone, Copy)]
enum Afterwards {
    /// Nothing.
    Kept,
    /// `folder` is renamed to `aside`, and `other` to `folder`.
    RenamedForADirectoryWithTheEntry,
    /// [`Taken::ItsDirectoryRemovedForADirectoryWithTheEntry`].
    RemovedForADirectoryWithTheEntry,
}

/// What [`Directory::read`] of `folder/file` in the site of [`taken_site`]
/// gives when its read gives what [`Located::beside`] gives with an open
/// that gives what `opens` says and then makes the change of `afterwards`
/// in its first read, and the number of the locates of `folder/file` that
/// the read made. The open of a later read gives the content of the entry.
fn beside_read(opens: Opens, afterwards: Afterwards) -> (Result<Option<String>, Fault>, usize) {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    let parent = TempRoot::new("beside_entry");
    let (root, file) = taken_site(&parent);
    let (site, outside) = (parent.join("site"), parent.join("outside"));
    let key = Key::path(&root.directory().canonical().join("folder/file"));
    let (located, locates) = std::sync::mpsc::channel();
    let _armed: Vec<_> = (0..3)
        .map(|_| {
            let located = located.clone();
            arm_blocking(
                BlockingStep::EntryLocated,
                key.clone(),
                BlockingAction::Run(Box::new(move || located.send(()).map_err(io::Error::other))),
            )
        })
        .collect();
    let reads = std::cell::Cell::new(0);
    let read = root
        .directory()
        .read(file.relative(), |located| {
            reads.set(reads.get() + 1);
            let first = reads.get() == 1;
            located.beside(|dir, name| {
                let entry = || {
                    dir.read_to_string(name)
                        .map(Some)
                        .map_err(|error| class(OpenFault::of(error)))
                };
                let opened = match opens {
                    _ if !first => entry(),
                    Opens::TheEntry => entry(),
                    Opens::Nothing => Ok(None),
                    Opens::AFailure => Err(Fault::Failed),
                };
                let changed = match afterwards {
                    _ if !first => Ok(()),
                    Afterwards::Kept => Ok(()),
                    Afterwards::RenamedForADirectoryWithTheEntry => {
                        fs::rename(site.join("folder"), site.join("aside"))
                            .and_then(|()| fs::rename(site.join("other"), site.join("folder")))
                    }
                    Afterwards::RemovedForADirectoryWithTheEntry => {
                        Taken::ItsDirectoryRemovedForADirectoryWithTheEntry
                            .take(&site, &outside, "file", "target")
                    }
                };
                changed.expect("the directory changes");
                opened
            })
        })
        .unwrap_or_else(|fault| Err(class(fault)));
    (read, locates.try_iter().count())
}

/// The operation of the kept site root that is given a path through the
/// symlink of a row, and what is read of its result.
#[derive(Clone, Copy, Debug)]
enum Operation {
    /// [`Directory::locate`], and the content of the file that
    /// [`Located::open`] opens.
    Locate,
    /// [`Directory::sibling`] `br` of the file that [`Directory::locate`]
    /// finds, and the content of the file that [`Located::open`] opens.
    Sibling,
    /// [`Directory::probe`], and the content of `file` in [`Probe::deepest`].
    Probe,
    /// [`Directory::ancestry`] of the [`Directory::probe`], and the content
    /// of `file` in the last directory that it gives, or in the root.
    Ancestry,
    /// [`Directory::destination`], with a `make` that makes a directory, and
    /// the content of `file` in the directory that it gives.
    Destination,
}

impl Operation {
    /// Whether the operation is one of the publication of a static page,
    /// which is given the path `<link>/page.html` rather than the path
    /// through the link that a reader is given.
    fn publishes(self) -> bool {
        matches!(self, Self::Probe | Self::Ancestry | Self::Destination)
    }
}

/// The symlink of the directory at the path of the site root when the
/// root is opened: its name, and the path below the root that an
/// operation is given through it.
#[derive(Clone, Copy, Debug)]
enum Link {
    /// `alias`, a symlink to the absolute path of the directory `a` under
    /// the path of the site root; the path `alias/file`.
    AbsoluteToADirectory,
    /// `link`, a symlink to the absolute path of `a/file` under the path of
    /// the site root; the path `link`.
    AbsoluteToAFile,
    /// `alias`, a symlink to `../site/a`, which leaves the site root and
    /// comes back to the directory `a`; the path `alias/file`.
    OutOfTheRootAndBack,
}

/// What the symlink of a directory names, by the name of the directory.
#[derive(Clone, Copy, Debug)]
enum Names {
    /// `a`, or `a/file` for [`Link::AbsoluteToAFile`].
    A,
    /// `b`, or `b/file`.
    B,
    /// The directory `outside` beside the site root, or `outside/file`.
    Outside,
}

/// What the symlink of the directory made at the path of the site root
/// names, when [`Change`] makes one there.
#[derive(Clone, Copy, Debug)]
enum NewLink {
    /// What the symlink of the directory that the root was opened at names.
    TheSame,
    /// The other directory, `b`.
    AnotherDirectory,
    /// Nothing: the directory has no symlink of that name.
    Nothing,
    /// The directory `outside` beside the site root.
    OutOfTheRoot,
}

/// What becomes of the path `site` of the site root after the root is
/// opened.
#[derive(Clone, Copy, Debug)]
enum Change {
    /// The directory stays.
    Nothing,
    /// The directory is renamed to another path, and a directory with the
    /// directories `a` and `b` and the symlink that [`NewLink`] says is made
    /// at the path.
    Replaced(NewLink),
    /// The directory is renamed to another path, and nothing is at the path.
    MovedAway,
    /// The directory is removed with its files.
    Removed,
    /// The path is a symlink to the directory, which is re-pointed to a
    /// directory with the directories `a` and `b` and the symlink that
    /// [`NewLink`] says.
    Repointed(NewLink),
}

/// Makes in `dir` the directories `a` and `b`, each with the files `file`
/// and `file.br` whose contents are `prefix` and the name of the
/// directory in capitals, then `-BR` for `file.br`, and the symlink of
/// `link` to what `names` says, unless it is `None`. `configured` is the
/// path of the site root, and `parent` the directory that holds it.
fn plant_link(
    dir: &Path,
    configured: &Path,
    parent: &Path,
    link: Link,
    names: Option<Names>,
    prefix: &str,
) {
    for name in ["a", "b"] {
        let capital = name.to_uppercase();
        fs::create_dir(dir.join(name)).expect("a directory of the site");
        fs::write(dir.join(name).join("file"), format!("{prefix}{capital}"))
            .expect("a file of the site");
        fs::write(
            dir.join(name).join("file.br"),
            format!("{prefix}{capital}-BR"),
        )
        .expect("a file of the site");
    }
    let Some(names) = names else { return };
    let name = match names {
        Names::A => "a",
        Names::B => "b",
        Names::Outside => "outside",
    };
    let (entry, target) = match link {
        Link::AbsoluteToADirectory => (
            "alias",
            match names {
                Names::Outside => parent.join(name),
                _ => configured.join(name),
            },
        ),
        Link::AbsoluteToAFile => (
            "link",
            match names {
                Names::Outside => parent.join(name).join("file"),
                _ => configured.join(name).join("file"),
            },
        ),
        Link::OutOfTheRootAndBack => (
            "alias",
            match names {
                Names::Outside => PathBuf::from("../outside"),
                _ => Path::new("../site").join(name),
            },
        ),
    };
    std::os::unix::fs::symlink(target, dir.join(entry)).expect("the symlink of the site");
}

/// What `operation` of the site root at `site` reads through the symlink of
/// `link`, which names the directory `a` when the root is opened, after the
/// path of the root becomes what `change` says: the content that the row
/// of [`Operation`] reads, or the class of the fault of the operation or of
/// the read.
fn through_a_link(operation: Operation, link: Link, change: Change) -> Result<String, Fault> {
    use std::{io::Read, os::unix::fs::symlink};
    let parent = TempRoot::new("link_below_the_site_root");
    let site = parent.join("site");
    fs::create_dir(parent.join("outside")).expect("the directory beside the site root");
    fs::write(parent.join("outside/file"), "OUTSIDE").expect("a file beside the site root");
    fs::write(parent.join("outside/file.br"), "OUTSIDE-BR").expect("a file beside the site root");
    let first = match change {
        Change::Repointed(_) => {
            let first = parent.join("first");
            fs::create_dir(&first).expect("the first directory");
            symlink(&first, &site).expect("the root symlink");
            first
        }
        _ => {
            fs::create_dir(&site).expect("the site root");
            site.clone()
        }
    };
    plant_link(&first, &site, &parent, link, Some(Names::A), "");
    let root = SiteRoot::existing(&site).expect("the site root resolves");
    let names = |new: NewLink| match new {
        NewLink::TheSame => Some(Names::A),
        NewLink::AnotherDirectory => Some(Names::B),
        NewLink::Nothing => None,
        NewLink::OutOfTheRoot => Some(Names::Outside),
    };
    match change {
        Change::Nothing => {}
        Change::Replaced(new) => {
            fs::rename(&site, parent.join("moved")).expect("the site root moves");
            fs::create_dir(&site).expect("a directory at the path");
            plant_link(&site, &site, &parent, link, names(new), "NEW-");
        }
        Change::MovedAway => fs::rename(&site, parent.join("moved")).expect("the site root moves"),
        Change::Removed => fs::remove_dir_all(&site).expect("the site root is removed"),
        Change::Repointed(new) => {
            let second = parent.join("second");
            fs::create_dir(&second).expect("the second directory");
            plant_link(&second, &site, &parent, link, names(new), "NEW-");
            fs::remove_file(&site).expect("the root symlink is removed");
            symlink(&second, &site).expect("the root symlink");
        }
    }
    let path = match (operation.publishes(), link) {
        (true, _) => "alias/page.html",
        (false, Link::AbsoluteToAFile) => "link",
        (false, _) => "alias/file",
    };
    let asset = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    let relative = asset.relative();
    let fault = |error: io::Error| class(OpenFault::of(error));
    let content = |dir: &Dir| dir.read_to_string("file").map_err(fault);
    let read = |located: Located| {
        let mut content = String::new();
        located
            .open()
            .map_err(class)?
            .file
            .read_to_string(&mut content)
            .map_err(fault)?;
        Ok(content)
    };
    match operation {
        Operation::Locate => read(root.directory().locate(relative).map_err(class)?),
        Operation::Sibling => {
            let located = root.directory().locate(relative).map_err(class)?;
            read(root.directory().sibling(&located, "br").map_err(class)?)
        }
        Operation::Probe => content(&root.directory().probe(relative).map_err(fault)?.deepest),
        Operation::Ancestry => {
            let probe = root.directory().probe(relative).map_err(fault)?;
            let ancestry = root.directory().ancestry(&probe).map_err(fault)?;
            content(ancestry.last().unwrap_or(root.directory().dir()))
        }
        Operation::Destination => {
            let (dir, _) = root
                .directory()
                .destination(relative, |dir, name| dir.create_dir(name))
                .map_err(fault)?;
            content(&dir)
        }
    }
}

/// What the target of the symlink `d` names after the path of the site
/// root, in a site root `site` that holds the regular files `file`
/// ("FILE") and `file.br` ("FILE-BR"), the directory `folder` with the
/// regular files `folder/file` ("FOLDER") and `folder/file.br`
/// ("FOLDER-BR"), the directory `sub` with the regular file `sub/file`
/// ("FILE"), and the symlink `tofile` to `file`.
#[derive(Clone, Copy, Debug)]
enum Form {
    /// `file/../folder`.
    UpFromARegularFile,
    /// `tofile/../folder`.
    UpFromASymlinkToARegularFile,
    /// `pipe/../folder`, where `pipe` is a FIFO.
    UpFromAFifo,
    /// `locked/../folder`, where `locked` is a directory without search
    /// permission.
    UpFromADirectoryWithoutSearchPermission,
    /// `locked/../folder`, where `locked` is a directory with search
    /// permission and without read permission.
    UpFromADirectoryWithSearchButNotRead,
    /// `locked/../folder`, where `locked` is a directory with read
    /// permission and without search permission.
    UpFromADirectoryWithReadButNotSearch,
    /// `missing/../folder`, where `missing` is not there.
    UpFromAMissingName,
    /// `file/./folder`.
    ThroughTheCurrentDirectoryOfARegularFile,
    /// `file/`.
    ARegularFileWithATrailingSeparator,
    /// `file/.`.
    ARegularFileWithATrailingDot,
    /// `folder/../folder`.
    UpFromADirectory,
    /// `folder/`.
    ADirectoryWithATrailingSeparator,
    /// `folder/.`.
    ADirectoryWithATrailingDot,
    /// `./`, the site root.
    TheDirectoryWithATrailingSeparator,
    /// `locked/`, where `locked` is a directory with read permission and
    /// without search permission.
    ADirectoryWithoutSearchWithATrailingSeparator,
    /// `locked/.`, where `locked` is a directory with read permission and
    /// without search permission.
    ADirectoryWithoutSearchWithATrailingDot,
}

/// How the target of `d` is written, and the path through `d` that a
/// lookup is given.
#[derive(Clone, Copy, Debug)]
enum Writing {
    /// `d` in the site root is a symlink to the [`Form`]; the path begins
    /// with `d`.
    Relative,
    /// `d` in the site root is a symlink to the path of the site root, a
    /// separator and the [`Form`]; the path begins with `d`.
    Absolute,
    /// `d` in the site root is a symlink to the [`Form`], and `alias` a
    /// symlink to the path of the site root; the path begins with
    /// `alias/d`.
    RelativeAfterAnAbsolute,
    /// `d` in the site root is a symlink to the path of the site root, a
    /// separator and the [`Form`], and `r` a symlink to `d`; the path
    /// begins with `r`.
    AbsoluteBehindARelative,
    /// `sub/d` is a symlink to the path of the site root, a separator and
    /// the [`Form`]; the path begins with `sub/d`.
    AbsoluteBelowADirectory,
}

/// The lookup of the kept site root that is given a path through `d`, and
/// what is read of its result. `<link>` is the beginning of the path that
/// the [`Writing`], or the fixture that runs the lookup, says.
#[derive(Clone, Copy, Debug)]
enum Lookup {
    /// [`Directory::locate`] of `<link>/file`, and the content of the file
    /// that [`Located::open`] opens.
    BelowTheLink,
    /// [`Directory::locate`] of `<link>`, and the content of the file that
    /// [`Located::open`] opens.
    TheLink,
    /// [`Directory::sibling`] `br` of the file that [`Directory::locate`]
    /// finds for `<link>/file`, and the content of the file that
    /// [`Located::open`] opens.
    Sibling,
    /// [`Directory::probe`] of `<link>/page.html`, and the content of
    /// `file` in [`Probe::deepest`].
    Probe,
    /// [`Directory::ancestry`] of the [`Directory::probe`] of
    /// `<link>/page.html`, and the content of `file` in the last directory
    /// that it gives, or in the root.
    Ancestry,
    /// [`Directory::destination`] of `<link>/page.html`, with a `make` that
    /// makes a directory, and the content of `file` in the directory that
    /// it gives.
    Destination,
}

/// What a [`Lookup`] reads through `d` in each [`Writing`] of its target.
#[derive(Debug, PartialEq, Eq)]
struct Writings {
    relative: Result<String, Fault>,
    absolute: Result<String, Fault>,
    relative_after_an_absolute: Result<String, Fault>,
    absolute_behind_a_relative: Result<String, Fault>,
    absolute_below_a_directory: Result<String, Fault>,
}

/// The same `outcome` in each [`Writing`].
fn every(outcome: Result<&str, Fault>) -> Writings {
    let outcome = outcome.map(str::to_owned);
    Writings {
        relative: outcome.clone(),
        absolute: outcome.clone(),
        relative_after_an_absolute: outcome.clone(),
        absolute_behind_a_relative: outcome.clone(),
        absolute_below_a_directory: outcome,
    }
}

/// [`every`] of `outcome` where the capability looks a name up in a
/// directory with search permission and without read permission
/// ([`crate::platform::SEARCHES_WITHOUT_READ_PERMISSION`]), and of
/// [`Fault::Failed`] elsewhere.
fn every_where_searched_without_read(outcome: Result<&str, Fault>) -> Writings {
    every(match crate::platform::SEARCHES_WITHOUT_READ_PERMISSION {
        true => outcome,
        false => Err(Fault::Failed),
    })
}

/// What `lookup` reads through `d`, whose target names what `form` says,
/// in each [`Writing`] of the target.
fn through_a_target(lookup: Lookup, form: Form) -> Writings {
    Writings {
        relative: through_a_written_target(lookup, form, Writing::Relative),
        absolute: through_a_written_target(lookup, form, Writing::Absolute),
        relative_after_an_absolute: through_a_written_target(
            lookup,
            form,
            Writing::RelativeAfterAnAbsolute,
        ),
        absolute_behind_a_relative: through_a_written_target(
            lookup,
            form,
            Writing::AbsoluteBehindARelative,
        ),
        absolute_below_a_directory: through_a_written_target(
            lookup,
            form,
            Writing::AbsoluteBelowADirectory,
        ),
    }
}

/// What `lookup` reads through `d`, whose target names what `form` says,
/// written as `writing` says: the content that the row of [`Lookup`]
/// reads, or the class of the fault of the lookup or of the read.
fn through_a_written_target(lookup: Lookup, form: Form, writing: Writing) -> Result<String, Fault> {
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("target_through_a_name");
    let site = parent.join("site");
    fs::create_dir_all(site.join("folder")).expect("the directory of the site");
    fs::write(site.join("file"), "FILE").expect("a file of the site");
    fs::write(site.join("file.br"), "FILE-BR").expect("a file of the site");
    fs::write(site.join("folder/file"), "FOLDER").expect("a file of the site");
    fs::write(site.join("folder/file.br"), "FOLDER-BR").expect("a file of the site");
    fs::create_dir(site.join("sub")).expect("a directory of the site");
    fs::write(site.join("sub/file"), "FILE").expect("a file of the site");
    symlink("file", site.join("tofile")).expect("a symlink of the site");
    let mut _restore = None;
    let mut locked = |mode: u32| {
        fs::create_dir(site.join("locked")).expect("a directory of the site");
        _restore = Some(RestoreMode(site.join("locked")));
        crate::tests::support::mode::set(site.join("locked"), mode).expect("the locked directory");
    };
    let form = match form {
        Form::UpFromARegularFile => "file/../folder",
        Form::UpFromASymlinkToARegularFile => "tofile/../folder",
        Form::UpFromAFifo => {
            support::fifo::fifo(&site.join("pipe"), 0o600);
            "pipe/../folder"
        }
        Form::UpFromADirectoryWithoutSearchPermission => {
            locked(0o0);
            "locked/../folder"
        }
        Form::UpFromADirectoryWithSearchButNotRead => {
            locked(0o100);
            "locked/../folder"
        }
        Form::UpFromADirectoryWithReadButNotSearch => {
            locked(0o600);
            "locked/../folder"
        }
        Form::UpFromAMissingName => "missing/../folder",
        Form::ThroughTheCurrentDirectoryOfARegularFile => "file/./folder",
        Form::ARegularFileWithATrailingSeparator => "file/",
        Form::ARegularFileWithATrailingDot => "file/.",
        Form::UpFromADirectory => "folder/../folder",
        Form::ADirectoryWithATrailingSeparator => "folder/",
        Form::ADirectoryWithATrailingDot => "folder/.",
        Form::TheDirectoryWithATrailingSeparator => "./",
        Form::ADirectoryWithoutSearchWithATrailingSeparator => {
            locked(0o600);
            "locked/"
        }
        Form::ADirectoryWithoutSearchWithATrailingDot => {
            locked(0o600);
            "locked/."
        }
    };
    let absolute = || {
        let mut target = site.clone().into_os_string();
        target.push("/");
        target.push(form);
        target
    };
    let prefix = match writing {
        Writing::Relative => {
            symlink(form, site.join("d")).expect("the symlink of the site");
            "d"
        }
        Writing::Absolute => {
            symlink(absolute(), site.join("d")).expect("the symlink of the site");
            "d"
        }
        Writing::RelativeAfterAnAbsolute => {
            symlink(form, site.join("d")).expect("the symlink of the site");
            symlink(&site, site.join("alias")).expect("the symlink of the site");
            "alias/d"
        }
        Writing::AbsoluteBehindARelative => {
            symlink(absolute(), site.join("d")).expect("the symlink of the site");
            symlink("d", site.join("r")).expect("the symlink of the site");
            "r"
        }
        Writing::AbsoluteBelowADirectory => {
            symlink(absolute(), site.join("sub/d")).expect("the symlink of the site");
            "sub/d"
        }
    };
    read_through(&site, prefix, lookup)
}

/// What `lookup` reads in the site root `site` through the path that
/// begins with `prefix`, the `<link>` of [`Lookup`]: the content that the
/// row of [`Lookup`] reads, or the class of the fault of the lookup or of
/// the read.
fn read_through(site: &Path, prefix: &str, lookup: Lookup) -> Result<String, Fault> {
    use std::io::Read;
    let path = match lookup {
        Lookup::BelowTheLink | Lookup::Sibling => format!("{prefix}/file"),
        Lookup::TheLink => prefix.to_owned(),
        Lookup::Probe | Lookup::Ancestry | Lookup::Destination => format!("{prefix}/page.html"),
    };
    let root = SiteRoot::existing(site).expect("the site root resolves");
    let asset = crate::path::AssetPath::parse(&path, 0).expect("an accepted path");
    let relative = asset.relative();
    let fault = |error: io::Error| class(OpenFault::of(error));
    let content = |dir: &Dir| dir.read_to_string("file").map_err(fault);
    let read = |located: Located| {
        let mut content = String::new();
        located
            .open()
            .map_err(class)?
            .file
            .read_to_string(&mut content)
            .map_err(fault)?;
        Ok(content)
    };
    match lookup {
        Lookup::BelowTheLink | Lookup::TheLink => {
            read(root.directory().locate(relative).map_err(class)?)
        }
        Lookup::Sibling => {
            let located = root.directory().locate(relative).map_err(class)?;
            read(root.directory().sibling(&located, "br").map_err(class)?)
        }
        Lookup::Probe => content(&root.directory().probe(relative).map_err(fault)?.deepest),
        Lookup::Ancestry => {
            let probe = root.directory().probe(relative).map_err(fault)?;
            let ancestry = root.directory().ancestry(&probe).map_err(fault)?;
            content(ancestry.last().unwrap_or(root.directory().dir()))
        }
        Lookup::Destination => {
            let (dir, _) = root
                .directory()
                .destination(relative, |dir, name| dir.create_dir(name))
                .map_err(fault)?;
            content(&dir)
        }
    }
}

/// What `target` is in a site root `site` that holds the regular files `x`
/// and `folder/x`. A device is not among them: making one takes a
/// privilege that the tests do not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotAFile {
    /// A FIFO without a writer.
    Fifo,
    /// A socket.
    Socket,
    /// A directory.
    Directory,
}

/// How the symlink `x.br` leads to `target`, and the path that names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leading {
    /// `x.br` is a symlink to `target`; the path is `x.br`.
    Relative,
    /// `x.br` is a symlink to the path of the site root, a separator and
    /// `target`; the path is `x.br`.
    Absolute,
    /// `x.br` is a symlink to `second`, a symlink to `target`; the path is
    /// `x.br`.
    Chain,
    /// `folder/x.br` is a symlink to `../target`, and `alias` a symlink to
    /// `folder`; the path is `alias/x.br`.
    BehindADirectorySymlink,
}

/// The lookup that the path of a [`Leading`] is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Through {
    /// [`Directory::locate`] of the path.
    Locate,
    /// [`Directory::sibling`] `br` of the file that [`Directory::locate`]
    /// finds for the path without its `.br`.
    Sibling,
}

/// A [`Leading`] and a [`Through`] whose lookup is not refused, and its
/// outcome.
type Unrefused = (Leading, Through, Result<PathBuf, Fault>);

/// Each [`Leading`] and [`Through`] whose lookup of a symlink to `target` is
/// not refused, with the path below the root that it finds or the class of
/// its fault.
fn unrefused_lookups(target: NotAFile) -> Vec<Unrefused> {
    let leadings = [
        Leading::Relative,
        Leading::Absolute,
        Leading::Chain,
        Leading::BehindADirectorySymlink,
    ];
    leadings
        .into_iter()
        .flat_map(|leading| [Through::Locate, Through::Sibling].map(|through| (leading, through)))
        .filter_map(|(leading, through)| {
            let outcome = through_a_symlink_to(target, leading, through);
            (outcome != Err(Fault::Refused)).then_some((leading, through, outcome))
        })
        .collect()
}

/// The path below the root that `through` finds for the symlink that
/// `leading` makes to `target`, or the class of its fault.
fn through_a_symlink_to(
    target: NotAFile,
    leading: Leading,
    through: Through,
) -> Result<PathBuf, Fault> {
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("not_a_file");
    let site = parent.join("site");
    fs::create_dir_all(site.join("folder")).expect("the directory of the site");
    fs::write(site.join("x"), "X").expect("a file of the site");
    fs::write(site.join("folder/x"), "X").expect("a file of the site");
    let _listener = match target {
        NotAFile::Fifo => {
            support::fifo::fifo(&site.join("target"), 0o600);
            None
        }
        NotAFile::Socket => Some(
            support::socket::socket(&parent, &site.join("target"))
                .expect("the socket of the fixture"),
        ),
        NotAFile::Directory => {
            fs::create_dir(site.join("target")).expect("the directory of the site");
            None
        }
    };
    let link = |target: &Path, name: &str| {
        symlink(target, site.join(name)).expect("a symlink of the site");
    };
    let path = match leading {
        Leading::Relative => {
            link(Path::new("target"), "x.br");
            "x.br"
        }
        Leading::Absolute => {
            link(&site.join("target"), "x.br");
            "x.br"
        }
        Leading::Chain => {
            link(Path::new("second"), "x.br");
            link(Path::new("target"), "second");
            "x.br"
        }
        Leading::BehindADirectorySymlink => {
            link(Path::new("../target"), "folder/x.br");
            link(Path::new("folder"), "alias");
            "alias/x.br"
        }
    };
    let path = match through {
        Through::Locate => path,
        Through::Sibling => path.strip_suffix(".br").expect("the path ends in .br"),
    };
    let root = SiteRoot::existing(&site).expect("the site root resolves");
    let asset = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    let located = root.directory().locate(asset.relative()).map_err(class)?;
    let located = match through {
        Through::Locate => located,
        Through::Sibling => root.directory().sibling(&located, "br").map_err(class)?,
    };
    Ok(located.entry)
}

/// How the target of the symlink of a fixture that names a path below the
/// site root in either writing is written.
#[derive(Clone, Copy, Debug)]
enum Abs {
    /// The path below the site root.
    Relative,
    /// The path of the site root, a separator and the path below it.
    Absolute,
}

/// What a [`Lookup`] reads in each writing of the target of the symlink
/// that [`Abs`] says.
#[derive(Debug, PartialEq, Eq)]
struct BothWritings {
    relative: Result<String, Fault>,
    absolute: Result<String, Fault>,
}

/// The same `outcome` in each writing of [`Abs`].
fn both(outcome: Result<&str, Fault>) -> BothWritings {
    let outcome = outcome.map(str::to_owned);
    BothWritings {
        relative: outcome.clone(),
        absolute: outcome,
    }
}

/// A directory that holds the site root `site`, removed when it is
/// dropped, and `site`, which holds the directory `folder` with the regular
/// files `folder/file` ("FOLDER") and `folder/file.br` ("FOLDER-BR").
fn site_with_folder(name: &str) -> (crate::tests::support::root::TempRoot, PathBuf) {
    let parent = TempRoot::new(name);
    let site = parent.join("site");
    fs::create_dir_all(site.join("folder")).expect("the directory of the site");
    fs::write(site.join("folder/file"), "FOLDER").expect("a file of the site");
    fs::write(site.join("folder/file.br"), "FOLDER-BR").expect("a file of the site");
    (parent, site)
}

/// The text of a target that names `path` below the site root `site`,
/// written as `abs` says.
fn written_target(site: &Path, abs: Abs, path: &str) -> std::ffi::OsString {
    match abs {
        Abs::Relative => path.into(),
        Abs::Absolute => {
            let mut target = site.as_os_str().to_owned();
            target.push("/");
            target.push(path);
            target
        }
    }
}

/// What `lookup` reads through a chain of symlinks in each writing of the
/// target of `abs`, as [`through_a_written_chain`] says.
fn through_a_chain(lookup: Lookup, before: usize, after: usize) -> BothWritings {
    BothWritings {
        relative: through_a_written_chain(lookup, before, after, Abs::Relative),
        absolute: through_a_written_chain(lookup, before, after, Abs::Absolute),
    }
}

/// What `lookup` reads through a chain of symlinks in a site root that
/// [`site_with_folder`] makes: `before` symlinks `a1`, `a2`, … each to the
/// next by its name and the last to `abs`, the symlink `abs` to `b1`, or to
/// `folder` when `after` is 0, written as `abs` says, and `after` symlinks
/// `b1`, `b2`, … each to the next by its name and the last to `folder`. The
/// `<link>` of [`Lookup`] is `a1`, or `abs` when `before` is 0.
fn through_a_written_chain(
    lookup: Lookup,
    before: usize,
    after: usize,
    abs: Abs,
) -> Result<String, Fault> {
    use std::os::unix::fs::symlink;
    let (_parent, site) = site_with_folder("chain_of_symlinks");
    let target = |path: &str| written_target(&site, abs, path);
    let name = |prefix: &str, index: usize| format!("{prefix}{index}");
    for index in 1..=before {
        let next = if index == before {
            "abs".to_owned()
        } else {
            name("a", index + 1)
        };
        symlink(next, site.join(name("a", index))).expect("a symlink of the site");
    }
    let first_after = if after == 0 {
        "folder".to_owned()
    } else {
        name("b", 1)
    };
    symlink(target(&first_after), site.join("abs")).expect("a symlink of the site");
    for index in 1..=after {
        let next = if index == after {
            "folder".to_owned()
        } else {
            name("b", index + 1)
        };
        symlink(next, site.join(name("b", index))).expect("a symlink of the site");
    }
    let link = if before == 0 {
        "abs".to_owned()
    } else {
        name("a", 1)
    };
    read_through(&site, &link, lookup)
}

/// Long targets of the symlinks `l1` and `l2` of a site root that
/// [`site_with_folder`] makes; the `<link>` of [`Lookup`] is `l1`.
#[derive(Clone, Copy, Debug)]
enum Long {
    /// `l1` is a symlink to `x/../` 450 times and `l2`, `l2` to `x/../`
    /// 450 times and `abs`, and `abs` to `folder` written as [`Abs`] says;
    /// `x` is a directory.
    BodiesBeforeTheSymlinkThatNamesTheTarget,
    /// `l1` is a symlink to `l2`, written as [`Abs`] says, followed by
    /// `/.` 1050 times, and `l2` to `folder` followed by `/.` 1050 times.
    TrailingDotsOfTwoTargets,
    /// `l1` is a symlink to `l2`, written as [`Abs`] says, followed by
    /// `/x/..` 525 times, and `l2` to `locked/y` followed by `/x/..` 525
    /// times; `locked` is a directory with read permission and without
    /// search permission, and `x` a directory.
    BodiesAfterADirectoryThatCannotBeSearched,
}

/// What `lookup` reads through `l1` in each writing that [`Abs`] says of
/// the target that `long` writes either way.
fn through_long_targets(lookup: Lookup, long: Long) -> BothWritings {
    BothWritings {
        relative: through_long_written_targets(lookup, long, Abs::Relative),
        absolute: through_long_written_targets(lookup, long, Abs::Absolute),
    }
}

/// What `lookup` reads through `l1`, whose targets are as `long` says, with
/// the target that `long` writes either way written as `abs` says.
fn through_long_written_targets(lookup: Lookup, long: Long, abs: Abs) -> Result<String, Fault> {
    use std::os::unix::fs::symlink;
    let (_parent, site) = site_with_folder("long_targets");
    let target = |path: &str| written_target(&site, abs, path);
    fs::create_dir(site.join("x")).expect("a directory of the site");
    let mut _restore = None;
    let link = |body: std::ffi::OsString, name: &str| {
        symlink(body, site.join(name)).expect("a symlink of the site");
    };
    let joined = |mut head: std::ffi::OsString, tail: &str| {
        head.push(tail);
        head
    };
    match long {
        Long::BodiesBeforeTheSymlinkThatNamesTheTarget => {
            link(format!("{}l2", "x/../".repeat(450)).into(), "l1");
            link(format!("{}abs", "x/../".repeat(450)).into(), "l2");
            link(target("folder"), "abs");
        }
        Long::TrailingDotsOfTwoTargets => {
            link(joined(target("l2"), &"/.".repeat(1050)), "l1");
            link(format!("folder{}", "/.".repeat(1050)).into(), "l2");
        }
        Long::BodiesAfterADirectoryThatCannotBeSearched => {
            fs::create_dir(site.join("locked")).expect("a directory of the site");
            _restore = Some(RestoreMode(site.join("locked")));
            crate::tests::support::mode::set(site.join("locked"), 0o600)
                .expect("the locked directory");
            link(joined(target("l2"), &"/x/..".repeat(525)), "l1");
            link(format!("locked/y{}", "/x/..".repeat(525)).into(), "l2");
        }
    }
    read_through(&site, "l1", lookup)
}

/// How the site root `site` is configured: the path that
/// [`SiteRoot::of`] is given for it.
#[derive(Clone, Copy, Debug)]
enum Configured {
    /// The path of the directory.
    ItsPath,
    /// `configured`, a symlink to the directory.
    ASymlinkToIt,
    /// The path of the directory relative to the current directory of the
    /// process.
    ARelativePath,
}

/// The path of the site root by which the target of `alias`, a symlink to
/// the directory `a` of the site root, names it.
#[derive(Clone, Copy, Debug)]
enum Spelled {
    /// The canonical path of the directory.
    Canonically,
    /// The configured path, under the current directory of the process
    /// when it is relative.
    AsConfigured,
    /// `other`, a symlink to the directory that no call of
    /// [`SiteRoot::of`] is given.
    ThroughAnotherSymlink,
    /// `second`, a symlink to the directory that a second call of
    /// [`SiteRoot::of`] is given, after the call for the configured
    /// path.
    AsASecondConfiguredPath,
}

/// What [`Directory::locate`] of `alias/file` finds in the site root that
/// [`SiteRoot::of`] returns for the path that `configured` says,
/// where `alias` is a symlink to `a` under the path of the root that
/// `spelled` says, and `a/file` holds "A": the content of the file that
/// [`Located::open`] opens, or the class of the fault.
fn spelled_link(configured: Configured, spelled: Spelled) -> Result<String, Fault> {
    use std::{io::Read, os::unix::fs::symlink};
    let parent = TempRoot::new("spelled_site_root");
    let site = parent.join("site");
    fs::create_dir_all(site.join("a")).expect("the directory of the site");
    fs::write(site.join("a/file"), "A").expect("a file of the site");
    for name in ["configured", "other", "second"] {
        symlink(&site, parent.join(name)).expect("a symlink to the site root");
    }
    let cwd = std::env::current_dir().expect("the current directory");
    let path = match configured {
        Configured::ItsPath => site.clone(),
        Configured::ASymlinkToIt => parent.join("configured"),
        Configured::ARelativePath => {
            let mut relative = PathBuf::new();
            for _ in cwd.components().skip(1) {
                relative.push("..");
            }
            relative.join(site.strip_prefix("/").expect("an absolute temporary path"))
        }
    };
    let spelling = match spelled {
        Spelled::Canonically => site.canonicalize().expect("the canonical path"),
        Spelled::AsConfigured => cwd.join(&path),
        Spelled::ThroughAnotherSymlink => parent.join("other"),
        Spelled::AsASecondConfiguredPath => parent.join("second"),
    };
    symlink(spelling.join("a"), site.join("alias")).expect("the symlink of the site");
    let root = SiteRoot::existing(&path).expect("the site root resolves");
    let _second = SiteRoot::existing(&parent.join("second")).expect("the site root resolves");
    let asset = crate::path::AssetPath::parse("alias/file", 0).expect("an accepted path");
    let located = root.directory().locate(asset.relative()).map_err(class)?;
    let mut content = String::new();
    located
        .open()
        .map_err(class)?
        .file
        .read_to_string(&mut content)
        .expect("the located file reads");
    Ok(content)
}

/// Which path the second call of [`SiteRoot::of`] is given, while the
/// root that the first call returned for the directory `site` lives.
#[derive(Clone, Copy)]
enum Second {
    /// `site`.
    TheSamePath,
    /// `alias`, a symlink to `site`.
    ASymlinkToTheDirectory,
    /// `other`, another directory.
    AnotherDirectory,
    /// `moved`, the path to which `site` was renamed after the first call.
    TheRenamedDirectory,
    /// `alias`, after `site` was renamed and a new directory was made at
    /// `site`.
    ASymlinkToADirectoryMadeAtThePath,
    /// `missing/../deep/../../site`, where `missing` does not exist and
    /// `deep` is a symlink to the directory `nest/inner`.
    ThroughAMissingDirectoryAndTheParentOfASymlink,
}

/// Whether the second call of [`SiteRoot::existing`], given the path that
/// `second` says, returns the root of the first call, which lives.
fn resolved_again(second: Second) -> bool {
    let parent = TempRoot::new("resolved_site_root");
    let site = parent.join("site");
    fs::create_dir(&site).unwrap();
    fs::create_dir(parent.join("other")).unwrap();
    std::os::unix::fs::symlink(&site, parent.join("alias")).unwrap();
    let first = SiteRoot::existing(&site).unwrap();
    let path = match second {
        Second::TheSamePath => site.clone(),
        Second::ASymlinkToTheDirectory => parent.join("alias"),
        Second::AnotherDirectory => parent.join("other"),
        Second::TheRenamedDirectory => {
            fs::rename(&site, parent.join("moved")).unwrap();
            parent.join("moved")
        }
        Second::ASymlinkToADirectoryMadeAtThePath => {
            fs::rename(&site, parent.join("moved")).unwrap();
            fs::create_dir(&site).unwrap();
            parent.join("alias")
        }
        Second::ThroughAMissingDirectoryAndTheParentOfASymlink => {
            fs::create_dir_all(parent.join("nest/inner")).unwrap();
            std::os::unix::fs::symlink(parent.join("nest/inner"), parent.join("deep")).unwrap();
            parent.join("missing/../deep/../../site")
        }
    };
    SiteRoot::existing(&path).is_ok_and(|second| Arc::ptr_eq(&first, &second))
}

/// What becomes of the path `site`, a symlink to the directory `first`,
/// after a call A of [`SiteRoot::of`] for `site` found no root for it
/// and before A opens the directory.
#[derive(Clone, Copy)]
enum BeforeTheOpen {
    /// Nothing; a call B for `site` comes after A returned.
    Nothing,
    /// A call B for `site` returns.
    ResolvedByAnotherCall,
    /// A call B for `site` returns, and `site` is re-pointed to the
    /// directory `second`.
    ResolvedAndRepointed,
    /// A call B for `site` returns, and `site` and the directory `first`
    /// are removed.
    ResolvedAndRemoved,
}

/// Whether the call A of [`SiteRoot::of`] for `site` returns the root
/// that the call B returned, which lives, when `site` becomes what
/// `before_the_open` says before A opens the directory; or the kind of the
/// error of A.
fn resolved_concurrently(before_the_open: BeforeTheOpen) -> Result<bool, io::ErrorKind> {
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("concurrent_site_root");
    let site = parent.join("site");
    fs::create_dir(parent.join("first")).unwrap();
    fs::create_dir(parent.join("second")).unwrap();
    symlink(parent.join("first"), &site).unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    let _armed = arm_blocking(
        BlockingStep::SiteRootOpening,
        Key::path(&site),
        BlockingAction::Run(Box::new({
            let site = site.clone();
            let first = parent.join("first");
            let second = parent.join("second");
            move || {
                if let BeforeTheOpen::Nothing = before_the_open {
                    return Ok(());
                }
                let other = SiteRoot::existing(&site)?;
                match before_the_open {
                    BeforeTheOpen::ResolvedAndRepointed => {
                        fs::remove_file(&site)?;
                        symlink(&second, &site)?;
                    }
                    BeforeTheOpen::ResolvedAndRemoved => {
                        fs::remove_file(&site)?;
                        fs::remove_dir(&first)?;
                    }
                    BeforeTheOpen::Nothing | BeforeTheOpen::ResolvedByAnotherCall => {}
                }
                sent.send(other).map_err(io::Error::other)
            }
        })),
    );
    let first = SiteRoot::existing(&site).map_err(|error| error.kind())?;
    let other = match received.try_recv() {
        Ok(other) => other,
        Err(_) => SiteRoot::existing(&site).expect("the later call resolves the path"),
    };
    Ok(Arc::ptr_eq(&first, &other))
}

/// A route that gives an answer of a row, and what it reads for the second
/// request.
#[derive(Clone, Copy, Debug)]
enum Reader {
    /// `file_and_error_handler`, for `/pin.txt` and then `/hello.txt`.
    FallbackFile,
    /// `file_and_error_handler`, for `/pin.txt` and then `/sibling.txt`
    /// with `Accept-Encoding: br`, whose sibling `sibling.txt.br` holds the
    /// file of the second request; `sibling.txt` holds neither file.
    FallbackSibling,
    /// `file_and_error_handler`, for `/pin.txt` and then `/link.txt`, an
    /// absolute symlink to `real.txt` under the path of the site root.
    FallbackAbsoluteSymlink,
    /// `file_and_error_handler`, for `/pin.txt` and then `/loop.txt`, an
    /// absolute symlink to `loop.txt` under the path of the site root.
    FallbackAbsoluteSymlinkToItself,
    /// `site_pkg_dir_service` of the directory `pkg`, for `/pkg/pin.js` and
    /// then `/pkg/app.js`.
    PackageFile,
    /// `site_pkg_dir_service` of the directory `pkg`, for `/pkg/pin.js` and
    /// then `/pkg/sibling.js` with `Accept-Encoding: br`, whose sibling
    /// `sibling.js.br` holds the file of the second request;
    /// `sibling.js` holds neither file.
    PackageSibling,
    /// The static routes `/pin` and `/about`, whose pages are stored as HTML
    /// files without metadata, for `/pin` and then `/about`.
    StaticHit,
    /// [`Reader::StaticHit`], with the pages stored with their metadata
    /// and the publication lock in the directory of the pages.
    StaticPairUnderTheLock,
    /// [`Reader::StaticHit`], with the pages stored with their metadata
    /// and without a publication lock.
    StaticPairWithoutTheLock,
    /// [`Reader::StaticHit`], with the page of `/about` stored as an
    /// absolute symlink to `about.html` under the path of the site root.
    StaticAbsoluteSymlinkToItself,
}

impl Reader {
    /// The request of the first answer: a file that the directory at the
    /// path of the site root holds when the row has one there.
    fn first(self) -> &'static str {
        match self {
            Self::FallbackFile
            | Self::FallbackSibling
            | Self::FallbackAbsoluteSymlink
            | Self::FallbackAbsoluteSymlinkToItself => "/pin.txt",
            Self::PackageFile | Self::PackageSibling => "/pkg/pin.js",
            Self::StaticHit
            | Self::StaticPairUnderTheLock
            | Self::StaticPairWithoutTheLock
            | Self::StaticAbsoluteSymlinkToItself => "/pin",
        }
    }

    /// The request of the second answer.
    fn second(self) -> test::TestRequest {
        let (uri, encoding) = match self {
            Self::FallbackFile => ("/hello.txt", None),
            Self::FallbackSibling => ("/sibling.txt", Some("br")),
            Self::FallbackAbsoluteSymlink => ("/link.txt", None),
            Self::FallbackAbsoluteSymlinkToItself => ("/loop.txt", None),
            Self::PackageFile => ("/pkg/app.js", None),
            Self::PackageSibling => ("/pkg/sibling.js", Some("br")),
            Self::StaticHit
            | Self::StaticPairUnderTheLock
            | Self::StaticPairWithoutTheLock
            | Self::StaticAbsoluteSymlinkToItself => ("/about", None),
        };
        let request = test::TestRequest::with_uri(uri);
        match encoding {
            Some(encoding) => request.header("accept-encoding", encoding),
            None => request,
        }
    }

    /// How the static pages of the row are stored.
    fn storage(self) -> Storage {
        match self {
            Self::StaticPairUnderTheLock => Storage::PairsUnderTheLock,
            Self::StaticPairWithoutTheLock => Storage::PairsWithoutTheLock,
            Self::StaticAbsoluteSymlinkToItself => Storage::LinkToItself,
            Self::FallbackFile
            | Self::FallbackSibling
            | Self::FallbackAbsoluteSymlink
            | Self::FallbackAbsoluteSymlinkToItself
            | Self::PackageFile
            | Self::PackageSibling
            | Self::StaticHit => Storage::Legacy,
        }
    }
}

/// What holds the site root before its path changes.
#[derive(Clone, Copy, Debug)]
enum First {
    /// The first answer of the application, by the route of the reader.
    Answer(Reader),
    /// A [`StaticRoutePolicy`](crate::StaticRoutePolicy) installed for the
    /// site root, which lives until after the second answer; the
    /// application answers no request before the second.
    Policy,
}

/// How [`plant`] stores the static pages.
#[derive(Clone, Copy, Debug)]
enum Storage {
    /// HTML files without metadata.
    Legacy,
    /// HTML files with their metadata, and the publication lock.
    PairsUnderTheLock,
    /// HTML files with their metadata, without a publication lock.
    PairsWithoutTheLock,
    /// HTML files without metadata, of which `about.html` is an absolute
    /// symlink to `about.html` under the path of the site root.
    LinkToItself,
}

/// What becomes of the path of the site root between the two answers.
#[derive(Clone, Copy, Debug)]
enum Between {
    /// The directory stays.
    Nothing,
    /// The directory is renamed to another path, and a new directory, which
    /// holds the file of the second request as [`Holds`] says, is made at
    /// the path.
    Replaced(Holds),
    /// The directory is renamed to another path, and nothing is at the path.
    MovedAway,
    /// The directory is removed with its files.
    Removed,
    /// Nothing is at the path at the first answer; after it, a directory
    /// with the file of the second request is made there.
    Created,
    /// The path is a symlink to the directory, which is re-pointed to a new
    /// directory with the file of the second request.
    Repointed,
    /// The directory is renamed to another path, and a new directory is
    /// made at the path whose `link.txt` names what [`Elsewhere`] says.
    Relinked(Elsewhere),
}

/// What `link.txt` of the directory made at the path of the site root
/// names instead of `real.txt` under that path.
#[derive(Clone, Copy, Debug)]
enum Elsewhere {
    /// `other.txt` under the path of the site root, which the directory
    /// that was at the path at the first answer holds as "OTHER".
    AnotherFile,
    /// `outside.txt` beside the site root, which holds "AFTER".
    OutOfTheRoot,
}

/// Which directory holds the file of the second request when the site root
/// is replaced.
#[derive(Clone, Copy, Debug)]
enum Holds {
    Both,
    TheFirst,
    TheNew,
}

/// What the body of an answer is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Body {
    /// The file of the directory that was at the path at the first answer.
    Before,
    /// The file of the directory made at the path after the first answer.
    After,
    /// A body that holds the shell of the file fallback.
    Shell,
    /// A body that holds the render of a page of [`Pages`] for the path that
    /// it carries.
    Rendered(String),
    /// No body.
    Empty,
    /// Any other body.
    Other(String),
}

impl Body {
    /// What the body `body` is.
    fn of(body: &[u8]) -> Body {
        let text = String::from_utf8_lossy(body);
        match body {
            b"BEFORE" => Body::Before,
            b"AFTER" => Body::After,
            b"" => Body::Empty,
            _ if text.contains("Shell") => Body::Shell,
            _ => match text
                .split_once("Rendered for [")
                .and_then(|(_, rest)| rest.split_once(']'))
            {
                Some((path, _)) => Body::Rendered(path.to_owned()),
                None => Body::Other(text.into_owned()),
            },
        }
    }
}

/// Writes the files of the readers into the directory `site`, which it
/// creates: the files of the first requests, unless `pins` is false, and
/// the files of the second requests with the content `content`, unless it
/// is `None`. The static pages are stored as `storage` says, `link.txt`
/// is a symlink to `real.txt` under `configured`, the path of the site
/// root, `loop.txt` a symlink to `loop.txt` under it, and `other.txt`
/// holds "OTHER".
fn plant(site: &Path, configured: &Path, pins: bool, content: Option<&str>, storage: Storage) {
    fs::create_dir_all(site.join("pkg")).expect("the directories of the site");
    let mut stored = Vec::new();
    if pins {
        fs::write(site.join("pin.txt"), "PIN").expect("a file of the site");
        fs::write(site.join("pkg/pin.js"), "PIN").expect("a file of the site");
        stored.push(("pin.html", "PIN"));
    }
    if let Some(content) = content {
        fs::write(site.join("hello.txt"), content).expect("a file of the site");
        fs::write(site.join("sibling.txt"), "PLAIN").expect("a file of the site");
        fs::write(site.join("sibling.txt.br"), content).expect("a file of the site");
        fs::write(site.join("real.txt"), content).expect("a file of the site");
        std::os::unix::fs::symlink(configured.join("real.txt"), site.join("link.txt"))
            .expect("a symlink of the site");
        std::os::unix::fs::symlink(configured.join("loop.txt"), site.join("loop.txt"))
            .expect("a symlink of the site");
        fs::write(site.join("other.txt"), "OTHER").expect("a file of the site");
        fs::write(site.join("pkg/app.js"), content).expect("a file of the site");
        fs::write(site.join("pkg/sibling.js"), "PLAIN").expect("a file of the site");
        fs::write(site.join("pkg/sibling.js.br"), content).expect("a file of the site");
        stored.push(("about.html", content));
    }
    for (name, html) in stored {
        if let (Storage::LinkToItself, "about.html") = (storage, name) {
            std::os::unix::fs::symlink(configured.join(name), site.join(name))
                .expect("a symlink of the site");
            continue;
        }
        fs::write(site.join(name), html).expect("a page of the site");
        if let Storage::PairsUnderTheLock | Storage::PairsWithoutTheLock = storage {
            fs::create_dir_all(site.join(".leptos-static-metadata"))
                .expect("the metadata directory");
            fs::write(
                site.join(".leptos-static-metadata").join(name),
                record_of(html),
            )
            .expect("the metadata of a page");
        }
    }
    if let Storage::PairsUnderTheLock = storage {
        fs::write(site.join(".leptos-static-publish.lock"), "").expect("the publication lock");
    }
}

/// The metadata record that 0.8.0 writes for a page with the HTML `html` and
/// without a status or header fields. Its second value is the SHA-256 digest
/// of `html`.
fn record_of(html: &str) -> &'static str {
    match html {
        "PIN" => {
            r#"[1,"709e58acb65ef4a59dbe454de9d7fd7a6f3d5c31b24d757285c60b850941071d",null,[]]"#
        }
        "BEFORE" => {
            r#"[1,"c341c7fe1027f9487e8019198223ad7af0b9cfe1564d41c7e7c4d139cd0226f3",null,[]]"#
        }
        "AFTER" => {
            r#"[1,"94c3f1415d2061d05e4cce4d33e43e26a5ad7ebcf6e89acace6e8b84240a629c",null,[]]"#
        }
        _ => panic!("no metadata record is given for the HTML {html:?}"),
    }
}

/// The render of a page of [`Pages`]: it names the path of the render.
fn rendered() -> impl IntoView {
    let path = leptos_router::hooks::use_location()
        .pathname
        .get_untracked();
    view! { <p>{format!("Rendered for [{path}]")}</p> }
}

/// The static routes of [`Reader::StaticHit`].
#[component]
fn Pages() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route
                    path=path!("/pin")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=rendered
                />
                <Route
                    path=path!("/about")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=rendered
                />
            </Routes>
        </Router>
    }
}

/// What the answer of `second` shows of who answered, and its body, when
/// the path of the site root becomes what `between` says after `first`
/// holds the site root.
async fn second_answer(first: First, second: Reader, between: Between) -> (Answered, Body) {
    let parent = TempRoot::new("site_root_representative");
    let site = parent.join("site");
    let before = match between {
        Between::Replaced(Holds::TheNew) => None,
        _ => Some("BEFORE"),
    };
    let storage = second.storage();
    match between {
        Between::Created => {}
        Between::Repointed => {
            plant(&parent.join("first"), &site, true, before, storage);
            std::os::unix::fs::symlink(parent.join("first"), &site).expect("the root symlink");
        }
        _ => plant(&site, &site, true, before, storage),
    }
    let options = LeptosOptions::builder()
        .output_name("site_root_representative")
        .site_root(site.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let (pages, _) = crate::generate_route_list_with_ssg(Pages);
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
            .configure(|cfg| {
                cfg.service(crate::site_pkg_dir_service::<(), ()>(&options));
                cfg.leptos_routes(pages, Pages);
            })
            .route(
                "/{tail}*",
                crate::file_and_error_handler::<_, (), ()>(|_: LeptosOptions| {
                    view! { <p>"Shell"</p> }
                }),
            ),
    )
    .await;
    let policy = match first {
        First::Answer(reader) => {
            let request = test::TestRequest::with_uri(reader.first()).to_request();
            test::call_service(&app, request).await;
            None
        }
        First::Policy => Some(
            crate::StaticRoutePolicy::open(
                &site,
                crate::StaticStorageLimits::new(),
                crate::StaticWorkLimits::new(),
            )
            .await
            .expect("the policy installs"),
        ),
    };
    let moved = parent.join("moved");
    match between {
        Between::Nothing => {}
        Between::Replaced(holds) => {
            fs::rename(&site, &moved).expect("the site root moves");
            let after = match holds {
                Holds::Both | Holds::TheNew => Some("AFTER"),
                Holds::TheFirst => None,
            };
            plant(&site, &site, false, after, storage);
        }
        Between::MovedAway => fs::rename(&site, &moved).expect("the site root moves"),
        Between::Removed => fs::remove_dir_all(&site).expect("the site root is removed"),
        Between::Created => plant(&site, &site, false, Some("AFTER"), storage),
        Between::Repointed => {
            plant(&parent.join("second"), &site, false, Some("AFTER"), storage);
            fs::remove_file(&site).expect("the root symlink is removed");
            std::os::unix::fs::symlink(parent.join("second"), &site).expect("the root symlink");
        }
        Between::Relinked(elsewhere) => {
            fs::rename(&site, &moved).expect("the site root moves");
            plant(&site, &site, false, None, storage);
            fs::write(parent.join("outside.txt"), "AFTER").expect("a file beside the site root");
            let target = match elsewhere {
                Elsewhere::AnotherFile => site.join("other.txt"),
                Elsewhere::OutOfTheRoot => parent.join("outside.txt"),
            };
            std::os::unix::fs::symlink(target, site.join("link.txt"))
                .expect("a symlink of the site");
        }
    }
    let request = second.second().to_request();
    let response = test::call_service(&app, request).await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let body = Body::of(&test::read_body(response).await);
    drop(policy);
    (answered, body)
}

/// The status and the body of the answer of `site_pkg_dir_service` to
/// `/pkg/app.js`, when `pkg` in the site root is a symlink to a directory
/// outside it that holds `app.js`.
async fn package_through_a_link() -> (u16, Body) {
    let parent = TempRoot::new("site_root_package_link");
    let site = parent.join("site");
    let outside = parent.join("outside");
    fs::create_dir_all(&site).expect("the site root");
    fs::create_dir_all(&outside).expect("the package directory");
    fs::write(outside.join("app.js"), "BEFORE").expect("a file of the package");
    std::os::unix::fs::symlink(&outside, site.join("pkg")).expect("the link of the package");
    let options = LeptosOptions::builder()
        .output_name("site_root_package_link")
        .site_root(site.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
            .service(crate::site_pkg_dir_service::<(), ()>(&options)),
    )
    .await;
    let request = test::TestRequest::with_uri("/pkg/app.js").to_request();
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let body = Body::of(&test::read_body(response).await);
    (status, body)
}

/// The status of the answer of `file_and_error_handler` to `/hello.txt`,
/// whose site root `locked/site` is below the directory `locked`, which
/// its owner cannot search.
async fn fallback_below_an_unsearchable_directory() -> u16 {
    let parent = TempRoot::new("site_root_unsearchable");
    let locked = parent.join("locked");
    fs::create_dir_all(locked.join("site")).expect("the site root");
    fs::write(locked.join("site/hello.txt"), "BEFORE").expect("a file of the site");
    let _restore = RestoreMode(locked.clone());
    crate::tests::support::mode::set(&locked, 0o0).expect("the locked directory");
    let options = LeptosOptions::builder()
        .output_name("site_root_unsearchable")
        .site_root(locked.join("site").to_string_lossy().into_owned())
        .build();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .route(
                "/{tail}*",
                crate::file_and_error_handler::<_, (), ()>(|_: LeptosOptions| {
                    view! { <p>"Shell"</p> }
                }),
            ),
    )
    .await;
    let request = test::TestRequest::with_uri("/hello.txt").to_request();
    test::call_service(&app, request).await.status().as_u16()
}

/// An answer of the file fallback of a site root spelled through a missing
/// directory, and that directory afterwards.
#[derive(Debug, PartialEq)]
struct ThroughAMissingDirectory {
    /// The status of the answer.
    status: u16,
    /// The body of the answer.
    body: Body,
    /// Whether the missing directory exists after the answer.
    missing_exists_after: bool,
}

/// The [`ThroughAMissingDirectory`] of the answer of
/// `file_and_error_handler` to `/hello.txt`, whose site root is spelled
/// `site/missing/..`, where `site/hello.txt` holds "BEFORE" and
/// `site/missing` does not exist.
async fn fallback_through_a_missing_directory() -> ThroughAMissingDirectory {
    let parent = TempRoot::new("site_root_parent_dir");
    let site = parent.join("site");
    fs::create_dir_all(&site).expect("the site root");
    fs::write(site.join("hello.txt"), "BEFORE").expect("a file of the site");
    let options = LeptosOptions::builder()
        .output_name("site_root_parent_dir")
        .site_root(
            site.join("missing")
                .join("..")
                .to_string_lossy()
                .into_owned(),
        )
        .build();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .route(
                "/{tail}*",
                crate::file_and_error_handler::<_, (), ()>(|_: LeptosOptions| {
                    view! { <p>"Shell"</p> }
                }),
            ),
    )
    .await;
    let request = test::TestRequest::with_uri("/hello.txt").to_request();
    let response = test::call_service(&app, request).await;
    let status = response.status().as_u16();
    let body = Body::of(&test::read_body(response).await);
    ThroughAMissingDirectory {
        status,
        body,
        missing_exists_after: site.join("missing").exists(),
    }
}

/// The status of the answer of `file_and_error_handler` to `/absolute.txt`
/// and to `/relative.txt`, each with its body, [`Body::Before`] for the
/// content of `x.txt`, in a site root `site` that holds the regular files `file.txt`
/// and `x.txt` ("BEFORE"), where `absolute.txt` is a symlink to the path of the
/// site root followed by `/file.txt/../x.txt`, and `relative.txt` a
/// symlink to `file.txt/../x.txt`.
async fn fallback_through_a_link_up_from_a_regular_file() -> [(u16, Body); 2] {
    let parent = TempRoot::new("site_root_link_up_from_a_file");
    let site = parent.join("site");
    fs::create_dir_all(&site).expect("the site root");
    fs::write(site.join("file.txt"), "FILE").expect("a file of the site");
    fs::write(site.join("x.txt"), "BEFORE").expect("a file of the site");
    let mut absolute = site.clone().into_os_string();
    absolute.push("/file.txt/../x.txt");
    std::os::unix::fs::symlink(absolute, site.join("absolute.txt")).expect("a symlink of the site");
    std::os::unix::fs::symlink("file.txt/../x.txt", site.join("relative.txt"))
        .expect("a symlink of the site");
    let options = LeptosOptions::builder()
        .output_name("site_root_link_up_from_a_file")
        .site_root(site.to_string_lossy().into_owned())
        .build();
    let app = test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .route(
                "/{tail}*",
                crate::file_and_error_handler::<_, (), ()>(|_: LeptosOptions| {
                    view! { <p>"Shell"</p> }
                }),
            ),
    )
    .await;
    let mut answers = [(0, Body::Empty), (0, Body::Empty)];
    for (answer, uri) in answers.iter_mut().zip(["/absolute.txt", "/relative.txt"]) {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let status = response.status().as_u16();
        let body = Body::of(&test::read_body(response).await);
        *answer = (status, body);
    }
    answers
}

lets_expect! {
    expect(support::runtime::run(move || second_answer(first, reader, between))) as the_site_root_representative {
        let first = First::Answer(reader);
        let between = Between::Nothing;

        when the_file_fallback_reads {
            let reader = Reader::FallbackFile;
            to serves_the_file_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_file {
                let between = Between::Replaced(Holds::Both);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_file {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_file_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_file_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_file_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when a_static_route_answered_first_and_the_directory_is_replaced {
                let first = First::Answer(Reader::StaticHit);
                let between = Between::Replaced(Holds::Both);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when a_policy_was_installed_first_and_the_directory_is_replaced {
                let first = First::Policy;
                let between = Between::Replaced(Holds::Both);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when a_policy_was_installed_first_and_the_root_symlink_is_repointed {
                let first = First::Policy;
                let between = Between::Repointed;
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when the_package_service_reads {
            let reader = Reader::PackageFile;
            to serves_the_file_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_file {
                let between = Between::Replaced(Holds::Both);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_file {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_file_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to answers_404 { equal((Answered::refusal(404), Body::Empty)) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_file_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_404 { equal((Answered::refusal(404), Body::Empty)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_file_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_file_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_file_fallback_answered_first_and_the_directory_is_replaced {
                let first = First::Answer(Reader::FallbackFile);
                let between = Between::Replaced(Holds::Both);
                to serves_the_file_of_the_new_directory { equal((Answered::without_fields(200), Body::After)) }
            }
        }

        when a_static_route_reads_its_stored_page {
            let reader = Reader::StaticHit;
            to serves_the_page_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_page {
                let between = Between::Replaced(Holds::Both);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_page {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_page_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to serves_its_render { equal((Answered::without_fields(200), Body::Rendered("/about".to_owned()))) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_page_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_500 { equal((Answered::refusal(500), Body::Empty)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_page_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_file_fallback_answered_first_and_the_directory_is_replaced {
                let first = First::Answer(Reader::FallbackFile);
                let between = Between::Replaced(Holds::Both);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_file_fallback_answered_first_and_the_directory_is_moved_away {
                let first = First::Answer(Reader::FallbackFile);
                let between = Between::MovedAway;
                to serves_the_page_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_file_fallback_answered_first_and_the_directory_without_the_page_is_replaced_by_one_with_it {
                let first = First::Answer(Reader::FallbackFile);
                let between = Between::Replaced(Holds::TheNew);
                to serves_its_render { equal((Answered::without_fields(200), Body::Rendered("/about".to_owned()))) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_file_fallback_answered_first_and_the_root_symlink_is_repointed {
                let first = First::Answer(Reader::FallbackFile);
                let between = Between::Repointed;
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when a_policy_was_installed_first_and_the_directory_is_replaced {
                let first = First::Policy;
                let between = Between::Replaced(Holds::Both);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when a_policy_was_installed_first_and_the_root_symlink_is_repointed {
                let first = First::Policy;
                let between = Between::Repointed;
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when the_file_fallback_reads_a_precompressed_sibling {
            let reader = Reader::FallbackSibling;
            to serves_the_sibling_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_sibling {
                let between = Between::Replaced(Holds::Both);
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_sibling {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_sibling_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_sibling_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_sibling_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when the_file_fallback_reads_through_an_absolute_symlink {
            let reader = Reader::FallbackAbsoluteSymlink;
            to serves_the_target { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_symlink {
                let between = Between::Replaced(Holds::Both);
                to serves_the_target_in_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_symlink {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_target_in_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_whose_symlink_names_another_file {
                let between = Between::Relinked(Elsewhere::AnotherFile);
                to serves_the_target_in_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root {
                let between = Between::Relinked(Elsewhere::OutOfTheRoot);
                to serves_the_target_in_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_symlink_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_target_in_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_404 { equal((Answered::without_fields(404), Body::Shell)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_target_in_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_target_in_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when the_file_fallback_reads_through_an_absolute_symlink_to_itself {
            let reader = Reader::FallbackAbsoluteSymlinkToItself;
            to answers_500 { equal((Answered::refusal(500), Body::Empty)) }
        }

        when a_static_route_reads_its_page_through_an_absolute_symlink_to_itself {
            let reader = Reader::StaticAbsoluteSymlinkToItself;
            to answers_500 { equal((Answered::refusal(500), Body::Empty)) }
        }

        when the_package_service_reads_a_precompressed_sibling {
            let reader = Reader::PackageSibling;
            to serves_the_sibling_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_sibling {
                let between = Between::Replaced(Holds::Both);
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_sibling {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_sibling_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to answers_404 { equal((Answered::refusal(404), Body::Empty)) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_sibling_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_404 { equal((Answered::refusal(404), Body::Empty)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_sibling_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_sibling_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when a_static_route_reads_its_page_stored_with_metadata_under_the_publication_lock {
            let reader = Reader::StaticPairUnderTheLock;
            to serves_the_page_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_page {
                let between = Between::Replaced(Holds::Both);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_page {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_page_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to serves_its_render { equal((Answered::without_fields(200), Body::Rendered("/about".to_owned()))) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_page_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_500 { equal((Answered::refusal(500), Body::Empty)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_page_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }

        when a_static_route_reads_its_page_stored_with_metadata_without_a_publication_lock {
            let reader = Reader::StaticPairWithoutTheLock;
            to serves_the_page_of_the_directory { equal((Answered::without_fields(200), Body::Before)) }
            when the_directory_is_replaced_by_one_with_the_page {
                let between = Between::Replaced(Holds::Both);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_replaced_by_one_without_the_page {
                let between = Between::Replaced(Holds::TheFirst);
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_without_the_page_is_replaced_by_one_with_it {
                let between = Between::Replaced(Holds::TheNew);
                to serves_its_render { equal((Answered::without_fields(200), Body::Rendered("/about".to_owned()))) }
            }
            when the_directory_is_moved_away {
                let between = Between::MovedAway;
                to serves_the_page_of_the_moved_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
            when the_directory_is_removed {
                let between = Between::Removed;
                to answers_500 { equal((Answered::refusal(500), Body::Empty)) }
            }
            when the_directory_is_made_after_the_first_answer {
                let between = Between::Created;
                to serves_the_page_of_the_made_directory { equal((Answered::without_fields(200), Body::After)) }
            }
            when the_root_symlink_is_repointed {
                let between = Between::Repointed;
                to serves_the_page_of_the_first_directory { equal((Answered::without_fields(200), Body::Before)) }
            }
        }
    }

    expect(support::runtime::run(fallback_below_an_unsearchable_directory)) as the_file_fallback_of_a_site_root_below_a_directory_that_cannot_be_searched {
        to fails_the_lookup { equal(500) }
    }
    expect(support::runtime::run(fallback_through_a_missing_directory)) as the_file_fallback_of_a_site_root_spelled_through_a_missing_directory_and_its_parent {
        to serves_the_file_of_the_directory_above_without_making_the_missing_one { equal(ThroughAMissingDirectory { status: 200, body: Body::Before, missing_exists_after: false }) }
    }
    expect(support::runtime::run(package_through_a_link)) as the_package_directory_behind_a_link {
        to serves_the_file_of_the_linked_directory { equal((200, Body::Before)) }
    }
    expect(support::runtime::run(fallback_through_a_link_up_from_a_regular_file)) as the_file_fallback_through_a_link_whose_target_goes_up_from_a_regular_file {
        to answers_both_targets_with_404_without_the_content_of_x { equal([(404, Body::Shell), (404, Body::Shell)]) }
    }


    expect(support::blocking::bounded("the lookup of an entry", move || located(entry))) as the_located_entry {
        let entry = Entry::RegularFile;
        to finds_the_regular_file { equal(Ok("INSIDE".to_owned())) }
        when the_name_is_missing { let entry = Entry::Missing; to is_absent { equal(Err(Fault::Absent)) } }
        when the_directory_of_the_name_is_missing { let entry = Entry::BelowAMissingDirectory; to is_absent { equal(Err(Fault::Absent)) } }
        when the_name_is_below_a_regular_file { let entry = Entry::BelowARegularFile; to is_absent { equal(Err(Fault::Absent)) } }
        when the_name_is_longer_than_the_filesystem_takes { let entry = Entry::OverlongName; to is_absent { equal(Err(Fault::Absent)) } }
        when the_entry_is_a_directory { let entry = Entry::Directory; to is_refused { equal(Err(Fault::Refused)) } }
        when the_entry_is_a_fifo { let entry = Entry::Fifo; to is_refused { equal(Err(Fault::Refused)) } }
        when the_entry_is_a_relative_symlink_to_a_file_of_the_root { let entry = Entry::RelativeSymlink; to finds_the_target { equal(Ok("INSIDE".to_owned())) } }
        when the_entry_is_an_absolute_symlink_to_a_file_of_the_root { let entry = Entry::AbsoluteSymlink; to finds_the_target { equal(Ok("INSIDE".to_owned())) } }
        when the_entry_is_a_symlink_to_nothing { let entry = Entry::DanglingSymlink; to is_absent { equal(Err(Fault::Absent)) } }
        when the_entry_is_a_symlink_to_a_directory { let entry = Entry::SymlinkToADirectory; to is_refused { equal(Err(Fault::Refused)) } }
        when the_entry_is_a_symlink_to_the_root { let entry = Entry::SymlinkToTheRoot; to is_refused { equal(Err(Fault::Refused)) } }
        when the_entry_is_a_symlink_out_of_the_root { let entry = Entry::SymlinkOutOfTheRoot; to is_refused { equal(Err(Fault::Refused)) } }
        when the_directory_is_a_relative_symlink_to_a_directory_of_the_root { let entry = Entry::BehindARelativeDirectorySymlink; to finds_the_file_of_the_target { equal(Ok("INSIDE".to_owned())) } }
        when the_directory_is_an_absolute_symlink_to_a_directory_of_the_root { let entry = Entry::BehindAnAbsoluteDirectorySymlink; to finds_the_file_of_the_target { equal(Ok("INSIDE".to_owned())) } }
        when the_directory_is_a_symlink_out_of_the_root { let entry = Entry::BehindADirectorySymlinkOutOfTheRoot; to is_refused { equal(Err(Fault::Refused)) } }
        when the_directory_cannot_be_searched { let entry = Entry::InADirectoryWithoutSearchPermission; to fails { equal(Err(Fault::Failed)) } }
        when the_entry_is_an_absolute_symlink_to_nothing { let entry = Entry::AbsoluteSymlinkToNothing; to is_absent { equal(Err(Fault::Absent)) } }
        when the_entry_is_an_absolute_symlink_to_the_root { let entry = Entry::AbsoluteSymlinkToTheRoot; to is_refused { equal(Err(Fault::Refused)) } }
        when the_entry_is_a_symlink_out_of_the_root_and_back { let entry = Entry::SymlinkOutOfTheRootAndBack; to is_refused { equal(Err(Fault::Refused)) } }
        when the_directory_is_a_symlink_out_of_the_root_and_back { let entry = Entry::BehindADirectorySymlinkOutOfTheRootAndBack; to is_refused { equal(Err(Fault::Refused)) } }
        when the_directory_is_a_symlink_up_from_the_target_of_an_absolute_one { let entry = Entry::BehindASymlinkUpFromTheTargetOfAnAbsoluteOne; to finds_the_file_beside_that_target { equal(Ok("INSIDE".to_owned())) } }
        when the_entry_is_a_symlink_with_a_trailing_separator_to_an_absolute_symlink_to_a_file { let entry = Entry::SymlinkWithATrailingSeparatorToAnAbsoluteSymlinkToAFile; to is_absent { equal(Err(Fault::Absent)) } }
        when the_entry_is_a_symlink_to_itself { let entry = Entry::SymlinkToItself; to fails { equal(Err(Fault::Failed)) } }
        when the_entry_is_one_of_symlinks_in_a_cycle { let entry = Entry::SymlinksInACycle; to fails { equal(Err(Fault::Failed)) } }
        when the_entry_is_one_of_absolute_symlinks_in_a_cycle { let entry = Entry::AbsoluteSymlinksInACycle; to fails { equal(Err(Fault::Failed)) } }
        when the_directory_is_an_absolute_symlink_to_itself { let entry = Entry::BehindAnAbsoluteDirectorySymlinkToItself; to fails { equal(Err(Fault::Failed)) } }
    }
    expect(through_a_link(operation, link, change)) as a_path_through_a_symlink_below_the_kept_site_root {
        let change = Change::Nothing;
        when it_is_located {
            let operation = Operation::Locate;
            when the_symlink_is_an_absolute_one_to_a_directory {
                let link = Link::AbsoluteToADirectory;
                to finds_the_file_of_the_kept_target { equal(found("A")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to finds_the_file_of_the_kept_target { equal(found("A")) } }
            }
            when the_symlink_is_an_absolute_one_to_a_file {
                let link = Link::AbsoluteToAFile;
                to finds_the_file_of_the_kept_target { equal(found("A")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to finds_the_file_of_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to finds_the_file_of_the_kept_target { equal(found("A")) } }
            }
            when the_symlink_leaves_the_root_and_comes_back {
                let link = Link::OutOfTheRootAndBack;
                to is_refused { equal(Err(Fault::Refused)) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
        when its_sibling_is_located {
            let operation = Operation::Sibling;
            when the_symlink_is_an_absolute_one_to_a_directory {
                let link = Link::AbsoluteToADirectory;
                to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
            }
            when the_symlink_is_an_absolute_one_to_a_file {
                let link = Link::AbsoluteToAFile;
                to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to finds_the_sibling_in_the_kept_target { equal(found("A-BR")) } }
            }
            when the_symlink_leaves_the_root_and_comes_back {
                let link = Link::OutOfTheRootAndBack;
                to is_refused { equal(Err(Fault::Refused)) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
        when it_is_probed_for_a_publication {
            let operation = Operation::Probe;
            when the_symlink_is_an_absolute_one_to_a_directory {
                let link = Link::AbsoluteToADirectory;
                to reaches_the_kept_target { equal(found("A")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to reaches_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to reaches_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to reaches_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to reaches_the_kept_target { equal(found("A")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to reaches_the_kept_target { equal(found("A")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to reaches_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to reaches_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to reaches_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to reaches_the_kept_target { equal(found("A")) } }
            }
            when the_symlink_leaves_the_root_and_comes_back {
                let link = Link::OutOfTheRootAndBack;
                to is_refused { equal(Err(Fault::Refused)) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
        when the_ancestry_of_its_probe_is_opened {
            let operation = Operation::Ancestry;
            when the_symlink_is_an_absolute_one_to_a_directory {
                let link = Link::AbsoluteToADirectory;
                to ends_at_the_kept_target { equal(found("A")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to ends_at_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to ends_at_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to ends_at_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to ends_at_the_kept_target { equal(found("A")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to ends_at_the_kept_target { equal(found("A")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to ends_at_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to ends_at_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to ends_at_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to ends_at_the_kept_target { equal(found("A")) } }
            }
            when the_symlink_leaves_the_root_and_comes_back {
                let link = Link::OutOfTheRootAndBack;
                to is_refused { equal(Err(Fault::Refused)) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
        when its_destination_is_opened {
            let operation = Operation::Destination;
            when the_symlink_is_an_absolute_one_to_a_directory {
                let link = Link::AbsoluteToADirectory;
                to opens_the_kept_target { equal(found("A")) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to opens_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to opens_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to opens_the_kept_target { equal(found("A")) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to opens_the_kept_target { equal(found("A")) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to opens_the_kept_target { equal(found("A")) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to opens_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to opens_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to opens_the_kept_target { equal(found("A")) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to opens_the_kept_target { equal(found("A")) } }
            }
            when the_symlink_leaves_the_root_and_comes_back {
                let link = Link::OutOfTheRootAndBack;
                to is_refused { equal(Err(Fault::Refused)) }
                when the_directory_is_replaced_by_one_whose_symlink_names_the_same { let change = Change::Replaced(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_names_another_directory { let change = Change::Replaced(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_without_the_symlink { let change = Change::Replaced(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_replaced_by_one_whose_symlink_leaves_the_root { let change = Change::Replaced(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_moved_away { let change = Change::MovedAway; to is_refused { equal(Err(Fault::Refused)) } }
                when the_directory_is_removed { let change = Change::Removed; to is_absent { equal(Err(Fault::Absent)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_the_same { let change = Change::Repointed(NewLink::TheSame); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_names_another_directory { let change = Change::Repointed(NewLink::AnotherDirectory); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_without_the_symlink { let change = Change::Repointed(NewLink::Nothing); to is_refused { equal(Err(Fault::Refused)) } }
                when the_root_symlink_is_repointed_to_a_directory_whose_symlink_leaves_the_root { let change = Change::Repointed(NewLink::OutOfTheRoot); to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
    }
    expect(spelled_link(configured, spelled)) as a_symlink_that_spells_the_path_of_the_kept_site_root {
        let spelled = Spelled::Canonically;
        when the_root_is_configured_by_its_path {
            let configured = Configured::ItsPath;
            to finds_the_file_of_the_target_by_the_canonical_path { equal(found("A")) }
            when it_spells_the_configured_path { let spelled = Spelled::AsConfigured; to finds_the_file_of_the_target { equal(found("A")) } }
            when it_spells_another_symlink_to_the_root { let spelled = Spelled::ThroughAnotherSymlink; to is_refused { equal(Err(Fault::Refused)) } }
            when it_spells_a_path_that_a_later_resolution_was_given { let spelled = Spelled::AsASecondConfiguredPath; to finds_the_file_of_the_target { equal(found("A")) } }
        }
        when the_root_is_configured_by_a_symlink_to_it {
            let configured = Configured::ASymlinkToIt;
            to finds_the_file_of_the_target_by_the_canonical_path { equal(found("A")) }
            when it_spells_the_configured_path { let spelled = Spelled::AsConfigured; to finds_the_file_of_the_target { equal(found("A")) } }
            when it_spells_another_symlink_to_the_root { let spelled = Spelled::ThroughAnotherSymlink; to is_refused { equal(Err(Fault::Refused)) } }
            when it_spells_a_path_that_a_later_resolution_was_given { let spelled = Spelled::AsASecondConfiguredPath; to finds_the_file_of_the_target { equal(found("A")) } }
        }
        when the_root_is_configured_by_a_relative_path {
            let configured = Configured::ARelativePath;
            to finds_the_file_of_the_target_by_the_canonical_path { equal(found("A")) }
            when it_spells_the_configured_path { let spelled = Spelled::AsConfigured; to finds_the_file_of_the_target { equal(found("A")) } }
            when it_spells_another_symlink_to_the_root { let spelled = Spelled::ThroughAnotherSymlink; to is_refused { equal(Err(Fault::Refused)) } }
            when it_spells_a_path_that_a_later_resolution_was_given { let spelled = Spelled::AsASecondConfiguredPath; to finds_the_file_of_the_target { equal(found("A")) } }
        }
    }
    expect(support::blocking::bounded("the lookup through a symlink", move || through_a_target(lookup, form))) as a_symlink_whose_target_names_a_path_through_another_name {
        let lookup = Lookup::BelowTheLink;
        when its_target_goes_up_from_a_regular_file {
            let form = Form::UpFromARegularFile;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_goes_up_from_a_symlink_to_a_regular_file {
            let form = Form::UpFromASymlinkToARegularFile;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_goes_up_from_a_fifo {
            let form = Form::UpFromAFifo;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_goes_up_from_a_directory_that_cannot_be_searched {
            let form = Form::UpFromADirectoryWithoutSearchPermission;
            to fails_in_every_writing { equal(every(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
        }
        when its_target_goes_up_from_a_directory_that_can_be_searched_but_not_read {
            let form = Form::UpFromADirectoryWithSearchButNotRead;
            to finds_the_file_of_folder_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_every_writing_where_searched_without_read { equal(every_where_searched_without_read(Ok("FOLDER"))) } }
        }
        when its_target_goes_up_from_a_directory_that_can_be_read_but_not_searched {
            let form = Form::UpFromADirectoryWithReadButNotSearch;
            to fails_in_every_writing { equal(every(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
        }
        when its_target_goes_up_from_a_name_that_is_not_there {
            let form = Form::UpFromAMissingName;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_goes_through_the_current_directory_of_a_regular_file {
            let form = Form::ThroughTheCurrentDirectoryOfARegularFile;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_is_a_regular_file_with_a_trailing_separator {
            let form = Form::ARegularFileWithATrailingSeparator;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_is_a_regular_file_with_a_trailing_dot {
            let form = Form::ARegularFileWithATrailingDot;
            to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to is_absent_in_every_writing { equal(every(Err(Fault::Absent))) } }
        }
        when its_target_goes_up_from_a_directory {
            let form = Form::UpFromADirectory;
            to finds_the_file_of_folder_in_every_writing { equal(every(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing { equal(every(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_every_writing { equal(every(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
        }
        when its_target_is_a_directory_with_a_trailing_separator {
            let form = Form::ADirectoryWithATrailingSeparator;
            to finds_the_file_of_folder_in_every_writing { equal(every(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing { equal(every(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_every_writing { equal(every(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
        }
        when its_target_is_a_directory_with_a_trailing_dot {
            let form = Form::ADirectoryWithATrailingDot;
            to finds_the_file_of_folder_in_every_writing { equal(every(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing { equal(every(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_every_writing { equal(every(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_every_writing { equal(every(Ok("FOLDER"))) } }
        }
        when its_target_is_its_own_directory_with_a_trailing_separator {
            let form = Form::TheDirectoryWithATrailingSeparator;
            to finds_the_file_of_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing { equal(every(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_the_directory_that_holds_the_symlink_in_every_writing { equal(every(Ok("FILE"))) } }
        }
        when its_target_is_a_directory_that_cannot_be_searched_with_a_trailing_separator {
            let form = Form::ADirectoryWithoutSearchWithATrailingSeparator;
            to fails_in_every_writing { equal(every(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_every_writing { equal(every(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
        }
        when its_target_is_a_directory_that_cannot_be_searched_with_a_trailing_dot {
            let form = Form::ADirectoryWithoutSearchWithATrailingDot;
            to fails_in_every_writing { equal(every(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_every_writing { equal(every(Err(Fault::Failed))) } }
        }
    }
    expect(through_a_chain(lookup, before, after)) as a_path_through_a_chain_of_symlinks_around_abs {
        let lookup = Lookup::BelowTheLink;
        when forty_symlinks_are_followed_on_both_sides_of_abs {
            let before = 25; let after = 14;
            to finds_the_file_of_folder_in_both_writings { equal(both(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_both_writings { equal(both(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_both_writings { equal(both(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
        }
        when forty_symlinks_are_followed_all_before_abs {
            let before = 39; let after = 0;
            to finds_the_file_of_folder_in_both_writings { equal(both(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_both_writings { equal(both(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_both_writings { equal(both(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
        }
        when forty_symlinks_are_followed_all_after_abs {
            let before = 0; let after = 39;
            to finds_the_file_of_folder_in_both_writings { equal(both(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_both_writings { equal(both(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_both_writings { equal(both(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
        }
        when forty_one_symlinks_are_followed_on_both_sides_of_abs {
            let before = 25; let after = 15;
            to fails_in_both_writings { equal(both(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
        }
        when forty_one_symlinks_are_followed_all_before_abs {
            let before = 40; let after = 0;
            to fails_in_both_writings { equal(both(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
        }
        when forty_one_symlinks_are_followed_all_after_abs {
            let before = 0; let after = 40;
            to fails_in_both_writings { equal(both(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
        }
        when fifty_one_symlinks_are_followed_on_both_sides_of_abs {
            let before = 25; let after = 25;
            to fails_in_both_writings { equal(both(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
        }
    }
    expect(through_long_targets(lookup, long)) as a_path_through_symlinks_with_long_targets {
        let lookup = Lookup::BelowTheLink;
        when two_long_bodies_come_before_abs {
            let long = Long::BodiesBeforeTheSymlinkThatNamesTheTarget;
            to finds_the_file_of_folder_in_both_writings { equal(both(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_both_writings { equal(both(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_both_writings { equal(both(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
        }
        when two_targets_end_with_long_trailing_dots {
            let long = Long::TrailingDotsOfTwoTargets;
            to finds_the_file_of_folder_in_both_writings { equal(both(Ok("FOLDER"))) }
            when it_is_located { let lookup = Lookup::TheLink; to is_refused_as_a_directory_in_both_writings { equal(both(Err(Fault::Refused))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to finds_the_sibling_in_folder_in_both_writings { equal(both(Ok("FOLDER-BR"))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to gives_folder_in_both_writings { equal(both(Ok("FOLDER"))) } }
        }
        when long_bodies_follow_a_directory_that_cannot_be_searched {
            let long = Long::BodiesAfterADirectoryThatCannotBeSearched;
            to fails_in_both_writings { equal(both(Err(Fault::Failed))) }
            when it_is_located { let lookup = Lookup::TheLink; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_sibling_of_a_file_below_it_is_located { let lookup = Lookup::Sibling; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when a_page_below_it_is_probed { let lookup = Lookup::Probe; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_ancestry_of_a_page_below_it_is_taken { let lookup = Lookup::Ancestry; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
            when the_directory_of_a_page_below_it_is_made { let lookup = Lookup::Destination; to fails_in_both_writings { equal(both(Err(Fault::Failed))) } }
        }
    }
    expect(resolved_again(second)) as the_resolved_site_root {
        let second = Second::TheSamePath;
        to is_the_living_root { be_true }
        when a_symlink_to_the_directory_is_given { let second = Second::ASymlinkToTheDirectory; to is_the_living_root { be_true } }
        when another_directory_is_given { let second = Second::AnotherDirectory; to is_another_root { be_false } }
        when the_path_to_which_the_directory_was_renamed_is_given { let second = Second::TheRenamedDirectory; to is_the_living_root { be_true } }
        when a_symlink_to_a_directory_made_at_the_path_of_the_renamed_one_is_given { let second = Second::ASymlinkToADirectoryMadeAtThePath; to is_another_root { be_false } }
        when a_spelling_through_a_missing_directory_and_the_parent_of_a_symlink_is_given { let second = Second::ThroughAMissingDirectoryAndTheParentOfASymlink; to is_the_living_root { be_true } }
    }
    expect(resolved_concurrently(before_the_open)) as the_concurrently_resolved_site_root {
        let before_the_open = BeforeTheOpen::Nothing;
        to is_the_root_of_the_later_call { equal(Ok(true)) }
        when another_call_resolves_the_path_before_the_open {
            let before_the_open = BeforeTheOpen::ResolvedByAnotherCall;
            to is_the_root_of_the_other_call { equal(Ok(true)) }
        }
        when another_call_resolves_the_path_and_the_symlink_is_repointed_before_the_open {
            let before_the_open = BeforeTheOpen::ResolvedAndRepointed;
            to is_the_root_of_the_other_call { equal(Ok(true)) }
        }
        when another_call_resolves_the_path_and_the_path_is_removed_before_the_open {
            let before_the_open = BeforeTheOpen::ResolvedAndRemoved;
            to is_the_root_of_the_other_call { equal(Ok(true)) }
        }
    }
    expect(support::blocking::bounded("the read of a located entry", move || opened(since, again, after))) as the_read_located_entry {
        let since = Since::Nothing;
        let again = None;
        let after = AfterTheFailedOpen::Nothing;
        to opens_the_file { equal(nonblocking("INSIDE")) }
        when another_regular_file_replaced_the_file { let since = Since::ReplacedByAnotherRegularFile; to opens_the_file_that_the_name_holds { equal(nonblocking("REPLACED")) } }
        when the_file_can_no_longer_be_read {
            let since = Since::MadeUnreadable;
            // The open after the second locate fails as the first did, and
            // the read gives its error.
            let again = Some(Since::Nothing);
            to fails { equal(Err(Fault::Failed)) }
            when it_is_removed_after_the_open_failed { let after = AfterTheFailedOpen::Removed; to fails { equal(Err(Fault::Failed)) } }
            // Without a second open, a directory that takes the name after
            // the open failed cannot be told from a directory without
            // permissions that was there.
            when a_directory_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByADirectory; to is_refused { equal(Err(Fault::Refused)) } }
            when a_fifo_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByAFifo; to is_refused { equal(Err(Fault::Refused)) } }
            when a_symlink_to_a_directory_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByASymlinkToADirectory; to is_refused { equal(Err(Fault::Refused)) } }
            when a_symlink_to_a_regular_file_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByASymlinkToARegularFile; to fails { equal(Err(Fault::Failed)) } }
            when it_is_removed_after_the_second_locate {
                let again = Some(Since::Removed);
                to is_absent { equal(Err(Fault::Absent)) }
                when a_symlink_to_a_regular_file_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByASymlinkToARegularFile; to is_absent { equal(Err(Fault::Absent)) } }
                when its_directory_can_no_longer_be_searched_after_the_open_failed { let after = AfterTheFailedOpen::DirectoryMadeUnsearchable; to is_absent { equal(Err(Fault::Absent)) } }
            }
            when a_socket_takes_its_name_after_the_second_locate {
                let again = Some(Since::ReplacedByASocket);
                to is_refused { equal(Err(Fault::Refused)) }
                when the_socket_is_removed_after_the_open_failed { let after = AfterTheFailedOpen::Removed; to is_refused { equal(Err(Fault::Refused)) } }
            }
        }
        when its_directory_was_moved_within_the_root_and_a_symlink_out_of_the_root_took_its_path { let since = Since::DirectoryMovedWithinTheRoot; to opens_the_located_file { equal(nonblocking("INSIDE")) } }
        when its_directory_was_moved_out_of_the_root_and_a_symlink_out_of_the_root_took_its_path { let since = Since::DirectoryMovedOutOfTheRoot; to opens_the_located_file { equal(nonblocking("INSIDE")) } }
        when its_directory_was_removed_and_a_symlink_out_of_the_root_took_its_path { let since = Since::DirectoryRemoved; to is_refused { equal(Err(Fault::Refused)) } }
        when its_directory_can_no_longer_be_searched { let since = Since::DirectoryMadeUnsearchable; to fails { equal(Err(Fault::Failed)) } }
        when a_directory_replaced_the_file { let since = Since::ReplacedByADirectory; to is_refused { equal(Err(Fault::Refused)) } }
        when a_directory_without_permissions_replaced_the_file { let since = Since::ReplacedByADirectoryWithoutPermissions; to is_refused { equal(Err(Fault::Refused)) } }
        when a_symlink_to_a_directory_without_permissions_replaced_the_file { let since = Since::ReplacedByASymlinkToADirectoryWithoutPermissions; to is_refused { equal(Err(Fault::Refused)) } }
        when a_fifo_replaced_the_file { let since = Since::ReplacedByAFifo; to is_refused_without_waiting_for_a_writer { equal(Err(Fault::Refused)) } }
        when a_socket_replaced_the_file {
            let since = Since::ReplacedByASocket;
            to is_refused { equal(Err(Fault::Refused)) }
            when the_socket_is_removed_after_the_open_failed { let after = AfterTheFailedOpen::Removed; to is_absent { equal(Err(Fault::Absent)) } }
        }
        when a_symlink_out_of_the_root_replaced_the_file { let since = Since::ReplacedByASymlinkOutOfTheRoot; to is_refused { equal(Err(Fault::Refused)) } }
        when a_symlink_to_a_socket_replaced_the_file { let since = Since::ReplacedByASymlinkToASocket; to is_refused { equal(Err(Fault::Refused)) } }
        when a_relative_symlink_to_a_file_of_its_directory_replaced_the_file { let since = Since::ReplacedByARelativeSymlinkToAFileOfItsDirectory; to reads_the_target { equal(nonblocking("TARGET")) } }
        when a_relative_symlink_to_a_file_of_another_directory_of_the_root_replaced_the_file { let since = Since::ReplacedByARelativeSymlinkToAFileOfAnotherDirectory; to reads_the_target { equal(nonblocking("OTHER")) } }
        when an_absolute_symlink_to_a_file_of_the_root_replaced_the_file { let since = Since::ReplacedByAnAbsoluteSymlinkToAFileOfTheRoot; to reads_the_target { equal(nonblocking("TARGET")) } }
        when the_file_was_removed {
            let since = Since::Removed;
            to is_absent { equal(Err(Fault::Absent)) }
            when a_directory_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByADirectory; to is_refused { equal(Err(Fault::Refused)) } }
            when a_symlink_to_a_regular_file_takes_its_name_after_the_open_failed { let after = AfterTheFailedOpen::ReplacedByASymlinkToARegularFile; to reads_the_target { equal(nonblocking("TARGET")) } }
            when its_directory_can_no_longer_be_searched_after_the_open_failed { let after = AfterTheFailedOpen::DirectoryMadeUnsearchable; to fails { equal(Err(Fault::Failed)) } }
        }
    }
    expect(support::blocking::bounded("the reads of a taken entry", unlike_a_later_read)) as a_read_whose_entry_or_its_directory_is_taken_after_the_first_locate {
        to gives_what_a_read_after_the_change_gives { equal(Vec::<Taken>::new()) }
    }
    expect(support::blocking::bounded("the counted read of an entry", move || counted_read(counted))) as the_locates_of_a_read {
        let counted = Counted::Kept;
        to are_one_for_a_file_that_opens { equal((found("FOLDER-FILE"), 1)) }
        when the_file_cannot_be_read { let counted = Counted::Unreadable; to are_two_before_the_failure { equal((Err(Fault::Failed), 2)) } }
        when a_symlink_takes_the_name_of_the_file_after_each_locate { let counted = Counted::RelinkedAfterEachLocate; to are_two_before_the_refusal { equal((Err(Fault::Refused), 2)) } }
    }
    // The error of the lookup of the link count of an opened directory is
    // left out: no change of the site makes `fstat` of a descriptor fail.
    expect(support::blocking::bounded("the read beside an entry", move || beside_read(opens, afterwards))) as an_open_beside_a_located_entry {
        let opens = Opens::TheEntry;
        let afterwards = Afterwards::Kept;
        to gives_the_entry_after_one_locate { equal((Ok(Some("FOLDER-FILE".to_owned())), 1)) }
        when its_directory_is_renamed_after_the_open { let afterwards = Afterwards::RenamedForADirectoryWithTheEntry; to gives_the_entry_after_one_locate { equal((Ok(Some("FOLDER-FILE".to_owned())), 1)) } }
        when its_directory_is_removed_after_the_open { let afterwards = Afterwards::RemovedForADirectoryWithTheEntry; to gives_the_entry_after_one_locate { equal((Ok(Some("FOLDER-FILE".to_owned())), 1)) } }
        when it_finds_nothing {
            let opens = Opens::Nothing;
            to gives_nothing_after_one_locate { equal((Ok(None), 1)) }
            when its_directory_is_renamed_after_the_open { let afterwards = Afterwards::RenamedForADirectoryWithTheEntry; to gives_nothing_after_one_locate { equal((Ok(None), 1)) } }
            when its_directory_is_removed_after_the_open { let afterwards = Afterwards::RemovedForADirectoryWithTheEntry; to gives_what_the_open_after_a_second_locate_gives { equal((Ok(Some("OTHER-FILE".to_owned())), 2)) } }
        }
        when it_fails {
            let opens = Opens::AFailure;
            to gives_the_failure_after_one_locate { equal((Err(Fault::Failed), 1)) }
            when its_directory_is_renamed_after_the_open { let afterwards = Afterwards::RenamedForADirectoryWithTheEntry; to gives_the_failure_after_one_locate { equal((Err(Fault::Failed), 1)) } }
            when its_directory_is_removed_after_the_open { let afterwards = Afterwards::RemovedForADirectoryWithTheEntry; to gives_what_the_open_after_a_second_locate_gives { equal((Ok(Some("OTHER-FILE".to_owned())), 2)) } }
        }
    }
    expect(support::blocking::bounded("the lookups through a symlink", move || unrefused_lookups(target))) as a_symlink_below_the_root_to_what_is_not_a_regular_file {
        when it_leads_to_a_fifo { let target = NotAFile::Fifo; to is_refused_however_it_leads_there_and_is_looked_up { equal(Vec::<Unrefused>::new()) } }
        when it_leads_to_a_socket { let target = NotAFile::Socket; to is_refused_however_it_leads_there_and_is_looked_up { equal(Vec::<Unrefused>::new()) } }
        when it_leads_to_a_directory { let target = NotAFile::Directory; to is_refused_however_it_leads_there_and_is_looked_up { equal(Vec::<Unrefused>::new()) } }
    }
}

/// The [`Anchor`] of a lock entry in the directory `site`.
#[derive(Clone, Copy)]
enum Via {
    /// [`Anchor::Capability`], with a capability of `site`.
    Capability,
    /// [`Anchor::Ambient`], with the path of `site`.
    Ambient,
}

/// What the name `.probe.lock` of the directory `site` holds when
/// [`open_lock_entry`] is called for it.
#[derive(Clone, Copy)]
enum Planted {
    /// A regular file that holds "ENTRY".
    Regular,
    /// Nothing.
    Absent,
    /// A symlink to the regular file `target` ("TARGET").
    Symlink,
    /// A symlink to the regular file `outside` ("OUTSIDE") beside `site`.
    SymlinkOutside,
    /// A directory.
    Directory,
    /// A regular file that holds "ENTRY" and has the second name `alias`.
    HardLink,
    /// A FIFO.
    Fifo,
    /// Nothing, and `site` is removed after it is opened.
    NoDirectory,
    /// A regular file that holds "ENTRY", with the mode 000.
    RegularWithoutPermissions,
    /// A directory with the mode 000.
    DirectoryWithoutPermissions,
}

/// What an opened file is: the text it reads, whether its descriptor
/// carries `O_NONBLOCK` and whether it is open for reading and writing.
#[derive(Debug, PartialEq)]
struct OpenedEntry {
    text: String,
    nonblocking: bool,
    writable: bool,
}

impl OpenedEntry {
    /// What `file` is.
    fn of(file: fs::File) -> Result<Self, String> {
        let (nonblocking, writable) = descriptor_of(&file);
        Ok(Self {
            text: text_of(file)?,
            nonblocking,
            writable,
        })
    }
}

/// Whether the descriptor of `file` carries `O_NONBLOCK`, and whether it is
/// open for reading and writing.
fn descriptor_of(file: &fs::File) -> (bool, bool) {
    use rustix::fs::OFlags;
    let flags = rustix::fs::fcntl_getfl(file).expect("the status flags of the opened file");
    (
        flags.contains(OFlags::NONBLOCK),
        flags & OFlags::RWMODE == OFlags::RDWR,
    )
}

/// A file with a nonblocking descriptor open for reading only that reads
/// `text`.
fn nonblocking<E>(text: &str) -> Result<OpenedEntry, E> {
    Ok(OpenedEntry {
        text: text.to_owned(),
        nonblocking: true,
        writable: false,
    })
}

/// A file with a nonblocking descriptor open for reading and writing that
/// reads `text`.
fn nonblocking_writable<E>(text: &str) -> Result<OpenedEntry, E> {
    Ok(OpenedEntry {
        text: text.to_owned(),
        nonblocking: true,
        writable: true,
    })
}

/// Makes the name `.probe.lock` of the directory `site` hold what `planted`
/// says.
fn plant_lock_entry(site: &Path, planted: Planted) {
    let path = site.join(".probe.lock");
    match planted {
        Planted::Regular => fs::write(&path, "ENTRY").unwrap(),
        Planted::Absent | Planted::NoDirectory => {}
        Planted::Symlink => {
            fs::write(site.join("target"), "TARGET").unwrap();
            std::os::unix::fs::symlink("target", &path).unwrap();
        }
        Planted::SymlinkOutside => {
            fs::write(site.with_file_name("outside"), "OUTSIDE").unwrap();
            std::os::unix::fs::symlink("../outside", &path).unwrap();
        }
        Planted::Directory => fs::create_dir(&path).unwrap(),
        Planted::HardLink => {
            fs::write(&path, "ENTRY").unwrap();
            fs::hard_link(&path, site.join("alias")).unwrap();
        }
        Planted::Fifo => support::fifo::fifo(&path, 0o600),
        Planted::RegularWithoutPermissions => {
            fs::write(&path, "ENTRY").unwrap();
            crate::tests::support::mode::set(&path, 0o0).unwrap();
        }
        Planted::DirectoryWithoutPermissions => {
            fs::create_dir(&path).unwrap();
            crate::tests::support::mode::set(&path, 0o0).unwrap();
        }
    }
}

/// The opens of one file, watched by inotify.
#[cfg(all(test, target_os = "linux"))]
struct OpensOf(std::os::fd::OwnedFd);

#[cfg(all(test, target_os = "linux"))]
impl OpensOf {
    /// Starts to watch the opens of the file at `path`.
    fn watch(path: &Path) -> Self {
        use rustix::fs::inotify;
        let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)
            .expect("an inotify descriptor");
        inotify::add_watch(&fd, path, inotify::WatchFlags::OPEN)
            .expect("an inotify watch of the opens of the file");
        Self(fd)
    }

    /// Whether the file has been opened since the previous call, or since
    /// the watch began.
    fn seen(&self) -> bool {
        use rustix::fs::inotify;
        let mut buffer = [std::mem::MaybeUninit::uninit(); 256];
        let mut events = inotify::Reader::new(&self.0, &mut buffer);
        let mut opened = false;
        loop {
            match events.next() {
                Ok(event) => opened |= event.events().contains(inotify::ReadFlags::OPEN),
                Err(rustix::io::Errno::AGAIN) => return opened,
                Err(error) => panic!("cannot read the inotify events: {error}"),
            }
        }
    }
}

/// Outside Linux, no event tells of an open of a file, so no open is seen.
#[cfg(all(test, not(target_os = "linux")))]
struct OpensOf;

#[cfg(all(test, not(target_os = "linux")))]
impl OpensOf {
    fn watch(_: &Path) -> Self {
        Self
    }

    fn seen(&self) -> bool {
        false
    }
}

/// What [`Anchor::open`] through `via` gives for `.probe.lock` of the
/// directory `site`, which holds what `planted` says, opened as `access`
/// asks: `opened the file that the symlink names` when, on Linux, the open
/// opened the regular file that a symlink at the name names, what the
/// opened file is, `symlink` for an error for which
/// [`crate::platform::names_a_symlink`] holds, or the kind of another error.
fn opened_by_its_name(via: Via, planted: Planted, access: Access) -> Result<OpenedEntry, String> {
    let root = TempRoot::new("lock_entry_by_name");
    let site = root.join("site");
    fs::create_dir(&site).unwrap();
    plant_lock_entry(&site, planted);
    let dir = Dir::open_ambient_dir(&site, ambient_authority()).unwrap();
    let anchor = match via {
        Via::Capability => Anchor::Capability(&dir),
        Via::Ambient => Anchor::Ambient(&site),
    };
    let target = match planted {
        Planted::Symlink => Some(site.join("target")),
        Planted::SymlinkOutside => Some(site.with_file_name("outside")),
        _ => None,
    };
    let watch = target.as_deref().map(OpensOf::watch);
    let opened = anchor.open(Path::new(".probe.lock"), access);
    if watch.as_ref().is_some_and(OpensOf::seen) {
        return Err("opened the file that the symlink names".to_owned());
    }
    #[cfg(all(test, target_os = "linux"))]
    if let (Some(target), Some(watch)) = (&target, &watch) {
        drop(fs::File::open(target).expect("the file that the symlink names"));
        assert!(
            watch.seen(),
            "the watch saw no open of {}",
            target.display()
        );
    }
    match opened {
        Ok(file) => OpenedEntry::of(file),
        Err(error) if crate::platform::names_a_symlink(&error) => Err("symlink".to_owned()),
        Err(error) => Err(format!("{:?}", error.kind())),
    }
}

/// What [`open_lock_entry`] returns for `.probe.lock` of `site` through
/// `via`, when the name holds `planted`: the text that the returned file
/// reads, whether its descriptor is nonblocking and whether it is open for
/// reading and writing, or the error, `not-regular` for
/// [`LockEntryError::NotRegular`] and the kind of an [`LockEntryError::Io`].
fn lock_entry_outcome(via: Via, planted: Planted, create: bool) -> Result<OpenedEntry, String> {
    let site = TempRoot::new("lock_entry");
    let name = Path::new(".probe.lock");
    plant_lock_entry(&site, planted);
    let _restore = matches!(planted, Planted::DirectoryWithoutPermissions)
        .then(|| RestoreMode(site.join(name)));
    let dir = Dir::open_ambient_dir(&*site, ambient_authority()).unwrap();
    if let Planted::NoDirectory = planted {
        fs::remove_dir(&site).unwrap();
    }
    let anchor = match via {
        Via::Capability => Anchor::Capability(&dir),
        Via::Ambient => Anchor::Ambient(&site),
    };
    open_lock_entry(anchor, name, create)
        .map_err(lock_entry_fault)
        .and_then(|opened| OpenedEntry::of(opened.file))
}

/// The text that `file` reads, or `unreadable` and the kind of the error.
fn text_of(mut file: fs::File) -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| format!("unreadable {:?}", error.kind()))?;
    Ok(text)
}

/// `not-regular`, or the kind of the error of `error` when it is the error
/// of the OS that an open which fails so returns, and otherwise its kind and
/// its text.
fn lock_entry_fault(error: LockEntryError) -> String {
    use rustix::io::Errno;
    match error {
        LockEntryError::NotRegular => "not-regular".to_owned(),
        LockEntryError::Io(error) => {
            let kind = format!("{:?}", error.kind());
            let code = Errno::from_io_error(&error);
            let of_the_os = [
                (Errno::NOENT, "NotFound"),
                (Errno::ACCESS, "PermissionDenied"),
                (Errno::LOOP, "FilesystemLoop"),
                (Errno::EXIST, "AlreadyExists"),
                (Errno::ISDIR, "IsADirectory"),
            ]
            .iter()
            .any(|&(errno, name)| code == Some(errno) && kind == name);
            if of_the_os {
                kind
            } else {
                format!("{kind}, not that error of the OS: {error}")
            }
        }
    }
}

/// What [`open_regular`], the file of [`Opened::regular`], opens for the
/// regular file `file` of a directory, or the kind of the error.
fn regular_outcome() -> Result<OpenedEntry, String> {
    let site = TempRoot::new("regular_open");
    fs::write(site.join("file"), "REGULAR").unwrap();
    let dir = Dir::open_ambient_dir(&*site, ambient_authority()).unwrap();
    open_regular(&dir, Path::new("file"))
        .map_err(|error| format!("{:?}", error.kind()))
        .and_then(OpenedEntry::of)
}

lets_expect! {
    // A FIFO at the name is not opened here: without `O_NONBLOCK`, its open
    // would wait for a writer rather than fail an expectation.
    expect(regular_outcome()) as the_regular_file_opened_by_its_name {
        to opens_it_with_a_nonblocking_descriptor { equal(nonblocking("REGULAR")) }
    }
    expect(support::blocking::bounded("the open of a lock entry", move || lock_entry_outcome(via, planted, create))) as the_lock_entry {
        let via = Via::Capability;
        let planted = Planted::Regular;
        let create = false;
        to opens_the_regular_file { equal(nonblocking("ENTRY")) }
        when creation_is_requested { let create = true; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
        when the_entry_is_absent {
            let planted = Planted::Absent;
            to reports_not_found { equal(Err("NotFound".to_owned())) }
            when creation_is_requested { let create = true; to creates_it { equal(nonblocking_writable("")) } }
        }
        when a_symlink_occupies_the_name {
            let planted = Planted::Symlink;
            to refuses_to_follow_it { equal(Err("not-regular".to_owned())) }
            when creation_is_requested { let create = true; to refuses_to_follow_it { equal(Err("not-regular".to_owned())) } }
        }
        when a_directory_occupies_the_name {
            let planted = Planted::Directory;
            to refuses_it { equal(Err("not-regular".to_owned())) }
            when creation_is_requested { let create = true; to refuses_it { equal(Err("not-regular".to_owned())) } }
        }
        when the_inode_has_another_name {
            let planted = Planted::HardLink;
            to opens_the_regular_file { equal(nonblocking("ENTRY")) }
            when creation_is_requested { let create = true; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
        }
        when a_fifo_occupies_the_name {
            let planted = Planted::Fifo;
            to refuses_without_waiting_for_a_writer { equal(Err("not-regular".to_owned())) }
            when creation_is_requested { let create = true; to refuses_without_waiting_for_a_writer { equal(Err("not-regular".to_owned())) } }
        }
        when a_regular_file_without_permissions_occupies_the_name {
            let planted = Planted::RegularWithoutPermissions;
            to reports_the_refused_permission { equal(Err("PermissionDenied".to_owned())) }
            when creation_is_requested { let create = true; to reports_the_refused_permission { equal(Err("PermissionDenied".to_owned())) } }
        }
        when a_directory_without_permissions_occupies_the_name {
            let planted = Planted::DirectoryWithoutPermissions;
            to refuses_it { equal(Err("not-regular".to_owned())) }
            when creation_is_requested { let create = true; to refuses_it { equal(Err("not-regular".to_owned())) } }
        }
        when the_directory_is_removed_and_creation_is_requested { let planted = Planted::NoDirectory; let create = true; to reports_not_found { equal(Err("NotFound".to_owned())) } }
        when the_entry_is_looked_up_by_the_path_of_its_directory {
            let via = Via::Ambient;
            to opens_the_regular_file { equal(nonblocking("ENTRY")) }
            when creation_is_requested { let create = true; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
            when the_entry_is_absent {
                let planted = Planted::Absent;
                to reports_not_found { equal(Err("NotFound".to_owned())) }
                when creation_is_requested { let create = true; to creates_it { equal(nonblocking_writable("")) } }
            }
            when a_symlink_occupies_the_name {
                let planted = Planted::Symlink;
                to refuses_to_follow_it { equal(Err("not-regular".to_owned())) }
                when creation_is_requested { let create = true; to refuses_to_follow_it { equal(Err("not-regular".to_owned())) } }
            }
            when a_directory_occupies_the_name {
                let planted = Planted::Directory;
                to refuses_it { equal(Err("not-regular".to_owned())) }
                when creation_is_requested { let create = true; to refuses_it { equal(Err("not-regular".to_owned())) } }
            }
            when the_inode_has_another_name {
                let planted = Planted::HardLink;
                to opens_the_regular_file { equal(nonblocking("ENTRY")) }
                when creation_is_requested { let create = true; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
            }
            when a_fifo_occupies_the_name {
                let planted = Planted::Fifo;
                to refuses_without_waiting_for_a_writer { equal(Err("not-regular".to_owned())) }
                when creation_is_requested { let create = true; to refuses_without_waiting_for_a_writer { equal(Err("not-regular".to_owned())) } }
            }
            when a_regular_file_without_permissions_occupies_the_name {
                let planted = Planted::RegularWithoutPermissions;
                to reports_the_refused_permission { equal(Err("PermissionDenied".to_owned())) }
                when creation_is_requested { let create = true; to reports_the_refused_permission { equal(Err("PermissionDenied".to_owned())) } }
            }
            when a_directory_without_permissions_occupies_the_name {
                let planted = Planted::DirectoryWithoutPermissions;
                to refuses_it { equal(Err("not-regular".to_owned())) }
                when creation_is_requested { let create = true; to refuses_it { equal(Err("not-regular".to_owned())) } }
            }
            when the_directory_is_removed_and_creation_is_requested { let planted = Planted::NoDirectory; let create = true; to reports_not_found { equal(Err("NotFound".to_owned())) } }
        }
    }
}

lets_expect! {
    expect(support::blocking::bounded("the open of a lock entry by its name", move || opened_by_its_name(via, planted, access))) as the_lock_entry_opened_by_its_name {
        let via = Via::Capability;
        let planted = Planted::Regular;
        let access = Access::Read;
        to opens_the_regular_file { equal(nonblocking("ENTRY")) }
        when it_is_opened_for_writing { let access = Access::ReadWrite; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
        when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
        when a_symlink_to_a_regular_file_of_its_directory_holds_the_name {
            let planted = Planted::Symlink;
            to refuses_to_follow_it { equal(Err("symlink".to_owned())) }
            when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_to_follow_it { equal(Err("symlink".to_owned())) } }
            when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
        }
        when a_symlink_to_a_regular_file_outside_its_directory_holds_the_name {
            let planted = Planted::SymlinkOutside;
            to refuses_to_follow_it { equal(Err("symlink".to_owned())) }
            when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_to_follow_it { equal(Err("symlink".to_owned())) } }
            when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
        }
        when a_directory_holds_the_name {
            let planted = Planted::Directory;
            to opens_the_directory { equal(Err("unreadable IsADirectory".to_owned())) }
            when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_it { equal(Err("IsADirectory".to_owned())) } }
            when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
        }
        when the_entry_is_absent {
            let planted = Planted::Absent;
            to reports_not_found { equal(Err("NotFound".to_owned())) }
            when it_is_opened_for_writing { let access = Access::ReadWrite; to reports_not_found { equal(Err("NotFound".to_owned())) } }
            when it_is_created { let access = Access::CreateNew; to creates_it { equal(nonblocking_writable("")) } }
        }
        when the_entry_is_opened_by_the_path_of_its_directory {
            let via = Via::Ambient;
            to opens_the_regular_file { equal(nonblocking("ENTRY")) }
            when it_is_opened_for_writing { let access = Access::ReadWrite; to opens_the_regular_file { equal(nonblocking_writable("ENTRY")) } }
            when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
            when a_symlink_to_a_regular_file_of_its_directory_holds_the_name {
                let planted = Planted::Symlink;
                to refuses_to_follow_it { equal(Err("symlink".to_owned())) }
                when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_to_follow_it { equal(Err("symlink".to_owned())) } }
                when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
            }
            when a_symlink_to_a_regular_file_outside_its_directory_holds_the_name {
                let planted = Planted::SymlinkOutside;
                to refuses_to_follow_it { equal(Err("symlink".to_owned())) }
                when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_to_follow_it { equal(Err("symlink".to_owned())) } }
                when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
            }
            when a_directory_holds_the_name {
                let planted = Planted::Directory;
                to opens_the_directory { equal(Err("unreadable IsADirectory".to_owned())) }
                when it_is_opened_for_writing { let access = Access::ReadWrite; to refuses_it { equal(Err("IsADirectory".to_owned())) } }
                when it_is_created { let access = Access::CreateNew; to finds_the_name_taken { equal(Err("AlreadyExists".to_owned())) } }
            }
            when the_entry_is_absent {
                let planted = Planted::Absent;
                to reports_not_found { equal(Err("NotFound".to_owned())) }
                when it_is_opened_for_writing { let access = Access::ReadWrite; to reports_not_found { equal(Err("NotFound".to_owned())) } }
                when it_is_created { let access = Access::CreateNew; to creates_it { equal(nonblocking_writable("")) } }
            }
        }
    }
}

/// What the name `.probe.lock` of the directory `site`, beside the regular
/// files `target` ("TARGET") and `other` ("OTHER"), holds when it is opened,
/// and the result of that open that [`Anchor::accept`] is given.
#[derive(Clone, Copy)]
enum Opened {
    /// A regular file ("ENTRY"), opened.
    TheEntry,
    /// A directory, opened.
    ADirectory,
    /// A FIFO, opened with `O_NONBLOCK`.
    AFifo,
    /// A symlink to `target`; the error of [`Anchor::open`] by the path of
    /// `site`.
    ASymlinkRefused,
    /// Nothing; the error of [`Anchor::open`] by the path of `site`.
    AMissingEntry,
}

/// What becomes of the name `.probe.lock` after the open and before
/// [`Anchor::accept`]: what it held when it was opened is taken away from
/// it, unless the step is [`After::Nothing`].
#[derive(Clone, Copy)]
enum After {
    /// Nothing.
    Nothing,
    /// The name is made a symlink to `target`.
    ASymlinkToTheTarget,
    /// The file `other` is renamed onto the name.
    TheOtherRenamedOntoIt,
    /// A directory is made at the name.
    ADirectory,
    /// A FIFO is made at the name.
    AFifo,
    /// Nothing is left at the name.
    Removed,
}

/// Removes what the name `path` holds, if anything.
fn clear(path: &Path) {
    match fs::symlink_metadata(path) {
        Ok(entry) if entry.is_dir() => fs::remove_dir(path).unwrap(),
        Ok(_) => fs::remove_file(path).unwrap(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => panic!("cannot look at {}: {error}", path.display()),
    }
}

/// What [`Anchor::accept`] through `via` returns for `.probe.lock` and the
/// result of its open, when the name held what `opened` says at the open
/// and became what `after` says after it: the text that the accepted file
/// reads, or the error as [`lock_entry_fault`] spells it.
fn accepted(via: Via, opened: Opened, after: After) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let site = TempRoot::new("accepted_lock_entry");
    let name = Path::new(".probe.lock");
    let path = site.join(name);
    fs::write(site.join("target"), "TARGET").unwrap();
    fs::write(site.join("other"), "OTHER").unwrap();
    let by_path = Anchor::Ambient(&site);
    let opened = match opened {
        Opened::TheEntry => {
            fs::write(&path, "ENTRY").unwrap();
            fs::File::open(&path)
        }
        Opened::ADirectory => {
            fs::create_dir(&path).unwrap();
            fs::File::open(&path)
        }
        Opened::AFifo => {
            support::fifo::fifo(&path, 0o600);
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
                .open(&path)
        }
        Opened::ASymlinkRefused => {
            std::os::unix::fs::symlink("target", &path).unwrap();
            Err(by_path
                .open(name, Access::Read)
                .expect_err("an open by path does not follow a symlink"))
        }
        Opened::AMissingEntry => Err(by_path
            .open(name, Access::Read)
            .expect_err("the entry is missing")),
    };
    match after {
        After::Nothing => {}
        After::ASymlinkToTheTarget => {
            clear(&path);
            std::os::unix::fs::symlink("target", &path).unwrap();
        }
        After::TheOtherRenamedOntoIt => {
            if path.is_dir() {
                clear(&path);
            }
            fs::rename(site.join("other"), &path).unwrap();
        }
        After::ADirectory => {
            clear(&path);
            fs::create_dir(&path).unwrap();
        }
        After::AFifo => {
            clear(&path);
            support::fifo::fifo(&path, 0o600);
        }
        After::Removed => clear(&path),
    }
    let dir = Dir::open_ambient_dir(&*site, ambient_authority()).unwrap();
    let anchor = match via {
        Via::Capability => Anchor::Capability(&dir),
        Via::Ambient => Anchor::Ambient(&site),
    };
    anchor
        .accept(name, opened)
        .map_err(lock_entry_fault)
        .and_then(|opened| text_of(opened.file))
}

lets_expect! {
    expect(support::blocking::bounded("the check of an accepted lock entry", move || accepted(via, opened, after))) as the_accepted_lock_entry {
        let via = Via::Capability;
        let after = After::Nothing;
        when the_entry_itself_is_opened {
            let opened = Opened::TheEntry;
            to is_the_opened_file { equal(Ok("ENTRY".to_owned())) }
            when a_symlink_to_the_target_replaces_it { let after = After::ASymlinkToTheTarget; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
            when the_other_file_is_renamed_onto_it { let after = After::TheOtherRenamedOntoIt; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
            when a_directory_replaces_it { let after = After::ADirectory; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
            when a_fifo_replaces_it { let after = After::AFifo; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
            when it_is_removed { let after = After::Removed; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
        }
        when a_directory_is_opened {
            let opened = Opened::ADirectory;
            to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
            when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when the_entry_is_removed { let after = After::Removed; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
        }
        when a_fifo_is_opened {
            let opened = Opened::AFifo;
            to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
            when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when the_entry_is_removed { let after = After::Removed; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
        }
        when the_open_of_a_symlink_was_refused {
            let opened = Opened::ASymlinkRefused;
            to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
            // A symlink to the target that replaces it leaves the name as it was.
            when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to reports_the_error_of_the_open { equal(Err("FilesystemLoop".to_owned())) } }
            when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            when the_entry_is_removed { let after = After::Removed; to reports_the_error_of_the_open { equal(Err("FilesystemLoop".to_owned())) } }
        }
        when the_open_found_no_entry {
            let opened = Opened::AMissingEntry;
            to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) }
            when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
            when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
            when a_directory_replaces_the_entry { let after = After::ADirectory; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
            when a_fifo_replaces_the_entry { let after = After::AFifo; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
            // A removal leaves the name as it was: empty.
        }
        when the_entry_is_looked_up_by_the_path_of_its_directory {
            let via = Via::Ambient;
            when the_entry_itself_is_opened {
                let opened = Opened::TheEntry;
                to is_the_opened_file { equal(Ok("ENTRY".to_owned())) }
                when a_symlink_to_the_target_replaces_it { let after = After::ASymlinkToTheTarget; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
                when the_other_file_is_renamed_onto_it { let after = After::TheOtherRenamedOntoIt; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
                when a_directory_replaces_it { let after = After::ADirectory; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
                when a_fifo_replaces_it { let after = After::AFifo; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
                when it_is_removed { let after = After::Removed; to is_the_opened_file { equal(Ok("ENTRY".to_owned())) } }
            }
            when a_directory_is_opened {
                let opened = Opened::ADirectory;
                to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
                when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when the_entry_is_removed { let after = After::Removed; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            }
            when a_fifo_is_opened {
                let opened = Opened::AFifo;
                to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
                when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when the_entry_is_removed { let after = After::Removed; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
            }
            when the_open_of_a_symlink_was_refused {
                let opened = Opened::ASymlinkRefused;
                to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) }
                // A symlink to the target that replaces it leaves the name as it was.
                when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to reports_the_error_of_the_open { equal(Err("FilesystemLoop".to_owned())) } }
                when a_directory_replaces_the_entry { let after = After::ADirectory; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when a_fifo_replaces_the_entry { let after = After::AFifo; to is_refused_as_not_regular { equal(Err("not-regular".to_owned())) } }
                when the_entry_is_removed { let after = After::Removed; to reports_the_error_of_the_open { equal(Err("FilesystemLoop".to_owned())) } }
            }
            when the_open_found_no_entry {
                let opened = Opened::AMissingEntry;
                to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) }
                when a_symlink_to_the_target_replaces_the_entry { let after = After::ASymlinkToTheTarget; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
                when the_other_file_is_renamed_onto_the_entry { let after = After::TheOtherRenamedOntoIt; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
                when a_directory_replaces_the_entry { let after = After::ADirectory; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
                when a_fifo_replaces_the_entry { let after = After::AFifo; to reports_the_error_of_the_open { equal(Err("NotFound".to_owned())) } }
                // A removal leaves the name as it was: empty.
            }
        }
    }
}

/// What the thread that locks the regular file `lock` holds when it locks
/// it.
#[derive(Clone, Copy)]
enum Held {
    /// No lock.
    Nothing,
    /// A lock of `lock` in the mode, through a description of its own.
    TheFile(LockMode),
    /// No lock: it held `lock` exclusively and released it.
    TheFileReleased,
    /// The lock of the regular file `other`, exclusively.
    AnotherFile,
}

/// Whether another thread holds `lock` through a description of its own
/// when the thread locks it, and in which mode.
#[derive(Clone, Copy)]
enum Beside {
    Nobody,
    Exclusively,
    Shared,
}

/// The name of `lock` through which the locked description is opened.
#[derive(Clone, Copy)]
enum Reach {
    /// `lock`.
    TheSameName,
    /// `alias`, a hard link of `lock`.
    ASecondName,
}

/// Which of the two functions locks: [`FileLock::try_acquire`] or
/// [`FileLock::acquire`].
#[derive(Clone, Copy)]
enum Wait {
    Without,
    With,
}

/// What a lock of `lock` gives.
#[derive(Debug, PartialEq)]
enum Locking {
    /// A [`FileLock`] beside which, with no other holder of the file,
    /// another description finds the file locked in this mode.
    Locked(LockMode),
    /// A [`FileLock`] beside which another description took the exclusive
    /// lock of the file.
    NotLocked,
    /// `None` of [`FileLock::try_acquire`].
    Contended,
    /// An error of that kind and text.
    Refused(io::ErrorKind, String),
    /// What the lock gave once the other thread released the file, after it
    /// announced that it found the file held.
    AfterTheRelease(Box<Locking>),
    /// The lock found the file held and went on to wait for it while no
    /// other thread held it: a wait that would not end, which the stand
    /// ends where the lock finds the file held.
    WaitsWithNoOtherHolder,
}

/// The side of the locking thread of [`another_holder`]: it has the other
/// thread take the file.
struct Taking {
    take: std::sync::mpsc::Sender<()>,
    took: std::sync::mpsc::Receiver<()>,
}

impl Taking {
    /// Has the other thread take the file, and returns once it holds it.
    fn take(self) {
        self.take.send(()).unwrap();
        self.took.recv().expect("the other thread takes the file");
    }
}

/// The other thread of [`another_holder`]: once [`OtherThread::release`]
/// returns or any clone is dropped, the thread has released the file and
/// ended.
#[derive(Clone)]
struct OtherThread(std::sync::Arc<std::sync::Mutex<Option<Holding>>>);

/// What releases the other thread of [`another_holder`] and waits for it.
struct Holding {
    release: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

impl OtherThread {
    /// Has the thread release the file and waits for its end, the first
    /// time it is called on any clone.
    fn release(&self) {
        let other = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(Holding { release, thread }) = other {
            drop(release);
            // A failing leaf may leave the other thread waiting to be asked.
            if !std::thread::panicking() {
                thread
                    .join()
                    .expect("the other thread holds and releases the file");
            }
        }
    }
}

impl Drop for OtherThread {
    fn drop(&mut self) {
        self.release();
    }
}

/// Another thread that locks `file` in `mode` when its [`Taking`] asks it,
/// and has released it once the returned [`OtherThread`] is released.
fn another_holder(file: fs::File, mode: LockMode) -> (OtherThread, Taking) {
    use std::sync::mpsc::channel;
    let (take, asked) = channel::<()>();
    let (taken, took) = channel::<()>();
    let (release, released) = channel::<()>();
    let thread = std::thread::spawn(move || {
        if asked.recv().is_ok() {
            let _lock = FileLock::acquire(super::Opened::of(file), mode).unwrap();
            taken.send(()).unwrap();
            let _ = released.recv();
        }
    });
    let holder = OtherThread(std::sync::Arc::new(std::sync::Mutex::new(Some(Holding {
        release,
        thread,
    }))));
    (holder, Taking { take, took })
}

/// The mode in which `probe`, another description of the file of `lock`,
/// finds the file locked while `lock` lives, once `beside` has released
/// the file, so that no other thread holds it.
fn observed(_lock: &FileLock, beside: Option<&OtherThread>, probe: &fs::File) -> Locking {
    if let Some(beside) = beside {
        beside.release();
    }
    match fs4::FileExt::try_lock(probe) {
        Ok(()) => Locking::NotLocked,
        Err(fs4::TryLockError::Error(error)) => panic!("the probe of the file fails: {error}"),
        Err(fs4::TryLockError::WouldBlock) => match fs4::FileExt::try_lock_shared(probe) {
            Ok(()) => Locking::Locked(LockMode::Shared),
            Err(fs4::TryLockError::WouldBlock) => Locking::Locked(LockMode::Exclusive),
            Err(fs4::TryLockError::Error(error)) => panic!("the probe of the file fails: {error}"),
        },
    }
}

/// What a lock of `lock` in `mode`, waiting as `wait` says, through a
/// description that `reach` opens, gives on a thread that holds `held`,
/// while another thread holds `lock` as `beside` says. The other thread
/// takes the file after the locking thread took and released what `held`
/// names, and releases it once the lock announces that it found the file
/// held, or before the file is probed. Without another thread, a lock that
/// finds the file held ends there and gives
/// [`Locking::WaitsWithNoOtherHolder`].
fn locking(held: Held, beside: Beside, reach: Reach, wait: Wait, mode: LockMode) -> Locking {
    let dir = TempRoot::new("file_lock");
    fs::write(dir.join("lock"), "").unwrap();
    fs::write(dir.join("other"), "").unwrap();
    fs::hard_link(dir.join("lock"), dir.join("alias")).unwrap();
    let open = |name: &str| fs::File::open(dir.join(name)).unwrap();
    let (holder, taking) = match beside {
        Beside::Nobody => None,
        Beside::Exclusively => Some(LockMode::Exclusive),
        Beside::Shared => Some(LockMode::Shared),
    }
    .map(|mode| another_holder(open("lock"), mode))
    .unzip();
    let (own, other, probe) = (open("lock"), open("other"), open("lock"));
    let attempted = open(match reach {
        Reach::TheSameName => "lock",
        Reach::ASecondName => "alias",
    });
    let lock = dir.join("lock");
    let releasing = holder.clone();
    let alone = holder.is_none();
    let waits = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let waited = waits.clone();
    let (attempt, locking) = support::blocking::attempt_while_held(holder, move |contention| {
        let _announces = if alone {
            crate::tests::lock_contention_at(
                &lock,
                crate::checkpoint::BlockingAction::Run(Box::new(move || {
                    waits.store(true, std::sync::atomic::Ordering::SeqCst);
                    Err(io::Error::other(
                        "the lock waits for a file that no other thread holds",
                    ))
                })),
            )
        } else {
            crate::tests::contention_at(&lock, contention)
        };
        let _held = match held {
            Held::TheFile(mode) => Some(FileLock::acquire(super::Opened::of(own), mode).unwrap()),
            Held::TheFileReleased => {
                drop(FileLock::acquire(super::Opened::of(own), LockMode::Exclusive).unwrap());
                None
            }
            Held::AnotherFile => {
                Some(FileLock::acquire(super::Opened::of(other), LockMode::Exclusive).unwrap())
            }
            Held::Nothing => None,
        };
        if let Some(taking) = taking {
            taking.take();
        }
        let observe = |lock: FileLock| observed(&lock, releasing.as_ref(), &probe);
        let locked = match wait {
            Wait::Without => FileLock::try_acquire(super::Opened::of(attempted), mode)
                .map(|lock| lock.map_or(Locking::Contended, observe)),
            Wait::With => FileLock::acquire(super::Opened::of(attempted), mode).map(observe),
        };
        if waited.load(std::sync::atomic::Ordering::SeqCst) {
            return Locking::WaitsWithNoOtherHolder;
        }
        locked.unwrap_or_else(|error| Locking::Refused(error.kind(), error.to_string()))
    });
    match attempt {
        support::blocking::Attempt::Completed => locking,
        support::blocking::Attempt::WaitedForRelease => Locking::AfterTheRelease(Box::new(locking)),
    }
}

/// What a lock in `mode` that found the file held gives once the holder
/// released it: the lock of the file in `mode`.
fn locked_after_the_release(mode: LockMode) -> Locking {
    Locking::AfterTheRelease(Box::new(Locking::Locked(mode)))
}

/// The refusal of a lock of a file that the locking thread holds.
fn held_by_this_thread() -> Locking {
    Locking::Refused(
        io::ErrorKind::InvalidData,
        "this thread already holds a lock on the file".to_owned(),
    )
}

lets_expect! {
    expect(locking(held, beside, reach, wait, mode)) as the_lock_of_a_file {
        let held = Held::Nothing;
        let beside = Beside::Nobody;
        let reach = Reach::ASecondName;
        let wait = Wait::Without;
        let mode = LockMode::Shared;
        to locks_it { equal(Locking::Locked(LockMode::Shared)) }
        when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
        when it_waits {
            let wait = Wait::With;
            to locks_it { equal(Locking::Locked(LockMode::Shared)) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
        }
        when the_thread_holds_the_file_shared {
            let held = Held::TheFile(LockMode::Shared);
            let reach = Reach::TheSameName;
            to is_refused_at_once { equal(held_by_this_thread()) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
            when it_waits {
                let wait = Wait::With;
                to is_refused_at_once { equal(held_by_this_thread()) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
            }
            when the_file_is_opened_by_a_second_name {
                let reach = Reach::ASecondName;
                to is_refused_at_once { equal(held_by_this_thread()) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
                when it_waits {
                    let wait = Wait::With;
                    to is_refused_at_once { equal(held_by_this_thread()) }
                    when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
                }
            }
        }
        when the_thread_holds_the_file_exclusively {
            let held = Held::TheFile(LockMode::Exclusive);
            let reach = Reach::TheSameName;
            to is_refused_at_once { equal(held_by_this_thread()) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
            when it_waits {
                let wait = Wait::With;
                to is_refused_at_once { equal(held_by_this_thread()) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
            }
            when the_file_is_opened_by_a_second_name {
                let reach = Reach::ASecondName;
                to is_refused_at_once { equal(held_by_this_thread()) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
                when it_waits {
                    let wait = Wait::With;
                    to is_refused_at_once { equal(held_by_this_thread()) }
                    when it_is_exclusive { let mode = LockMode::Exclusive; to is_refused_at_once { equal(held_by_this_thread()) } }
                }
            }
        }
        when the_thread_released_its_lock_of_the_file {
            let held = Held::TheFileReleased;
            to locks_it { equal(Locking::Locked(LockMode::Shared)) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
            when it_waits {
                let wait = Wait::With;
                to locks_it { equal(Locking::Locked(LockMode::Shared)) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
            }
            // Pairwise with what the thread holds: the lock of another
            // description does not depend on it.
            when another_thread_holds_the_file_exclusively {
                let beside = Beside::Exclusively;
                when it_waits { let wait = Wait::With; to locks_it_once_the_holder_releases { equal(locked_after_the_release(LockMode::Shared)) } }
            }
            when another_thread_holds_the_file_shared {
                let beside = Beside::Shared;
                when it_is_exclusive { let mode = LockMode::Exclusive; to finds_it_contended { equal(Locking::Contended) } }
            }
        }
        when the_thread_holds_another_file_exclusively {
            let held = Held::AnotherFile;
            to locks_it { equal(Locking::Locked(LockMode::Shared)) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
            when it_waits {
                let wait = Wait::With;
                to locks_it { equal(Locking::Locked(LockMode::Shared)) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it { equal(Locking::Locked(LockMode::Exclusive)) } }
            }
            // Pairwise with what the thread holds: the lock of another
            // description does not depend on it.
            when another_thread_holds_the_file_exclusively {
                let beside = Beside::Exclusively;
                when it_is_exclusive { let mode = LockMode::Exclusive; to finds_it_contended { equal(Locking::Contended) } }
            }
            when another_thread_holds_the_file_shared {
                let beside = Beside::Shared;
                when it_waits {
                    let wait = Wait::With;
                    when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it_once_the_holder_releases { equal(locked_after_the_release(LockMode::Exclusive)) } }
                }
            }
        }
        when another_thread_holds_the_file_exclusively {
            let beside = Beside::Exclusively;
            to finds_it_contended { equal(Locking::Contended) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to finds_it_contended { equal(Locking::Contended) } }
            when it_waits {
                let wait = Wait::With;
                to locks_it_once_the_holder_releases { equal(locked_after_the_release(LockMode::Shared)) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it_once_the_holder_releases { equal(locked_after_the_release(LockMode::Exclusive)) } }
            }
        }
        when another_thread_holds_the_file_shared {
            let beside = Beside::Shared;
            to locks_it { equal(Locking::Locked(LockMode::Shared)) }
            when it_is_exclusive { let mode = LockMode::Exclusive; to finds_it_contended { equal(Locking::Contended) } }
            when it_waits {
                let wait = Wait::With;
                to locks_it { equal(Locking::Locked(LockMode::Shared)) }
                when it_is_exclusive { let mode = LockMode::Exclusive; to locks_it_once_the_holder_releases { equal(locked_after_the_release(LockMode::Exclusive)) } }
            }
        }
    }
}

/// Where the entry that [`directories_opened_by_a_read`] reads is, in a site
/// root that holds `file` ("ROOT") and `folder/file` ("FOLDER").
#[derive(Clone, Copy)]
enum Holder {
    /// `file`, in the site root.
    TheRoot,
    /// `folder/file`, in a directory below the site root.
    ADirectoryBelowTheRoot,
    /// `link`, in the site root, a symlink to `folder/file`.
    ASymlinkInTheRootToAFileBelowIt,
    /// `folder/link`, a symlink to `../file`.
    ASymlinkBelowTheRootToAFileOfTheRoot,
}

/// What one [`Directory::read`] of the entry of `holder` reads with
/// [`content_of`], or the class of its fault, and the directories that it
/// opened below the [`Directory`] of the site root.
fn directories_opened_by_a_read(holder: Holder) -> (Result<String, Fault>, u64) {
    use crate::checkpoint::{Key, Observed, watch};
    use std::os::unix::fs::symlink;
    let parent = TempRoot::new("directories_opened");
    let site = parent.join("site");
    fs::create_dir_all(site.join("folder")).unwrap();
    fs::write(site.join("file"), "ROOT").unwrap();
    fs::write(site.join("folder/file"), "FOLDER").unwrap();
    symlink("folder/file", site.join("link")).unwrap();
    symlink("../file", site.join("folder/link")).unwrap();
    let root = SiteRoot::existing(&site).unwrap();
    let opened = watch(Observed::DirectoryOpened, Key::address(root.directory()));
    let path = match holder {
        Holder::TheRoot => "file",
        Holder::ADirectoryBelowTheRoot => "folder/file",
        Holder::ASymlinkInTheRootToAFileBelowIt => "link",
        Holder::ASymlinkBelowTheRootToAFileOfTheRoot => "folder/link",
    };
    let file = crate::path::AssetPath::parse(path, 0).expect("an accepted path");
    let read = root
        .directory()
        .read(file.relative(), content_of)
        .unwrap_or_else(|fault| Err(class(fault)));
    (read, opened.passes())
}

// A read takes the directory of an entry of the site root from the site
// root itself, and opens only a directory below it.
lets_expect! {
    expect(directories_opened_by_a_read(holder)) as the_directory_of_a_found_entry {
        let holder = Holder::TheRoot;
        to is_the_site_root_and_is_not_opened { equal((found("ROOT"), 0)) }
        when the_entry_is_below_the_root {
            let holder = Holder::ADirectoryBelowTheRoot;
            to is_opened_once { equal((found("FOLDER"), 1)) }
        }
        when the_entry_is_a_symlink_in_the_root_to_a_file_below_it {
            let holder = Holder::ASymlinkInTheRootToAFileBelowIt;
            to is_the_directory_of_the_target_and_is_opened_once { equal((found("FOLDER"), 1)) }
        }
        when the_entry_is_a_symlink_below_the_root_to_a_file_of_the_root {
            let holder = Holder::ASymlinkBelowTheRootToAFileOfTheRoot;
            to opens_the_directory_of_the_symlink_alone { equal((found("ROOT"), 1)) }
        }
    }
}

/// The reads of [`kept_by_a_directory_with_room_for_two`], each of the file
/// `page` of a directory below the directory of the reads, which takes the
/// shared lock of the lock entry `lock` beside it.
#[derive(Clone, Copy)]
enum Reads {
    /// One read after the other, in the directories that it names.
    OneAfterTheOther(&'static [&'static str]),
    /// This many reads in `a`, each on a thread of its own, that hold their
    /// locks at once: each waits at a gate with its lock taken until every
    /// read has arrived at its gate.
    AtOnceInA(usize),
}

/// Reads the file `page` of the directory `name` of `directory`, takes the
/// shared lock of `lock` beside it, passes `held` with the lock taken, and
/// keeps the lock entry.
fn read_in(directory: &Directory, name: &str, held: Option<crate::tests::support::gate::Pass>) {
    let held = std::cell::Cell::new(held);
    let file = crate::path::AssetPath::parse(&format!("{name}/page"), 0).expect("an accepted path");
    directory
        .read(file.relative(), |located| {
            let lock = located.shared_lock(Path::new("lock"));
            if let Some(pass) = held.take() {
                pass.through_blocking();
            }
            match lock {
                Ok(Some(lock)) => lock.release().keep(),
                Ok(None) => panic!("the lock entry of {name} is not found"),
                Err(error) => panic!("the lock entry of {name} is not locked: {error}"),
            }
        })
        .unwrap_or_else(|fault| panic!("the page of {name} is not found: {fault:?}"));
}

/// How many lock entries the reads of `reads` opened by their names below a
/// [`Directory`] whose reads keep at most two of them open, and how many it
/// keeps open after them; `Err` with the message of the step when a read of
/// [`Reads::AtOnceInA`] did not arrive at its gate, or did not return after
/// the gates opened, within the step deadline.
fn kept_by_a_directory_with_room_for_two(reads: Reads) -> Result<(u64, usize), String> {
    use crate::checkpoint::{Observed, watch_of};
    use crate::tests::support::gate::gate;
    use std::sync::Arc;
    let site = TempRoot::new("kept_locks");
    for name in ["a", "b", "c"] {
        fs::create_dir(site.join(name)).unwrap();
        fs::write(site.join(name).join("page"), "PAGE").unwrap();
        fs::write(site.join(name).join("lock"), "").unwrap();
    }
    let (mut directory, _) = Directory::opened(&site, &site).unwrap();
    directory.kept = KeptLocks::new(2);
    let directory = Arc::new(directory);
    let opened = watch_of(Observed::LockEntryOpened, &directory);
    let met = match reads {
        Reads::OneAfterTheOther(names) => {
            for name in names {
                read_in(&directory, name, None);
            }
            Ok(())
        }
        Reads::AtOnceInA(count) => {
            let directory = Arc::clone(&directory);
            // The leaf waits for the reads only in the steps of this run;
            // it does not join their threads.
            support::runtime::run(move || async move {
                let mut gates = Vec::new();
                let mut ends = Vec::new();
                for _ in 0..count {
                    let (gate, pass) = gate();
                    let (returned, end) = futures::channel::oneshot::channel::<()>();
                    let directory = Arc::clone(&directory);
                    std::thread::spawn(move || {
                        read_in(&directory, "a", Some(pass));
                        let _ = returned.send(());
                    });
                    gates.push(gate);
                    ends.push(end);
                }
                // The gates belong to the future, which opens them when it
                // ends, so a read that did arrive does not wait for a read
                // that did not.
                for gate in &mut gates {
                    gate.arrived("a read of a holds its lock beside the others")
                        .await?;
                }
                drop(gates);
                for end in ends {
                    support::runtime::happened("a read of a returns after the gates opened", end)
                        .await?
                        .map_err(|_| "a read of a ended without returning".to_owned())?;
                }
                Ok::<_, String>(())
            })
        }
    };
    let kept = directory.kept.entries.lock().unwrap().count;
    met.map(|()| (opened.passes(), kept))
}

// A directory keeps the lock entries that its reads opened for the reads
// after them, as many as it has room for, and closes an entry of another
// directory to keep the one of the last read.
lets_expect! {
    expect(kept_by_a_directory_with_room_for_two(reads)) as the_lock_entries_that_a_directory_keeps_open {
        let reads = Reads::OneAfterTheOther(&["a", "a"]);
        to keeps_the_entry_that_the_first_read_opened_for_the_second { equal(Ok((1, 1))) }
        when reads_in_two_directories_fill_its_room {
            let reads = Reads::OneAfterTheOther(&["a", "b", "a", "b"]);
            to keeps_both_entries { equal(Ok((2, 2))) }
        }
        when a_read_in_a_third_directory_comes {
            let reads = Reads::OneAfterTheOther(&["a", "b", "c"]);
            to keeps_its_entry_in_place_of_another { equal(Ok((3, 2))) }
            when it_reads_again {
                let reads = Reads::OneAfterTheOther(&["a", "b", "c", "c"]);
                to opens_nothing { equal(Ok((3, 2))) }
            }
        }
        when three_reads_in_one_directory_hold_their_locks_at_once {
            let reads = Reads::AtOnceInA(3);
            to opens_an_entry_for_each_and_keeps_two { equal(Ok((3, 2))) }
        }
    }
}

/// Whether the unlock of the lock entry of the first read succeeds.
#[derive(Clone, Copy)]
enum Unlock {
    Succeeds,
    Fails,
}

/// What the first read does with its lock.
#[derive(Clone, Copy)]
enum Handed {
    /// Releases it and keeps its entry.
    Kept,
    /// Drops it.
    Dropped,
}

/// After a read of `a/page` that ends its shared lock of `a/lock` as
/// `handed` says, with an unlock that `unlock` says, the `Debug` text of:
/// whether a publisher then locks `a/lock` exclusively without waiting, with
/// the error of its lock as text; whether the descriptor on which that read
/// held its lock is still open on `a/lock` before the publisher opens it; and
/// how many lock entries that read and a second read opened by their names.
/// The scenario plays in a child process of the leaf, where no other leaf
/// runs: a failed unlock leaves the lock to the close of its file, which a
/// process that another thread starts holds a copy of until its exec, and
/// the descriptor is looked up by its number.
fn after_a_read_ends_its_lock(unlock: Unlock, handed: Handed) -> String {
    use crate::tests::support::process;
    process::play(|_| {
        use crate::checkpoint::{BlockingAction, BlockingStep, Key, Observed, arm_blocking, watch};
        /// Whether the descriptor `fd` of this process is open on the file
        /// of `object`.
        fn is_open_on(fd: std::os::fd::RawFd, object: crate::platform::Object) -> bool {
            use rustix::fs::{Mode, OFlags};
            rustix::fs::open(
                format!("/dev/fd/{fd}"),
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()
            .and_then(|fd| fs::File::from(fd).metadata().ok())
            .is_some_and(|metadata| crate::platform::object(&metadata) == Some(object))
        }
        let site = TempRoot::new("lock_ends");
        fs::create_dir(site.join("a")).unwrap();
        fs::write(site.join("a/page"), "PAGE").unwrap();
        fs::write(site.join("a/lock"), "").unwrap();
        let (directory, _) = Directory::opened(&site, &site).unwrap();
        let opened = watch(Observed::LockEntryOpened, Key::address(&directory));
        let object = crate::platform::object(&fs::metadata(site.join("a/lock")).unwrap())
            .expect("a lock entry with an object");
        let _armed = match unlock {
            Unlock::Succeeds => None,
            Unlock::Fails => Some(arm_blocking(
                BlockingStep::LockReleasing,
                Key::Object(object),
                BlockingAction::Fail(io::ErrorKind::Other),
            )),
        };
        let read = |handed: Handed| {
            let file = crate::path::AssetPath::parse("a/page", 0).expect("an accepted path");
            directory
                .read(file.relative(), |located| {
                    let lock = match located.shared_lock(Path::new("lock")) {
                        Ok(Some(lock)) => lock,
                        Ok(None) => panic!("the lock entry is not found"),
                        Err(error) => panic!("the lock entry is not locked: {error}"),
                    };
                    let fd = std::os::fd::AsRawFd::as_raw_fd(
                        lock.lock.file.as_ref().expect("a lock that holds its file"),
                    );
                    match handed {
                        Handed::Kept => lock.release().keep(),
                        Handed::Dropped => drop(lock),
                    }
                    fd
                })
                .unwrap_or_else(|fault| panic!("the page is not found: {fault:?}"))
        };
        let fd = read(handed);
        let still_open = is_open_on(fd, object);
        let publisher = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(site.join("a/lock"))
            .unwrap();
        let published =
            match FileLock::try_acquire(super::Opened::of(publisher), LockMode::Exclusive) {
                Ok(lock) => Ok(lock.is_some()),
                Err(error) => Err(error.to_string()),
            };
        read(Handed::Kept);
        process::observed((published, still_open, opened.passes()));
    });
    process::fresh(&process::this_test(), "a read that ends its lock").observation
}

// A read that ends its lock leaves the lock entry free for a publisher, and
// keeps the entry for the next read only when it released the lock and the
// unlock succeeded; otherwise the entry is closed.
lets_expect! {
    expect(after_a_read_ends_its_lock(unlock, handed)) as the_lock_entry_of_a_read_that_ended_its_lock {
        let unlock = Unlock::Succeeds;
        let handed = Handed::Kept;
        to is_free_and_serves_the_next_read_without_an_open { equal("(Ok(true), true, 1)".to_owned()) }
        when its_unlock_fails {
            let unlock = Unlock::Fails;
            to is_closed_free_and_opened_again_by_the_next_read { equal("(Ok(true), false, 2)".to_owned()) }
        }
        when the_read_drops_its_lock {
            let handed = Handed::Dropped;
            to is_closed_free_and_opened_again_by_the_next_read { equal("(Ok(true), false, 2)".to_owned()) }
            when its_unlock_fails {
                let unlock = Unlock::Fails;
                to is_closed_free_and_opened_again_by_the_next_read { equal("(Ok(true), false, 2)".to_owned()) }
            }
        }
    }
}
