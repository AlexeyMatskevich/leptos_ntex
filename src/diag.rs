//! Diagnostics the adapter emits about its own configuration; how a report
//! reaches its sinks is described on [`ReportOnce`].

use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Warn,
    Error,
}

/// A report made at most once per process.
///
/// The report is written to stderr as one line `warning: <message>` or
/// `error: <message>`, and, when the `tracing` feature is enabled, also as a
/// `tracing` event of the same level, with the target
/// `leptos_ntex_unofficial::diag`, whose message is `<message>`: a process
/// that is misconfigured may not have installed a subscriber yet.
///
/// The flag is set before the attempt, so a failed emission is neither
/// retried nor remembered as a fault. Building the message and both writes
/// run inside one panic guard; a failed write to stderr is ignored.
pub(crate) struct ReportOnce(AtomicBool);

impl ReportOnce {
    pub(crate) const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    pub(crate) fn report(&self, level: Level, message: impl FnOnce() -> String) {
        if self.0.load(Ordering::Relaxed) || self.0.swap(true, Ordering::Relaxed) {
            return;
        }
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let message = message();
            let label = match level {
                Level::Warn => "warning",
                Level::Error => "error",
            };
            let _ = writeln!(std::io::stderr(), "{label}: {message}");
            #[cfg(feature = "tracing")]
            match level {
                Level::Warn => tracing::warn!("{message}"),
                Level::Error => tracing::error!("{message}"),
            }
        }));
    }
}
