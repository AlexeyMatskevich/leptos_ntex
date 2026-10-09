//! Staging of the files of a page under the scratch lock of its name.

use super::*;

/// The scratch lock of a page file in its directory, held exclusively
/// from [`ScratchLock::acquire`] until it is dropped.
pub(super) struct ScratchLock<'d> {
    dir: &'d cap_std::fs::Dir,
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

/// The name under which the file at `destination` is staged in its
/// directory: the SHA-256 digest of `destination` in lowercase
/// hexadecimal between `.leptos-` and `.tmp`, so its length does not
/// depend on the destination.
fn staging_name(destination: &Path) -> PathBuf {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(destination.as_os_str().as_encoded_bytes());
    PathBuf::from(format!(".leptos-{digest:x}.tmp"))
}

impl<'d> ScratchLock<'d> {
    /// Waits for the scratch lock of the page file `name` in `dir`, one
    /// of the lock files that [`lock_name`] names.
    pub(super) fn acquire(dir: &'d cap_std::fs::Dir, name: &Path) -> io::Result<Self> {
        Ok(Self {
            dir,
            name: name.to_owned(),
            _lock: crate::fs_boundary::lock_entry(dir, &lock_name(name), true)?,
        })
    }

    /// Writes and syncs `contents` under the [`staging_name`] of `part`.
    ///
    /// A staging name of the page is created only here and removed by
    /// its [`Staged`], which cannot outlive this lock. A regular file that
    /// is already under the name while the lock is held was therefore left
    /// by an earlier holder that ended before removing it, such as a
    /// killed process: it is removed and the name is created again. An
    /// entry of another type is not a staged file; it is left in place,
    /// and staging fails with [`io::ErrorKind::AlreadyExists`] and an error
    /// that names the entry.
    pub(super) fn stage(&self, part: Part, contents: &[u8]) -> io::Result<Staged<'_>> {
        use std::io::Write;
        let destination = match part {
            Part::Html => self.name.clone(),
            Part::Metadata => metadata_name(&self.name),
        };
        let staging = staging_name(&destination);
        let create = || {
            let mut options = cap_std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            self.dir.open_with(&staging, &options)
        };
        let mut file = match create() {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !self.dir.symlink_metadata(&staging)?.is_file() {
                    return Err(io::Error::new(
                        error.kind(),
                        format!(
                            "cannot stage {}: the staging entry {} beside {} is not a regular file",
                            destination.display(),
                            staging.display(),
                            self.name.display(),
                        ),
                    ));
                }
                self.dir.remove_file(&staging)?;
                create()?
            }
            created => created?,
        };
        let staged = Staged {
            dir: self.dir,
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
