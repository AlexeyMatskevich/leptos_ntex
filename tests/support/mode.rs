//! The permission bits of the entries of the fixtures.

use std::{
    fs,
    io::{self, ErrorKind},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// The name of the entry that [`set_by`] makes in a directory to try the
/// permission to write.
const PROBE: &str = ".leptos-ntex-mode-probe";

/// Sets the permission bits of `path` to `mode` and proves that this
/// process is refused each permission that `mode` takes from the owner.
///
/// # Errors
///
/// As [`set_by`].
///
/// # Panics
///
/// As [`set_by`].
pub fn set(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    #[allow(
        clippy::disallowed_methods,
        reason = "the one place where a fixture sets the permission bits of an entry"
    )]
    let change =
        |path: &Path, mode: u32| fs::set_permissions(path, fs::Permissions::from_mode(mode));
    set_by(change, path.as_ref(), mode)
}

/// As [`set`], with `change` in place of `std::fs::set_permissions`.
///
/// # Errors
///
/// The error of `change`, or of reading the type of `path` after it.
///
/// # Panics
///
/// When `mode` takes from the owner the permission to read or to write a
/// file, or to read, to write or to search a directory, and this process
/// still has it after `change`, with a message that names `path`, `mode`
/// and each such permission.
#[doc(hidden)]
pub fn set_by(
    change: impl FnOnce(&Path, u32) -> io::Result<()>,
    path: &Path,
    mode: u32,
) -> io::Result<()> {
    change(path, mode)?;
    if mode & 0o700 == 0o700 {
        return Ok(());
    }
    let kept = kept(path, mode, fs::metadata(path)?.is_dir());
    assert!(
        kept.is_empty(),
        "the fixture at {}: the mode {mode:03o} takes the permission to {} from the owner, and this process still has it; a leaf that takes a permission runs as a user whom the permission bits bind, not as root",
        path.display(),
        listed(&kept)
    );
    Ok(())
}

/// An attempt to use one permission on an entry.
type Attempt<'a> = Box<dyn Fn() -> io::Result<()> + 'a>;

/// Each permission that `mode` takes from the owner of `path` and that
/// this process is not refused, tried in the order read, write, search.
fn kept(path: &Path, mode: u32, directory: bool) -> Vec<&'static str> {
    let probe = path.join(PROBE);
    let attempts: Vec<(u32, &'static str, Attempt<'_>)> = if directory {
        vec![
            (0o400, "read", Box::new(|| fs::File::open(path).map(drop))),
            (0o200, "write", Box::new(|| made(&probe))),
            (
                0o100,
                "search",
                Box::new(|| fs::symlink_metadata(&probe).map(drop)),
            ),
        ]
    } else {
        vec![
            (
                0o400,
                "read",
                Box::new(|| opened(path, fs::OpenOptions::new().read(true))),
            ),
            (
                0o200,
                "write",
                Box::new(|| opened(path, fs::OpenOptions::new().write(true))),
            ),
        ]
    };
    attempts
        .into_iter()
        .filter(|(bit, _, _)| mode & bit == 0)
        .filter(|(_, _, attempt)| {
            !matches!(attempt(), Err(error) if error.kind() == ErrorKind::PermissionDenied)
        })
        .map(|(_, permission, _)| permission)
        .collect()
}

/// Makes the entry `probe` and removes it again, so that a directory of a
/// fixture holds no entry of the attempt.
fn made(probe: &Path) -> io::Result<()> {
    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(probe);
    if made.is_ok() {
        let _ = fs::remove_file(probe);
    }
    made.map(drop)
}

/// Opens `path` with `options` without waiting, so that the open of a FIFO
/// does not wait for its other end.
fn opened(path: &Path, options: &mut fs::OpenOptions) -> io::Result<()> {
    options
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .map(drop)
}

/// `permissions` as a list in English.
fn listed(permissions: &[&str]) -> String {
    match permissions {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}
