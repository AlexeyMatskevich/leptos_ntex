//! The publication of a static page: the steps that put its HTML and its
//! metadata record in place, in the order [`publish`] takes them.

use super::record::MetadataRecord;
use super::*;
use storage::Effect;

/// A step of [`publish`], in the order it takes them. An error of a step
/// before [`Step::DirectorySync`] ends the publication with that error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Step {
    /// Looks up the directories and the name of the page below the site
    /// root, as [`Directory::probe`](crate::fs_boundary::Directory::probe)
    /// looks them up.
    Names,
    /// Takes the scratch lock of the page, as
    /// [`ScratchLock::acquire`](scratch::ScratchLock::acquire) takes it,
    /// which removes the files that an earlier publisher staged for the page
    /// and left; taken only when a policy binds the publisher and such a
    /// file is there, as the `reclaim` of
    /// [`PublicationGuard::reclaim_before_admission`](storage::PublicationGuard::reclaim_before_admission).
    Reclaim,
    /// Admits the publication, as
    /// [`PublicationGuard::admit`](storage::PublicationGuard::admit) does.
    Admission,
    /// Makes the missing directories of the page and takes its scratch lock,
    /// as [`ScratchLock::awaiting`](scratch::ScratchLock::awaiting) takes it,
    /// unless [`Step::Reclaim`] took it.
    Directory,
    /// Stages the HTML and the metadata record.
    Staging,
    /// Takes the publication lock of the directory of the page and makes its
    /// metadata directory as [`metadata_directory`] does.
    LockAndMetadataDirectory,
    /// Syncs the directory of the page after the publication made the
    /// metadata directory in it; taken only then.
    MetadataDirectoryMade,
    /// Looks at the entries that the renames replace, as [`destinations`]
    /// does, and renames the metadata record into place.
    MetadataRename,
    /// Syncs the metadata directory.
    MetadataSync,
    /// Renames the HTML into place.
    HtmlRename,
    /// Syncs the directory of the page. Its error is reported as
    /// [`unsynced`] reports it, and the publication goes on.
    DirectorySync,
}

/// Takes the step `which` of the publication of the page file `file_path`:
/// runs `action`, the action of the step, and returns what it returns.
fn step<T, E: From<io::Error>>(
    which: Step,
    file_path: &Path,
    action: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    #[cfg(test)]
    crate::checkpoint::blocking(BlockingStep::Publication(which), Key::path(file_path))?;
    let _ = (which, file_path);
    action()
}

/// A directory of the site root of a publication and the ledger of that
/// publication, through which the publication changes the site root.
#[derive(Clone, Copy)]
pub(super) struct Tracked<'a> {
    dir: &'a cap_std::fs::Dir,
    ledger: &'a storage::Ledger,
}

impl<'a> Tracked<'a> {
    /// The directory `dir`, whose changes `ledger` records.
    pub(super) fn new(dir: &'a cap_std::fs::Dir, ledger: &'a storage::Ledger) -> Self {
        Self { dir, ledger }
    }

