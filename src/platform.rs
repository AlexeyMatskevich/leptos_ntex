//! Target-dependent definitions: the `imp` module and the type it returns.
//!
//! Each item that the `imp` module makes visible to the crate has one
//! definition for Unix targets and one for the others. Which `cfg`
//! predicates the other files under src/ may use is stated by `allowed` in
//! tests/platform_conditionals.rs and held by its specification
//! `the_conditionals_of_the_library_sources`.

use cap_std::fs::Dir;
use std::{fs, io};

pub(crate) use imp::*;

/// A file's identity at one moment: device, inode, length, and change and
/// modification times, each time in seconds and nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) length: u64,
    pub(crate) changed: (i64, i64),
    pub(crate) modified: (i64, i64),
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::{
        ffi::{OsStr, OsString},
        os::unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirEntryExt, MetadataExt},
        },
        path::Path,
    };

    /// Whether this target implements the storage of a static route policy.
    pub(crate) const MANAGED_STORAGE: bool = true;

    /// Syncs the directory `dir`, to make the renames and creations of its
    /// entries durable.
    ///
    /// On Linux, `fsync` fails on the handle of a capability that
    /// `Dir::open_ambient_dir` or `Dir::open_dir` returns, because cap-std
    /// opens it with `O_PATH`; the directory is therefore reopened for
    /// reading through the same capability before it is synced.
    pub(crate) fn sync_dir(dir: &Dir) -> io::Result<()> {
        dir.open(".")?.sync_all()
    }

    /// Sets `O_NONBLOCK` on `options`.
    pub(crate) fn nonblocking(options: &mut cap_std::fs::OpenOptions) {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }

    /// Sets `O_NOFOLLOW | O_NONBLOCK` on `options`.
    pub(crate) fn unfollowed(options: &mut cap_std::fs::OpenOptions) {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(unfollowed_flags());
    }

    /// Sets `O_NOFOLLOW | O_NONBLOCK` on `options`.
    pub(crate) fn unfollowed_by_path(options: &mut fs::OpenOptions) {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(unfollowed_flags());
    }

    fn unfollowed_flags() -> i32 {
        (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32
    }

    /// The number of names of the inode: `Some` with `st_nlink`.
    pub(crate) fn link_count(metadata: &fs::Metadata) -> Option<u64> {
        Some(metadata.nlink())
    }

    /// The device that holds the entry: `Some` with `st_dev`.
    pub(crate) fn device(metadata: &fs::Metadata) -> Option<u64> {
        Some(metadata.dev())
    }

    /// The device and the inode of a directory entry.
    pub(crate) type EntryIdentity = (u64, u64);

    /// The [`EntryIdentity`] of the entry that `metadata` describes.
    pub(crate) fn entry_identity(metadata: &fs::Metadata) -> EntryIdentity {
        (metadata.dev(), metadata.ino())
    }

    /// The [`FileIdentity`] of `file`: `Some` with its device, inode, length,
    /// `st_ctime` and `st_mtime`.
    pub(crate) fn file_identity(file: &fs::File) -> io::Result<Option<FileIdentity>> {
        let metadata = file.metadata()?;
        Ok(Some(FileIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        }))
    }

    /// Whether two directory capabilities name one directory: `Some` with
    /// the comparison of their devices and inodes.
    pub(crate) fn same_dir(first: &Dir, second: &Dir) -> io::Result<Option<bool>> {
        use cap_std::fs::MetadataExt;
        let first = first.dir_metadata()?;
        let second = second.dir_metadata()?;
        Ok(Some(
            first.dev() == second.dev() && first.ino() == second.ino(),
        ))
    }

    /// `name` with `map` applied to each of its bytes.
    pub(crate) fn map_ascii_case(name: &OsStr, map: impl Fn(u8) -> u8) -> OsString {
        OsString::from_vec(name.as_bytes().iter().copied().map(map).collect())
    }

    /// The stored spelling of the existing entry `name` of `dir`, without
    /// following a symlink. `None` means the entry is missing or its
    /// spelling cannot be observed.
    pub(crate) fn stored_entry_name(
        dir: &Path,
        name: &OsStr,
        fold: impl Fn(&OsStr) -> OsString,
    ) -> Option<OsString> {
        // A concurrent replacement between the lookup and the listing yields
        // a new identity; the second attempt observes the replaced entry.
        for _ in 0..2 {
            let metadata = fs::symlink_metadata(dir.join(name)).ok()?;
            let identity = entry_identity(&metadata);
            let mut candidates = fs::read_dir(dir)
                .ok()?
                .flatten()
                .filter(|entry| {
                    entry.ino() == metadata.ino()
                        && fs::symlink_metadata(entry.path())
                            .is_ok_and(|listed| entry_identity(&listed) == identity)
                })
                .map(|entry| entry.file_name())
                .collect::<Vec<_>>();
            match candidates.len() {
                0 => continue,
                1 => return candidates.pop(),
                _ => {}
            }
            // Hard links: the requested spelling selects one of the entries.
            if let Some(exact) = candidates.iter().find(|candidate| *candidate == name) {
                return Some(exact.clone());
            }
            let folded = fold(name);
            let mut matching = candidates
                .iter()
                .filter(|candidate| fold(candidate) == folded);
            return match (matching.next(), matching.next()) {
                (Some(candidate), None) => Some(candidate.clone()),
                _ => Some(name.to_os_string()),
            };
        }
        Some(name.to_os_string())
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;
    use std::{
        ffi::{OsStr, OsString},
        path::Path,
    };

    /// Whether this target implements the storage of a static route policy.
    pub(crate) const MANAGED_STORAGE: bool = false;

    /// Returns `Ok(())` without a system call.
    pub(crate) fn sync_dir(_dir: &Dir) -> io::Result<()> {
        Ok(())
    }

    /// Leaves `options` as they are.
    pub(crate) fn nonblocking(_options: &mut cap_std::fs::OpenOptions) {}

    /// Leaves `options` as they are.
    pub(crate) fn unfollowed(_options: &mut cap_std::fs::OpenOptions) {}

    /// Leaves `options` as they are.
    pub(crate) fn unfollowed_by_path(_options: &mut fs::OpenOptions) {}

    /// `None`.
    pub(crate) fn link_count(_metadata: &fs::Metadata) -> Option<u64> {
        None
    }

    /// `None`.
    pub(crate) fn device(_metadata: &fs::Metadata) -> Option<u64> {
        None
    }

    /// The file type, the length, the modification time and the creation
    /// time of a directory entry.
    pub(crate) type EntryIdentity = (
        fs::FileType,
        u64,
        Option<std::time::SystemTime>,
        Option<std::time::SystemTime>,
    );

    /// The [`EntryIdentity`] of the entry that `metadata` describes.
    pub(crate) fn entry_identity(metadata: &fs::Metadata) -> EntryIdentity {
        (
            metadata.file_type(),
            metadata.len(),
            metadata.modified().ok(),
            metadata.created().ok(),
        )
    }

    /// `Ok(None)`, without a system call.
    pub(crate) fn file_identity(_file: &fs::File) -> io::Result<Option<FileIdentity>> {
        Ok(None)
    }

    /// `Ok(None)`, without a system call.
    pub(crate) fn same_dir(_first: &Dir, _second: &Dir) -> io::Result<Option<bool>> {
        Ok(None)
    }

    /// `name` with `map` applied to each of its characters that is ASCII;
    /// `name` itself when it is not Unicode.
    pub(crate) fn map_ascii_case(name: &OsStr, map: impl Fn(u8) -> u8) -> OsString {
        match name.to_str() {
            Some(name) => name
                .chars()
                .map(|char| {
                    u8::try_from(char)
                        .ok()
                        .filter(u8::is_ascii)
                        .map_or(char, |byte| char::from(map(byte)))
                })
                .collect::<String>()
                .into(),
            None => name.to_os_string(),
        }
    }

    /// The stored spelling of the existing entry `name` of `dir`, without
    /// following a symlink. `None` means the entry is missing or its
    /// spelling cannot be observed.
    pub(crate) fn stored_entry_name(
        dir: &Path,
        name: &OsStr,
        _fold: impl Fn(&OsStr) -> OsString,
    ) -> Option<OsString> {
        let metadata = fs::symlink_metadata(dir.join(name)).ok()?;
        if metadata.is_symlink() {
            return Some(name.to_os_string());
        }
        Some(
            dir.join(name)
                .canonicalize()
                .ok()
                .and_then(|canonical| canonical.file_name().map(OsStr::to_os_string))
                .unwrap_or_else(|| name.to_os_string()),
        )
    }
}

#[cfg(test)]
#[path = "platform_specs.rs"]
mod specs;
