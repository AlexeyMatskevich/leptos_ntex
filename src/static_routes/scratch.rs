//! Staging of the files of a page under the scratch lock of its name.

use super::*;

/// The scratch lock of a page file in its directory, held exclusively
/// from [`ScratchLock::acquire`] or [`ScratchLock::awaiting`] until it is
/// dropped.
pub(super) struct ScratchLock {
    dir: cap_std::fs::Dir,
    name: PathBuf,
    _lock: crate::fs_boundary::FileLock,
}

/// A file of a page that its [`ScratchLock`] stages.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    /// The HTML file, at the name of the page file.
    Html,
    /// The metadata entry, at [`metadata_name`] of the page file.
    Metadata,
}

impl Part {
    const ALL: [Self; 2] = [Self::Html, Self::Metadata];

    /// The entry that this part of the page file `name` is published at.
    fn destination(self, name: &Path) -> PathBuf {
        match self {
            Self::Html => name.to_owned(),
            Self::Metadata => metadata_name(name),
        }
    }
}

/// The name under which the file at `destination` is staged in its
/// directory: the SHA-256 digest of `destination` in lowercase
/// hexadecimal between `.leptos-` and `.tmp`, so its length does not
/// depend on the destination.
pub(super) fn staging_name(destination: &Path) -> PathBuf {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(destination.as_os_str().as_encoded_bytes());
    PathBuf::from(format!(".leptos-{digest:x}.tmp"))
}

/// The staging names of the page file `name` in `dir` that a regular
/// file is under.
fn staged_files(dir: &cap_std::fs::Dir, name: &Path) -> io::Result<Vec<PathBuf>> {
    let mut staged = Vec::new();
    for part in Part::ALL {
        let staging = staging_name(&part.destination(name));
        match dir.symlink_metadata(&staging) {
            Ok(metadata) if metadata.is_file() => staged.push(staging),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(staged)
}

impl ScratchLock {
    /// Waits for the scratch lock of the page file `name` in `dir`, one
    /// of the lock files that [`lock_name`] names, and removes the files
    /// that an earlier holder staged for the page and left.
    ///
    /// A staging name of the page is created only by [`ScratchLock::stage`] and
    /// removed by its [`Staged`], which cannot outlive the lock. A regular file
    /// that is under a staging name of the page once the lock is held was
    /// therefore left by an earlier holder that ended before removing it, such
    /// as a killed process, and it is removed here. If it cannot be removed,
    /// the lock is not returned, and the error names the file; the page cannot
    /// be staged while the file stays. An entry of another type is not a staged
    /// file; it is left in place, and [`ScratchLock::stage`] refuses it.
    pub(super) fn acquire(dir: cap_std::fs::Dir, name: &Path) -> io::Result<Self> {
        Self::awaiting(dir, name, || Ok(()))
    }

    /// [`ScratchLock::acquire`] that runs `waiting` when another holder
    /// holds the lock, before it waits for that holder.
    pub(super) fn awaiting(
        dir: cap_std::fs::Dir,
        name: &Path,
        waiting: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        let lock = match crate::fs_boundary::try_lock_entry(&dir, &lock_name(name))? {
            Some(lock) => lock,
            None => {
                waiting()?;
                crate::fs_boundary::lock_entry(&dir, &lock_name(name), true)?
            }
        };
        for staging in staged_files(&dir, name)? {
            dir.remove_file(&staging).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot remove {} beside {}, a temporary file that an earlier publication of the page left: {error}",
                        staging.display(),
                        name.display(),
                    ),
                )
            })?;
        }
        Ok(Self {
            dir,
            name: name.to_owned(),
            _lock: lock,
        })
    }

    /// The directory of the page `file`, which `probe` of `file` found, and
    /// the name of the page in it, when a regular file is under one of the
    /// staging names of the page; `None` when there is none or the directory
    /// does not exist. It creates and removes nothing, so it can run before
    /// the publication is announced, and [`ScratchLock::acquire`] over what
    /// it returns removes those files.
    pub(super) fn find_staged_files(
        probe: &crate::fs_boundary::Probe,
        file: &crate::path::Relative,
    ) -> io::Result<Option<(cap_std::fs::Dir, PathBuf)>> {
        let Some(name) = file.as_path().file_name() else {
            return Ok(None);
        };
        let name = PathBuf::from(name);
        if !probe.missing.is_empty() || staged_files(&probe.deepest, &name)?.is_empty() {
            return Ok(None);
        }
        Ok(Some((probe.deepest.try_clone()?, name)))
    }

    /// The directory of the page file.
    pub(super) fn dir(&self) -> &cap_std::fs::Dir {
        &self.dir
    }

    /// The name of the page file in [`ScratchLock::dir`].
    pub(super) fn name(&self) -> &Path {
        &self.name
    }

    /// Writes and syncs `contents` under the [`staging_name`] of `part`.
    ///
    /// [`ScratchLock::acquire`] or [`ScratchLock::awaiting`] removed the
    /// regular files under the staging names of the page, and only a holder
    /// of the lock creates them, so an entry already under the name is of
    /// another type: staging fails with [`io::ErrorKind::AlreadyExists`] and
    /// an error that names the entry.
    pub(super) fn stage(&self, part: Part, contents: &[u8]) -> io::Result<Staged<'_>> {
        use std::io::Write;
        let destination = part.destination(&self.name);
        let staging = staging_name(&destination);
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut file =
            self.dir
                .open_with(&staging, &options)
                .map_err(|error| match error.kind() {
                    io::ErrorKind::AlreadyExists => io::Error::new(
                        error.kind(),
                        format!(
                            "cannot stage {}: the staging entry {} beside {} is not a regular file",
                            destination.display(),
                            staging.display(),
                            self.name.display(),
                        ),
                    ),
                    _ => error,
                })?;
        let staged = Staged {
            dir: &self.dir,
            staging: Some(staging),
            destination,
        };
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(staged)
    }
}

/// A file staged under its [`ScratchLock`]. Dropping it before
/// [`Staged::publish`] removes the staging entry.
pub(super) struct Staged<'l> {
    dir: &'l cap_std::fs::Dir,
    staging: Option<PathBuf>,
    destination: PathBuf,
}

impl Staged<'_> {
    /// Renames the staged file over its destination.
    pub(super) fn publish(mut self) -> io::Result<()> {
        if let Some(staging) = self.staging.take()
            && let Err(error) = self.dir.rename(&staging, self.dir, &self.destination)
        {
            self.staging = Some(staging);
            return Err(error);
        }
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if let Some(staging) = self.staging.take() {
            let _ = self.dir.remove_file(staging);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "scratch_specs.rs"]
mod specs;
