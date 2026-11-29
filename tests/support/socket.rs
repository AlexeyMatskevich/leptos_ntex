//! The sockets of the fixtures.

use std::{fs, io, os::unix::net::UnixListener, path::Path};

/// A listening socket at `at`, bound to `s` right under `root` and renamed
/// to `at`, so that the bound path fits in `sun_path` however deep `at` lies
/// below `root`.
pub fn socket(root: &Path, at: &Path) -> io::Result<UnixListener> {
    let bound = root.join("s");
    #[allow(
        clippy::disallowed_methods,
        reason = "the one place where a fixture binds a socket, to a short path under its root"
    )]
    let listener = UnixListener::bind(&bound)?;
    fs::rename(&bound, at)?;
    Ok(listener)
}
