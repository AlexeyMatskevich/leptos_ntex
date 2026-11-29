//! What takes the name of an entry of a site, or the name of the directory
//! of the entry, after a lookup of the entry: the values that a
//! specification of a read of the entry passes through, each laid out in the
//! site by [`Taken::prepare`], applied to it by [`Taken::take`] and undone
//! by [`Taken::restore`] where the site could not be removed otherwise.

use std::{fs, io, os::unix::fs::symlink, path::Path};

/// What takes the name `folder/<entry>` of the directory `site`, or the
/// name `folder`, in [`Taken::take`]. `site` holds the directories `folder`
/// and `other`, each with the regular files `<entry>` and `<target>`, and
/// lies next to the directory `outside` with the regular file `<entry>`;
/// for a value whose name says that its directory is behind a symlink,
/// [`Taken::prepare`] renames `folder` to `real` and puts a symlink to
/// `real` at `folder`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// A symlink to `<target>`.
    ASymlinkToAFileOfItsDirectory,
    /// A symlink to `../other/<target>`.
    ARelativeSymlinkToAFileOfAnotherDirectory,
    /// A symlink to `folder/<target>` under the canonical path of `site`.
    AnAbsoluteSymlinkToAFileOfTheSite,
    /// A symlink to `<entry>` under the path of `outside`.
    ASymlinkOutOfTheSite,
    /// A symlink to `../other`.
    ASymlinkToADirectory,
    /// A symlink to `missing`, which is not there.
    ADanglingSymlink,
    /// A symlink to `socket`, a socket that is made in `folder`.
    ASymlinkToASocket,
    /// Nothing: the entry is removed.
    Nothing,
    /// A directory: the entry is removed, and a directory is made at its
    /// name.
    ADirectory,
    /// The entry itself, which loses the permission to be read.
    TheEntryMadeUnreadable,
    /// A socket: the entry is removed, and a socket is made at its name.
    ASocket,
    /// Nothing, in a directory that cannot be searched: the entry is
    /// removed, and `folder` loses its permissions.
    TheEntryRemovedInADirectoryThatCannotBeSearched,
    /// `folder` is renamed to `aside`, where the value of [`Left`] takes
    /// the name of the entry, and `other` is renamed to `folder`.
    ItsDirectoryRenamedWith(Left),
    /// `folder` is removed with its entries, and a symlink to the path of
    /// `outside` takes its name.
    ItsDirectoryRemovedForASymlinkOutOfTheSite,
    /// `folder` is removed with its entries, and a symlink to `other` takes
    /// its name.
    ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry,
    /// `folder` is removed with its entries, and a symlink to `empty`, an
    /// empty directory that is made in `site`, takes its name.
    ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry,
    /// `folder` is removed with its entries, and `other` is renamed to
    /// `folder`.
    ItsDirectoryRemovedForADirectoryWithTheEntry,
    /// `folder` is removed with its entries, and an empty directory is made
    /// at its name.
    ItsDirectoryRemovedForADirectoryWithoutTheEntry,
    /// `real` is removed with its entries, and a symlink to `other` takes
    /// its name.
    ItsDirectoryBehindASymlinkRemovedForASymlinkToADirectoryWithTheEntry,
    /// `real` is removed with its entries, and `other` is renamed to
    /// `real`.
    ItsDirectoryBehindASymlinkRemovedForADirectoryWithTheEntry,
}

impl Taken {
    /// Each value.
    pub const ALL: [Self; 23] = [
        Self::ASymlinkToAFileOfItsDirectory,
        Self::ARelativeSymlinkToAFileOfAnotherDirectory,
        Self::AnAbsoluteSymlinkToAFileOfTheSite,
        Self::ASymlinkOutOfTheSite,
        Self::ASymlinkToADirectory,
        Self::ADanglingSymlink,
        Self::ASymlinkToASocket,
        Self::Nothing,
        Self::ADirectory,
        Self::TheEntryMadeUnreadable,
        Self::ASocket,
        Self::TheEntryRemovedInADirectoryThatCannotBeSearched,
        Self::ItsDirectoryRenamedWith(Left::ADirectory),
        Self::ItsDirectoryRenamedWith(Left::ASocket),
        Self::ItsDirectoryRenamedWith(Left::ASymlink),
        Self::ItsDirectoryRenamedWith(Left::TheEntryWithoutThePermissionToBeRead),
        Self::ItsDirectoryRemovedForASymlinkOutOfTheSite,
        Self::ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry,
        Self::ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry,
        Self::ItsDirectoryRemovedForADirectoryWithTheEntry,
        Self::ItsDirectoryRemovedForADirectoryWithoutTheEntry,
        Self::ItsDirectoryBehindASymlinkRemovedForASymlinkToADirectoryWithTheEntry,
        Self::ItsDirectoryBehindASymlinkRemovedForADirectoryWithTheEntry,
    ];

    /// Whether [`Taken::take`] of the value removes the directory of the
    /// entry.
    pub fn removes_its_directory(self) -> bool {
        matches!(
            self,
            Self::ItsDirectoryRemovedForASymlinkOutOfTheSite
                | Self::ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry
                | Self::ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry
                | Self::ItsDirectoryRemovedForADirectoryWithTheEntry
                | Self::ItsDirectoryRemovedForADirectoryWithoutTheEntry
                | Self::ItsDirectoryBehindASymlinkRemovedForASymlinkToADirectoryWithTheEntry
                | Self::ItsDirectoryBehindASymlinkRemovedForADirectoryWithTheEntry
        )
    }

