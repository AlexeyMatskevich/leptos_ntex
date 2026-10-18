//! Diagnostics the adapter emits about its configuration and its static
//! generation.
//!
//! There are two sinks: stderr, where a diagnostic is one line
//! `warning: <message>` or `error: <message>`, and, when the `tracing`
//! feature is enabled, `tracing`, where it is an event of the same level,
//! with the target `leptos_ntex_unofficial::diag`, whose message is
//! `<message>`. [`report`] and [`ReportOnce`] say which sinks they write to.
//! Building the message and the writes run inside one panic guard, and a
//! failed write to stderr is ignored, so emitting a diagnostic does not
//! panic.

use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Warn,
    Error,
}

/// Emits a diagnostic to one sink: a `tracing` event when the `tracing`
/// feature is enabled, a line on stderr otherwise.
pub(crate) fn report(level: Level, message: impl FnOnce() -> String) {
    emit(level, message, !cfg!(feature = "tracing"));
}

/// A report made at most once per process.
///
/// The report is written to stderr and, when the `tracing` feature is
/// enabled, also as a `tracing` event: a process that is misconfigured may
/// not have installed a subscriber yet.
///
/// The flag is set before the attempt, so a failed emission is neither
/// retried nor remembered as a fault.
pub(crate) struct ReportOnce(AtomicBool);

impl ReportOnce {
    pub(crate) const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    pub(crate) fn report(&self, level: Level, message: impl FnOnce() -> String) {
        if self.0.load(Ordering::Relaxed) || self.0.swap(true, Ordering::Relaxed) {
            return;
        }
        emit(level, message, true);
    }
}

/// Writes `message` to stderr when `to_stderr` holds, and to `tracing` when
/// the feature is enabled, inside one panic guard. The line on stderr is
/// written before `emit` returns.
fn emit(level: Level, message: impl FnOnce() -> String, to_stderr: bool) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let message = message();
        if to_stderr {
            let label = match level {
                Level::Warn => "warning",
                Level::Error => "error",
            };
            let _ = writeln!(std::io::stderr(), "{label}: {message}");
        }
        #[cfg(feature = "tracing")]
        match level {
            Level::Warn => tracing::warn!("{message}"),
            Level::Error => tracing::error!("{message}"),
        }
    }));
}