    /// The directory.
    pub(super) fn dir(&self) -> &'a cap_std::fs::Dir {
        self.dir
    }

    /// Makes the directory `name`: one entry. An error of the kind
    /// [`io::ErrorKind::AlreadyExists`] is returned without being recorded.
    pub(super) fn create_dir(&self, name: &Path) -> io::Result<()> {
        match self.dir.create_dir(name) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
            made => self.ledger.record(made, |()| Effect::made(0)),
        }
    }

    /// Removes the empty directory `name`: one entry.
    pub(super) fn remove_dir(&self, name: &Path) -> io::Result<()> {
        self.ledger
            .record(self.dir.remove_dir(name), |()| Effect::removed(0))
    }

    /// Removes the regular file `name` of `len` bytes: one entry and its
    /// bytes.
    pub(super) fn remove_file(&self, name: &Path, len: u64) -> io::Result<()> {
        self.ledger
            .record(self.dir.remove_file(name), |()| Effect::removed(len))
    }

    /// Makes the regular file `name`, which must not exist, opened for
    /// writing: one entry of no bytes.
    pub(super) fn create_new(&self, name: &Path) -> io::Result<cap_std::fs::File> {
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        self.ledger
            .record(self.dir.open_with(name, &options), |_| Effect::made(0))
    }

    /// Writes `contents` into `file`, which [`Tracked::create_new`] made,
    /// and syncs it: the bytes of `contents`.
    pub(super) fn write(&self, file: &mut cap_std::fs::File, contents: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let written = file.write_all(contents).and_then(|()| file.sync_all());
        self.ledger
            .record(written, |()| Effect::written(contents.len() as u64))
    }

    /// Renames the regular file `from` over `to`. The entry at `to`, looked
    /// at without following a link before the rename, is replaced: one
    /// entry, and its bytes when it is a regular file.
    pub(super) fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let replaced = match self.dir.symlink_metadata(to) {
            Ok(metadata) if metadata.is_file() => Effect::removed(metadata.len()),
            Ok(_) => Effect::removed(0),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Effect::NONE,
            Err(error) => return Err(error),
        };
        self.ledger
            .record(self.dir.rename(from, self.dir, to), |()| replaced)
    }

    /// Opens the lock entry `name` as [`open_lock_entry`] opens it when it
    /// creates it: one entry when it made it.
    ///
    /// [`open_lock_entry`]: crate::fs_boundary::open_lock_entry
    pub(super) fn lock_entry(&self, name: &Path) -> io::Result<std::fs::File> {
        let opened = crate::fs_boundary::open_or_make_lock_entry(
            crate::fs_boundary::Anchor::Capability(self.dir),
            name,
        )
        .map_err(io::Error::from);
        self.ledger
            .record(
                opened,
                |(_, made)| {
                    if *made { Effect::made(0) } else { Effect::NONE }
                },
            )
            .map(|(file, _)| file)
    }

    /// Holds the lock entry `name`, which [`Tracked::lock_entry`] opens,
    /// exclusively: with [`FileLock::try_acquire`], and when that gives
    /// `None`, with [`FileLock::acquire`] after `waiting` returns `Ok`.
    ///
    /// [`FileLock::try_acquire`]: crate::fs_boundary::FileLock::try_acquire
    /// [`FileLock::acquire`]: crate::fs_boundary::FileLock::acquire
    pub(super) fn lock(
        &self,
        name: &Path,
        waiting: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<crate::fs_boundary::FileLock> {
        use crate::fs_boundary::{FileLock, LockMode};
        if let Some(lock) = FileLock::try_acquire(self.lock_entry(name)?, LockMode::Exclusive)? {
            return Ok(lock);
        }
        waiting()?;
        FileLock::acquire(self.lock_entry(name)?, LockMode::Exclusive)
    }
}

/// Publishes `html` with the status and the header fields of `parts` as the
/// page `artifact` of the site root of `publisher`, whose file is
/// `file_path`. The metadata record of the page is made, as
/// [`MetadataRecord::encode`] makes it, before the site root is
/// coordinated.
///
/// The steps change the site root through [`Tracked`] directories of one
/// ledger, which [`PublicationGuard::settle`] takes once the steps return.
///
/// [`PublicationGuard::settle`]: storage::PublicationGuard::settle
pub(super) fn publish(
    publisher: storage::Publisher<'_>,
    artifact: &ArtifactPath,
    file_path: &Path,
    html: &str,
    parts: &ResponseParts,
) -> Result<(), StaticStorageError> {
    use sha2::Digest;
    #[cfg(test)]
    crate::checkpoint::blocking(BlockingStep::DigestStarting, Key::path(file_path))?;
    let digest = format!("{:x}", sha2::Sha256::digest(html.as_bytes()));
    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    let metadata: StoredResponse = (
        1,
        digest,
        parts.status.map(|status| status.as_u16()),
        headers,
    );
    let record = MetadataRecord::encode(&metadata)?;
    let recorded = (metadata, record);
    let coordination = storage::coordinate(publisher)?;
    let ledger = storage::Ledger::new();
    let published = steps(&coordination, &ledger, artifact, file_path, html, &recorded);
    coordination.settle(&ledger);
    published
}

