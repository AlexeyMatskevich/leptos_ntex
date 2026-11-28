//! What takes the name of an entry of a site, or the name of the directory
//! of the entry, after a lookup of the entry: the values that a
//! specification of a read of the entry passes through, each applied to the
//! site by [`Taken::take`].

use std::{fs, io, os::unix::fs::symlink, path::Path};

/// What takes the name `folder/<entry>` of the directory `site`, or the
/// name `folder`, in [`Taken::take`]. `site` holds the directories `folder`
/// and `other`, each with the regular files `<entry>` and `<target>`, and
/// lies next to the directory `outside` with the regular file `<entry>`.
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
    /// `folder` is removed with its entries, and a symlink to the path of
    /// `outside` takes its name.
    ItsDirectoryRemovedForASymlinkOutOfTheSite,
    /// `folder` is removed with its entries, and a symlink to `other` takes
    /// its name.
    ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry,
    /// `folder` is removed with its entries, and a symlink to `empty`, an
    /// empty directory that is made in `site`, takes its name.
    ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry,
}

impl Taken {
    /// Each value.
    pub const ALL: [Self; 11] = [
        Self::ASymlinkToAFileOfItsDirectory,
        Self::ARelativeSymlinkToAFileOfAnotherDirectory,
        Self::AnAbsoluteSymlinkToAFileOfTheSite,
        Self::ASymlinkOutOfTheSite,
        Self::ASymlinkToADirectory,
        Self::ADanglingSymlink,
        Self::ASymlinkToASocket,
        Self::Nothing,
        Self::ItsDirectoryRemovedForASymlinkOutOfTheSite,
        Self::ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry,
        Self::ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry,
    ];

    /// Puts what the value says at the name `folder/<entry>` of `site`, or
    /// at `folder`, next to the directory `outside`.
    pub fn take(self, site: &Path, outside: &Path, entry: &str, target: &str) -> io::Result<()> {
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
                let socket = folder.join("socket");
                #[allow(
                    clippy::disallowed_methods,
                    reason = "the path of a socket below a temporary root fits in sun_path"
                )]
                drop(std::os::unix::net::UnixListener::bind(&socket)?);
                relink(Path::new("socket"))
            }
            Self::Nothing => fs::remove_file(&at),
            Self::ItsDirectoryRemovedForASymlinkOutOfTheSite => removed_for(outside),
            Self::ItsDirectoryRemovedForASymlinkToADirectoryWithTheEntry => {
                removed_for(Path::new("other"))
            }
            Self::ItsDirectoryRemovedForASymlinkToADirectoryWithoutTheEntry => {
                fs::create_dir(site.join("empty"))?;
                removed_for(Path::new("empty"))
            }
        }
    }
}