    /// Lays `site` out for the value before a read: for a value whose
    /// directory is behind a symlink, renames `folder` to `real` and puts a
    /// symlink to `real` at `folder`; for the others, does nothing.
    pub fn prepare(self, site: &Path) -> io::Result<()> {
        match self {
            Self::ItsDirectoryBehindASymlinkRemovedForASymlinkToADirectoryWithTheEntry
            | Self::ItsDirectoryBehindASymlinkRemovedForADirectoryWithTheEntry => {
                fs::rename(site.join("folder"), site.join("real"))?;
                symlink("real", site.join("folder"))
            }
            _ => Ok(()),
        }
    }

    /// Gives `folder` of `site` back the permissions that
    /// [`Taken::TheEntryRemovedInADirectoryThatCannotBeSearched`] takes
    /// from it; for the other values, does nothing.
    pub fn restore(self, site: &Path) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        match self {
            Self::TheEntryRemovedInADirectoryThatCannotBeSearched => {
                fs::set_permissions(site.join("folder"), fs::Permissions::from_mode(0o700))
            }
            _ => Ok(()),
        }
    }

    /// Puts what the value says at the name `folder/<entry>` of `site`, or
    /// at `folder` or `real`, next to the directory `outside`.
    pub fn take(self, site: &Path, outside: &Path, entry: &str, target: &str) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let folder = site.join("folder");
        let at = folder.join(entry);
        let relink = |to: &Path| {
            fs::remove_file(&at)?;
            symlink(to, &at)
        };
        let removed_for = |to: &Path| {
            fs::remove_dir_all(&folder)?;
            symlink(to, &folder)
        };
        let moved_over = |directory: &Path| {
            fs::remove_dir_all(directory)?;
            fs::rename(site.join("other"), directory)
        };
        match self {
            Self::ASymlinkToAFileOfItsDirectory => relink(Path::new(target)),
            Self::ARelativeSymlinkToAFileOfAnotherDirectory => {
                relink(&Path::new("../other").join(target))
            }
            Self::AnAbsoluteSymlinkToAFileOfTheSite => {
                relink(&site.canonicalize()?.join("folder").join(target))
            }
            Self::ASymlinkOutOfTheSite => relink(&outside.join(entry)),
            Self::ASymlinkToADirectory => relink(Path::new("../other")),
            Self::ADanglingSymlink => relink(Path::new("missing")),
            Self::ASymlinkToASocket => {
                socket_at(&folder.join("socket"))?;
                relink(Path::new("socket"))
            }
            Self::Nothing => fs::remove_file(&at),
            Self::ADirectory => {
                fs::remove_file(&at)?;
                fs::create_dir(&at)
            }
            Self::TheEntryMadeUnreadable => {
                fs::set_permissions(&at, fs::Permissions::from_mode(0o0))
            }
            Self::ASocket => {
                fs::remove_file(&at)?;
                socket_at(&at)
            }
            Self::TheEntryRemovedInADirectoryThatCannotBeSearched => {
                fs::remove_file(&at)?;
                fs::set_permissions(&folder, fs::Permissions::from_mode(0o0))
            }
            Self::ItsDirectoryRenamedWith(left) => {
                let aside = site.join("aside");
                fs::rename(&folder, &aside)?;
                left.take(&aside.join(entry), target)?;
                fs::rename(site.join("other"), &folder)
            }
            Self::ItsDirectoryRemovedForASymlinkOutOfTheSite => removed_for(outside),
            Self::ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry => {
                removed_for(Path::new("other"))
            }
            Self::ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry => {
                fs::create_dir(site.join("empty"))?;
                removed_for(Path::new("empty"))
            }
            Self::ItsDirectoryRemovedForADirectoryWithTheEntry => moved_over(&folder),
            Self::ItsDirectoryRemovedForADirectoryWithoutTheEntry => {
                fs::remove_dir_all(&folder)?;
                fs::create_dir(&folder)
            }
            Self::ItsDirectoryBehindASymlinkRemovedForASymlinkToADirectoryWithTheEntry => {
                let real = site.join("real");
                fs::remove_dir_all(&real)?;
                symlink("other", &real)
            }
            Self::ItsDirectoryBehindASymlinkRemovedForADirectoryWithTheEntry => {
                moved_over(&site.join("real"))
            }
        }
    }
}

/// What takes the name of the entry in `aside`, the directory that was
/// `folder`, in [`Taken::ItsDirectoryRenamedWith`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// A directory: the entry is removed, and a directory is made at its
    /// name.
    ADirectory,
    /// A socket: the entry is removed, and a socket is made at its name.
    ASocket,
    /// A symlink to `<target>`: the entry is removed, and the symlink is
    /// made at its name.
    ASymlink,
    /// The entry itself, which loses the permission to be read.
    TheEntryWithoutThePermissionToBeRead,
}

impl Left {
    /// Puts what the value says at `at`, the entry next to `<target>`.
    fn take(self, at: &Path, target: &str) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        match self {
            Self::ADirectory => {
                fs::remove_file(at)?;
                fs::create_dir(at)
            }
            Self::ASocket => {
                fs::remove_file(at)?;
                socket_at(at)
            }
            Self::ASymlink => {
                fs::remove_file(at)?;
                symlink(target, at)
            }
            Self::TheEntryWithoutThePermissionToBeRead => {
                fs::set_permissions(at, fs::Permissions::from_mode(0o0))
            }
        }
    }
}

/// Makes a socket at `at`, which nothing listens to afterwards.
fn socket_at(at: &Path) -> io::Result<()> {
    #[allow(
        clippy::disallowed_methods,
        reason = "the path of a socket below a temporary root fits in sun_path"
    )]
    drop(std::os::unix::net::UnixListener::bind(at)?);
    Ok(())
}
