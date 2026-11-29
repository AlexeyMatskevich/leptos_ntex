//! The FIFOs of the fixtures, with the permissions that the fixture names.

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

/// Makes a FIFO at `path` with the program `mkfifo` and sets its
/// permissions to `mode`, whatever the umask of the process.
///
/// # Panics
///
/// As [`fifo_made_by`].
pub fn fifo(path: &Path, mode: u32) {
    let mut maker = Command::new("mkfifo");
    maker.arg(path);
    fifo_made_by(maker, path, mode);
}

/// Runs `maker`, a command that makes a FIFO at `path`, and then sets the
/// permissions of `path` to `mode`.
///
/// # Panics
///
/// With a message that names `path` and the reason: `maker` cannot be
/// started, it exits with a status other than success, or the permissions
/// cannot be set.
#[doc(hidden)]
pub fn fifo_made_by(mut maker: Command, path: &Path, mode: u32) {
    let program = maker.get_program().to_owned();
    let status = maker.status().unwrap_or_else(|error| {
        panic!(
            "the FIFO fixture at {}: cannot start {program:?}: {error}",
            path.display()
        )
    });
    assert!(
        status.success(),
        "the FIFO fixture at {}: {program:?} exited with {status}",
        path.display()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap_or_else(|error| {
        panic!(
            "the FIFO fixture at {}: cannot set its mode to {mode:o}: {error}",
            path.display()
        )
    });
}