/// The steps of [`publish`] under `coordination`, whose changes `ledger`
/// records, with the metadata of the page and the record that encodes it.
fn steps(
    coordination: &storage::PublicationGuard,
    ledger: &storage::Ledger,
    artifact: &ArtifactPath,
    file_path: &Path,
    html: &str,
    (metadata, record): &(StoredResponse, MetadataRecord),
) -> Result<(), StaticStorageError> {
    let root = coordination.site_root();
    let probe = step(Step::Names, file_path, || root.probe(artifact.file()))?;
    let reclaimed = coordination.reclaim_before_admission(
        || scratch::ScratchLock::find_staged_files(&probe, artifact.file()),
        |(dir, name)| {
            step(Step::Reclaim, file_path, || {
                scratch::ScratchLock::acquire(dir, &name, ledger)
            })
        },
    )?;
    step(Step::Admission, file_path, || {
        coordination.admit(
            &probe,
            artifact.file(),
            html.len() as u64,
            record.length(),
            ledger,
        )
    })?;
    let scratch = step(Step::Directory, file_path, || match reclaimed {
        Some(scratch) => Ok(scratch),
        None => {
            let (dir, name) = root.destination(artifact.file(), |dir, name| {
                Tracked::new(dir, ledger).create_dir(name)
            })?;
            scratch::ScratchLock::awaiting(dir, Path::new(&name), ledger, || {
                #[cfg(test)]
                crate::checkpoint::blocking(
                    BlockingStep::ScratchLockContended,
                    Key::path(file_path),
                )?;
                Ok(())
            })
        }
    })?;
    let dir = scratch.dir();
    let at = Tracked::new(dir, ledger);
    let (staged_html, staged_metadata) = step(Step::Staging, file_path, || {
        Ok::<_, io::Error>((
            scratch.stage(scratch::Part::Html, html.as_bytes())?,
            scratch.stage(scratch::Part::Metadata, record.bytes())?,
        ))
    })?;
    let (_publication, made) = step(Step::LockAndMetadataDirectory, file_path, || {
        Ok::<_, io::Error>((
            at.lock(Path::new(PUBLICATION_LOCK), || Ok(()))?,
            metadata_directory(at)?,
        ))
    })?;
    if made {
        step(Step::MetadataDirectoryMade, file_path, || {
            crate::platform::sync_dir(dir)
        })?;
    }
    step(Step::MetadataRename, file_path, || {
        destinations(at, scratch.name())?;
        staged_metadata.publish()
    })?;
    step(Step::MetadataSync, file_path, || {
        crate::platform::sync_dir(&dir.open_dir(METADATA_DIRECTORY)?)
    })?;
    #[cfg(test)]
    crate::checkpoint::blocking(BlockingStep::MetadataCommitted, Key::path(file_path))?;
    step(Step::HtmlRename, file_path, || staged_html.publish())?;
    // The pair is published at this point, so an error after it does not
    // fail the publication. A pair that `remember_published` cannot record
    // is verified by its first read instead.
    if let Err(error) = step(Step::DirectorySync, file_path, || {
        crate::platform::sync_dir(dir)
    }) {
        unsynced(file_path, &error);
    }
    let _ = remember_published(
        root,
        file_path,
        artifact.file(),
        dir,
        metadata,
        &record.tag(),
        std::time::SystemTime::now(),
    );
    Ok(())
}

/// Makes the metadata directory in the directory of `at` unless
/// [`Dir::is_dir`](cap_std::fs::Dir::is_dir) finds a directory at its name;
/// whether it made it.
fn metadata_directory(at: Tracked<'_>) -> io::Result<bool> {
    let dir = at.dir();
    match at.create_dir(Path::new(METADATA_DIRECTORY)) {
        Ok(()) => Ok(true),
        Err(_) if dir.is_dir(METADATA_DIRECTORY) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Looks at the entries in the directory of `at` that the renames of the
/// page `name` replace, without following a link at either name: a
/// directory at the name of the page is an error, and a directory at the
/// name of its metadata record is removed, which fails unless it is empty.
fn destinations(at: Tracked<'_>, name: &Path) -> io::Result<()> {
    let dir = at.dir();
    let is_directory = |entry: &Path| match dir.symlink_metadata(entry) {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    if is_directory(name)? {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!(
                "a directory is at the name of the static page {}",
                name.display()
            ),
        ));
    }
    let record = metadata_name(name);
    if is_directory(&record)? {
        at.remove_dir(&record)?;
    }
    Ok(())
}

/// Reports `error`, the failure of the sync of the directory of the page
/// file `file_path` after both of its files were renamed into place.
fn unsynced(file_path: &Path, error: &io::Error) {
    let report = || {
        format!(
            "the static page {} is published, but the sync of its directory failed: {error}",
            file_path.display()
        )
    };
    #[cfg(test)]
    crate::checkpoint::noted(Observed::DirectoryUnsynced, Key::path(file_path), report);
    crate::diag::report(crate::diag::Level::Warn, report);
}
