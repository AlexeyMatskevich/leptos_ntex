//! The panics that begin on the thread of a run.
//!
//! A run that goes through [`under`] fails the leaf when the number of
//! panics that began on its thread while it ran differs from the number
//! that the leaf declares, `0` unless the leaf names another. Such panics
//! include the ones that the adapter stops and answers with a response, so
//! a fixture whose own assertion fails inside application code fails its
//! leaf even when the leaf does not read the status.
//!
//! The runs that go through it are `super::runtime::run`, `run_with`,
//! `run_with_deadline_ms`, `run_expecting_panics` and `worker`. Panics on
//! other threads, such as the worker threads of a server that
//! `ntex::web::test::server` starts, are not counted: a leaf that expects
//! them observes them itself.
//!
//! The count comes from a panic hook, installed once per process, that
//! counts a panic on its thread when the panic begins, whoever catches it,
//! and then, outside [`quiet`], calls the hook that was installed before it,
//! so what such a panic prints does not change. A panic resumed with
//! `std::panic::resume_unwind` does not run the hook and is not counted: the
//! failure of a leaf through `super::runtime::fail`, and a panic that a
//! fixture makes on purpose that way so that it prints nothing.

use std::{cell::Cell, panic, sync::Once};

thread_local! {
    /// The panics that began on this thread since the hook was installed.
    static PANICS: Cell<usize> = const { Cell::new(0) };
    /// Whether the hook prints nothing for a panic on this thread
    /// ([`quiet`]).
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Installs the hook of this module, once per process.
fn counting() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let _ = PANICS.try_with(|panics| panics.set(panics.get() + 1));
            if !QUIET.try_with(Cell::get).unwrap_or(false) {
                previous(info);
            }
        }));
    });
}

/// The panics that began on this thread since the hook of this module was
/// installed, which this call installs when it is not.
pub fn begun() -> usize {
    counting();
    PANICS.get()
}

/// Has the hook of this module print nothing for a panic that begins on this
/// thread from now until the thread ends; such a panic is still counted.
pub fn quiet_until_the_thread_ends() {
    counting();
    QUIET.set(true);
}

/// Runs `run` on this thread and returns its output, with the hook of this
/// module installed and printing nothing for a panic that begins on this
/// thread while `run` runs; such a panic is still counted. A leaf that
/// catches the panics of a dependency on purpose runs the call through it,
/// so that a failure of the leaf shows its assertion alone.
pub fn quiet<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = QUIET.try_with(|quiet| quiet.set(self.0));
        }
    }
    counting();
    let _restore = Restore(QUIET.replace(true));
    run()
}

/// Runs `run` on this thread and returns its output.
///
/// # Panics
///
/// When a panic leaves `run`, it unwinds from here with its payload. When
/// `run` returns and the panics that began on this thread while it ran
/// number other than `expected`, it fails the leaf through
/// `super::runtime::fail` with the message `unexpected panic under the
/// runtime: {counted} panics began on the thread of the run, and the leaf
/// expects {expected}`.
pub fn under<T>(expected: usize, run: impl FnOnce() -> T) -> T {
    counting();
    let before = PANICS.get();
    let output = run();
    let counted = PANICS.get() - before;
    if counted != expected {
        super::runtime::fail(format!(
            "unexpected panic under the runtime: {counted} panics began on the thread of the run, and the leaf expects {expected}"
        ));
    }
    output
}
