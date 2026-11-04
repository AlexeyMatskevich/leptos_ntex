//! The publication of a static page: the steps that put its HTML and its
//! metadata record in place, in the order [`publish`] takes them.

use super::*;

/// A step of [`publish`], in the order it takes them. An error of a step
/// before [`Step::DirectorySync`] ends the publication with that error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Step {
    /// Looks up the directories and the name of the page below the site
    /// root, as [`SiteRoot::probe`](crate::fs_boundary::SiteRoot::probe)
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

/// Publishes `html` with the status and the header fields of `parts` as the
/// page `artifact` of the site root at `root`, whose file is `file_path`,
/// under the policy whose storage is `storage`, if any.
pub(super) fn publish(
    root: &Path,
    storage: Option<&storage::Storage>,
    artifact: &ArtifactPath,
    file_path: &Path,
    html: &str,
    parts: &ResponseParts,
) -> Result<(), StaticStorageError> {
    use sha2::Digest;
    let coordination = storage::coordinate(root, storage)?;
    let root = coordination.site_root();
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
    let metadata_bytes = serde_json::to_vec(&metadata).map_err(io::Error::other)?;
    let tag = RecordTag::of(&metadata_bytes);
    let probe = step(Step::Names, file_path, || root.probe(artifact.file()))?;
    let reclaimed = coordination.reclaim_before_admission(
        || scratch::ScratchLock::find_staged_files(&probe, artifact.file()),
        |(dir, name)| {
            step(Step::Reclaim, file_path, || {
                scratch::ScratchLock::acquire(dir, &name)
            })
        },
    )?;
    step(Step::Admission, file_path, || {
        coordination.admit(
            artifact.file(),
            html.len() as u64,
            metadata_bytes.len() as u64,
        )
    })?;
    let scratch = step(Step::Directory, file_path, || match reclaimed {
        Some(scratch) => Ok(scratch),
        None => {
            let (dir, name) = root.destination(artifact.file())?;
            scratch::ScratchLock::awaiting(dir, Path::new(&name), || {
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
    let (staged_html, staged_metadata) = step(Step::Staging, file_path, || {
        Ok::<_, io::Error>((
            scratch.stage(scratch::Part::Html, html.as_bytes())?,
            scratch.stage(scratch::Part::Metadata, &metadata_bytes)?,
        ))
    })?;
    let (_publication, made) = step(Step::LockAndMetadataDirectory, file_path, || {
        Ok::<_, io::Error>((publication_lock(dir, true)?, metadata_directory(dir)?))
    })?;
    if made {
        step(Step::MetadataDirectoryMade, file_path, || {
            crate::platform::sync_dir(dir)
        })?;
    }
    step(Step::MetadataRename, file_path, || {
        destinations(dir, scratch.name())?;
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
        &metadata,
        &tag,
        std::time::SystemTime::now(),
    );
    coordination.commit();
    Ok(())
}

/// Makes the metadata directory in `dir` unless
/// [`Dir::is_dir`](cap_std::fs::Dir::is_dir) finds a directory at its name;
/// whether it made it.
fn metadata_directory(dir: &cap_std::fs::Dir) -> io::Result<bool> {
    match dir.create_dir(METADATA_DIRECTORY) {
        Ok(()) => Ok(true),
        Err(_) if dir.is_dir(METADATA_DIRECTORY) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Looks at the entries in `dir` that the renames of the page `name`
/// replace, without following a link at either name: a directory at the
/// name of the page is an error, and a directory at the name of its
/// metadata record is removed, which fails unless it is empty.
fn destinations(dir: &cap_std::fs::Dir, name: &Path) -> io::Result<()> {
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
        dir.remove_dir(&record)?;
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
