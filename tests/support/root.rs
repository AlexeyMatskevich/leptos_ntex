//! Temporary directories that tests create and remove.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// A directory created for a test. When the last of its handles drops,
/// also in a drop during a panic, the directory is removed with
/// [`std::fs::remove_dir_all`], and a failure of that removal is ignored.
///
/// The directory is `<base>/leptos_ntex_<name>_<process id>_<n>`, where `n`
/// is the next value of a counter of the process, which no two roots of the
/// process share. The directory is created with [`std::fs::create_dir`];
/// when a directory already exists at the path, such as one that an earlier
/// process with the same id left behind, the path is skipped for the next
/// value of the counter.
#[derive(Clone, Debug)]
pub struct TempRoot(Arc<Inner>);

#[derive(Debug)]
struct Inner(PathBuf);

impl Drop for Inner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static NEXT: AtomicU64 = AtomicU64::new(0);

impl TempRoot {
    /// A root in the system temporary directory, [`std::env::temp_dir`].
    ///
    /// # Panics
    ///
    /// As [`TempRoot::new_in`].
    pub fn new(name: &str) -> Self {
        Self::new_in(&std::env::temp_dir(), name)
    }

    /// A root in the existing directory `base`.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created for another reason than an
    /// existing entry at its path.
    pub fn new_in(base: &Path, name: &str) -> Self {
        let process = std::process::id();
        loop {
            let path = base.join(format!(
                "leptos_ntex_{name}_{process}_{}",
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(Arc::new(Inner(path))),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!(
                    "cannot create the temporary directory {}: {error}",
                    path.display()
                ),
            }
        }
    }

    /// The path of the directory.
    pub fn path(&self) -> &Path {
        &self.0.0
    }
}

impl std::ops::Deref for TempRoot {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.path()
    }
}

impl AsRef<Path> for TempRoot {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}
