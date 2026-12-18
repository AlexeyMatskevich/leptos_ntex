//! Staging of the files of a page under the scratch lock of its name.

use super::publication::Tracked;
use super::*;

/// The scratch lock of a page file in its directory, held exclusively
/// from [`ScratchLock::acquire`] until it is dropped. It changes the
/// directory through a [`Tracked`] directory of its ledger.
pub(super) struct ScratchLock<'l> {
    dir: crate::fs_boundary::Reached<'l>,
    name: PathBuf,
    file_path: PathBuf,
    ledger: &'l storage::Ledger,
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
/// file is under, each with the length of that file.
fn staged_files(dir: &cap_std::fs::Dir, name: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    let mut staged = Vec::new();
    for part in Part::ALL {
        let staging = staging_name(&part.destination(name));
        match dir.symlink_metadata(&staging) {
            Ok(metadata) if metadata.is_file() => staged.push((staging, metadata.len())),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(staged)
}

impl<'l> ScratchLock<'l> {
    /// Takes the scratch lock of the page file `name` in `dir`, one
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
    ///
    /// `ledger` records the changes of the directory that the lock and its
    /// staged files make. `file_path` is the path of the page file, by which
    /// a [`Staged`] of the lock names the page in a report.
    pub(super) fn acquire(
        dir: crate::fs_boundary::Reached<'l>,
        name: &Path,
        file_path: &Path,
        ledger: &'l storage::Ledger,
    ) -> io::Result<Self> {
        let at = Tracked::new(&dir, ledger);
        let lock = at.lock(&lock_name(name))?;
        for (staging, len) in staged_files(&dir, name)? {
            at.remove_file(&staging, len).map_err(|error| {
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
            file_path: file_path.to_owned(),
            ledger,
            _lock: lock,
        })
    }

    /// The directory of the page `file`, which `probe` of `file` found, and
    /// the name of the page in it, when a regular file is under one of the
    /// staging names of the page; `None` when there is none or the directory
    /// does not exist. It creates and removes nothing, so it can run before
    /// the publication is announced, and [`ScratchLock::acquire`] over what
    /// it returns removes those files.
    pub(super) fn find_staged_files<'p>(
        probe: &crate::fs_boundary::Probe<'p>,
        file: &crate::path::Relative,
    ) -> io::Result<Option<(crate::fs_boundary::Reached<'p>, PathBuf)>> {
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

    /// [`ScratchLock::dir`] with the ledger of the lock.
    fn at(&self) -> Tracked<'_> {
        Tracked::new(&self.dir, self.ledger)
    }

    /// Writes and syncs `contents` under the [`staging_name`] of `part`.
    ///
    /// [`ScratchLock::acquire`] removed the regular files under the staging
    /// names of the page, and only a holder of the lock creates them, so an
    /// entry already under the name is of another type: staging fails with
    /// [`io::ErrorKind::AlreadyExists`] and an error that names the entry.
    pub(super) fn stage(&self, part: Part, contents: &[u8]) -> io::Result<Staged<'_>> {
        let destination = part.destination(&self.name);
        let staging = staging_name(&destination);
        let at = self.at();
        let mut file = at
            .create_new(&staging)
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
        let mut staged = Staged {
            at,
            staging: Some(staging),
            destination,
            file_path: &self.file_path,
            len: 0,
        };
        at.write(&mut file, contents)?;
        staged.len = contents.len() as u64;
        Ok(staged)
    }
}

/// A file staged under its [`ScratchLock`], of `len` bytes. Dropping it
/// before [`Staged::publish`] removes the staging entry, and reports a
/// failure of that removal as a warning through [`crate::diag::report`].
pub(super) struct Staged<'l> {
    at: Tracked<'l>,
    staging: Option<PathBuf>,
    destination: PathBuf,
    file_path: &'l Path,
    len: u64,
}

impl Staged<'_> {
    /// Renames the staged file over its destination.
    pub(super) fn publish(mut self) -> io::Result<()> {
        if let Some(staging) = self.staging.take()
            && let Err(error) = self.at.rename(&staging, &self.destination)
        {
            self.staging = Some(staging);
            return Err(error);
        }
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if let Some(staging) = self.staging.take()
            && let Err(error) = self.at.remove_file(&staging, self.len)
        {
            crate::diag::report(crate::diag::Level::Warn, || {
                format!(
                    "cannot remove {} beside the static page {}, a temporary file that its publication staged: {error}",
                    staging.display(),
                    self.file_path.display(),
                )
            });
        }
    }
}

#[cfg(all(test, unix))]
#[path = "scratch_specs.rs"]
mod specs;
