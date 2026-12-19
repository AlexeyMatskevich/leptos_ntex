//! The one place where a library test makes a subscriber of `tracing` the
//! default of its thread.

use std::sync::OnceLock;

/// A subscriber that enables nothing.
struct Absent;

impl tracing::Subscriber for Absent {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        false
    }
    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::OFF)
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Makes `subscriber` the default of this thread until the guard is
/// dropped.
///
/// `tracing_core` caches the interest of a callsite for the process.
/// While one dispatcher is registered, the dispatcher of the thread that
/// reaches the callsite first decides it, so a thread without a
/// subscriber would hide the callsite from this one. Two dispatchers of
/// [`Absent`], kept for the process, make it decided over every
/// registered dispatcher.
#[allow(
    clippy::disallowed_methods,
    reason = "this is the one place where a library test makes a subscriber the default of its thread"
)]
pub(crate) fn subscribed(
    subscriber: impl tracing::Subscriber + Send + Sync + 'static,
) -> tracing::subscriber::DefaultGuard {
    static KEPT: OnceLock<[tracing::Dispatch; 2]> = OnceLock::new();
    KEPT.get_or_init(|| {
        [
            tracing::Dispatch::new(Absent),
            tracing::Dispatch::new(Absent),
        ]
    });
    tracing::subscriber::set_default(subscriber)
}
