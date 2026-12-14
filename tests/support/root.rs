//! Temporary directories for tests.

use std::{path::Path, sync::Arc};

/// A [`tempfile::TempDir`] that [`tempfile::Builder`] creates,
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

    /// A root with the prefix `leptos_ntex_<name>_` in a directory that
    /// matches names as `rule` says: for [`NameRule::Exact`] as
    /// [`TempRoot::new`] creates it, and for [`NameRule::Folding`] in the
    /// directory that [`CASE_FOLDING_DIRECTORY_VARIABLE`] names.
    ///
    /// # Panics
    ///
    /// When that variable is not set for [`NameRule::Folding`], when the
    /// directory cannot be created, and when the new directory does not
    /// match names as `rule` says.
    pub fn with_name_rule(name: &str, rule: NameRule) -> Self {
        let root = match rule {
            NameRule::Exact => Self::new(name),
            NameRule::Folding => {
                let Some(parent) = std::env::var_os(CASE_FOLDING_DIRECTORY_VARIABLE) else {
                    panic!(
                        "{CASE_FOLDING_DIRECTORY_VARIABLE} names no directory; a leaf in a directory that folds case needs one, as CONTRIBUTING.md says"
                    )
                };
                let prefix = format!("leptos_ntex_{name}_");
                match tempfile::Builder::new().prefix(&prefix).tempdir_in(&parent) {
                    Ok(directory) => Self::of(directory),
                    Err(error) => panic!(
                        "cannot create a directory with the prefix {prefix} in {parent:?}: {error}"
                    ),
                }
            }
        };
        let case = opens_one_entry(&root, "Probe", "probe");
        let normalization = opens_one_entry(&root, "caf\u{e9}", "cafe\u{301}");
        let declared = match rule {
            NameRule::Exact => false,
            NameRule::Folding => true,
        };
        assert!(
            case == declared && normalization == declared,
            "the directory {:?} was taken for NameRule::{rule:?}; there a name that differs from the name of an entry only in case opens that entry: {case}, and one that differs only in Unicode normalization: {normalization}",
            root.path()
        );
        root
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

/// How a directory matches the name of an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameRule {
    /// Byte for byte: neither the case of a letter nor Unicode
    /// normalization makes two names one.
    Exact,
    /// Regardless of the case of a letter and of Unicode normalization, as a
    /// directory of Linux with the casefold flag matches.
    Folding,
}

/// The variable that names the directory in which
/// [`TempRoot::with_name_rule`] creates a root for [`NameRule::Folding`].
pub const CASE_FOLDING_DIRECTORY_VARIABLE: &str = "LEPTOS_NTEX_CASE_FOLDING_DIRECTORY";

/// Whether `other` opens the empty file `stored` that this call creates in
/// the empty directory `root`, and then removes.
fn opens_one_entry(root: &Path, stored: &str, other: &str) -> bool {
    let entry = root.join(stored);
    std::fs::write(&entry, "").unwrap();
    let found = match std::fs::symlink_metadata(root.join(other)) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => panic!("cannot look up {other:?} in {root:?}: {error}"),
    };
    std::fs::remove_file(entry).unwrap();
    found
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
