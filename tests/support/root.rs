//! Temporary directories for tests.

use std::{path::Path, sync::Arc};

/// A [`tempfile::TempDir`] that [`tempfile::Builder::tempdir`] creates,
/// shared by the clones of this handle. A root made on a thread during a
/// call of `super::runtime::block_on`, as in the future of each run of that
/// module, is removed no earlier than the end of that call. Its path is
/// UTF-8, so the text of that path names the same directory.
#[derive(Clone, Debug)]
pub struct TempRoot(Arc<tempfile::TempDir>);

impl TempRoot {
    /// A root that [`tempfile::Builder::tempdir`] creates with the prefix
    /// `leptos_ntex_<name>_`.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created, and as [`TempRoot::of`] does.
    pub fn new(name: &str) -> Self {
        let prefix = format!("leptos_ntex_{name}_");
        match tempfile::Builder::new().prefix(&prefix).tempdir() {
            Ok(directory) => Self::of(directory),
            Err(error) => {
                panic!("cannot create a temporary directory with the prefix {prefix}: {error}")
            }
        }
    }

    /// The root of `directory`.
    ///
    /// # Panics
    ///
    /// When the path of `directory` is not UTF-8, with `the temporary
    /// directory {path:?} has a path that is not UTF-8; a specification
    /// writes the path of its root as text`.
    #[doc(hidden)]
    pub fn of(directory: tempfile::TempDir) -> Self {
        assert!(
            directory.path().to_str().is_some(),
            "the temporary directory {:?} has a path that is not UTF-8; a specification writes the path of its root as text",
            directory.path()
        );
        let root = Self(Arc::new(directory));
        super::runtime::keep(&root);
        root
    }

    /// The path of the directory.
    pub fn path(&self) -> &Path {
        self.0.path()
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
