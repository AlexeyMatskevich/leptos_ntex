//! Diagnostics the adapter emits.
//!
//! There are two sinks: stderr, where a diagnostic is one line
//! `warning: <message>` or `error: <message>`, and, when the `tracing`
//! feature is enabled, `tracing`, where it is an event of the same level,
//! with the target `leptos_ntex_unofficial::diag`, whose message is
//! `<message>`. [`report`], [`report_to_both`] and [`ReportOnce`] say which
//! sinks they write to.
//! Building the message and the writes run inside one panic guard, and a
//! failed write to stderr is ignored, so emitting a diagnostic does not
//! panic. No other file under src/ has a `cfg` predicate on the `tracing`
//! feature that holds outside test builds, as the specification
//! `the_conditionals_on_the_tracing_feature` in
//! tests/platform_conditionals.rs holds.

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

/// Emits a diagnostic to stderr and, when the `tracing` feature is enabled,
/// also as a `tracing` event: a process that is misconfigured may not have
/// installed a subscriber yet.
pub(crate) fn report_to_both(level: Level, message: impl FnOnce() -> String) {
    emit(level, message, true);
}

/// A report made at most once per process, through [`report_to_both`].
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
        report_to_both(level, message);
    }
}

/// Writes `message` to stderr when `to_stderr` holds, and to `tracing` when
/// the feature is enabled, inside one panic guard. The line on stderr is
/// written before `emit` returns.
#[allow(
    clippy::disallowed_methods,
    reason = "this function writes the diagnostics of the library"
)]
fn emit(level: Level, message: impl FnOnce() -> String, to_stderr: bool) {
    attempt(|| {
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
    });
}

/// Runs `f` inside a panic guard: its value, or `None` when it panicked. The
/// payload of the panic is destroyed as [`crate::payload::destroy`] says,
/// and neither that panic nor a panic of a destructor of a payload is
/// reported: the sink of this module is what may have panicked.
fn attempt<T>(f: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => Some(value),
        Err(payload) => {
            crate::payload::destroy(payload, || (), |_| ());
            None
        }
    }
}

/// `work`, the future of the request `req`, inside a span of the `tracing`
/// subscriber when the `tracing` feature is enabled; `work` itself
/// otherwise.
///
/// The span is created when `request` is called: its level is `TRACE`, its
/// name `request`, its target `leptos_ntex_unofficial::diag`, and its
/// fields `method`, the method of `req`, and `path`,
/// the path of `req` without its query. The returned future enters the span
/// around each poll of `work` and around the destruction of `work`, which
/// happens when the returned future is dropped, and then closes the span.
///
/// Each call that the span makes to the subscriber runs in a panic guard: a
/// panic in `new_span` leaves `work` without a span, a panic in an entry
/// leaves that poll or that destruction outside the span, and a panic in an
/// exit or in the closing of the span is dropped. The returned
/// future gives what `work` gives; a panic of a poll or of the destruction
/// of `work` leaves the returned future after the span was exited.
#[cfg(feature = "tracing")]
#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "this function opens the span of a request"
)]
pub(crate) fn request<F: std::future::Future>(
    req: &ntex::web::HttpRequest,
    work: F,
) -> impl std::future::Future<Output = F::Output> + use<F> {
    let span =
        attempt(|| tracing::trace_span!("request", method = %req.method(), path = req.path()));
    InSpan {
        span,
        work: Some(Box::pin(work)),
    }
}

/// `work` itself: without the `tracing` feature a request has no span.
#[cfg(not(feature = "tracing"))]
pub(crate) fn request<F: std::future::Future>(_: &ntex::web::HttpRequest, work: F) -> F {
    work
}

/// The future of [`request`].
#[cfg(feature = "tracing")]
#[allow(
    clippy::disallowed_types,
    reason = "this future holds the span of a request"
)]
struct InSpan<F> {
    /// The span of the request; `None` when its creation panicked, or once
    /// it is closed.
    span: Option<tracing::Span>,
    /// The future of the request, until the destruction of `InSpan`.
    work: Option<std::pin::Pin<Box<F>>>,
}

#[cfg(feature = "tracing")]
impl<F> InSpan<F> {
    /// Runs `f` with the span entered when its entry did not panic, then
    /// exits the span; a panic of `f` is resumed after the exit.
    #[allow(
        clippy::disallowed_types,
        reason = "this function enters and exits the span of a request"
    )]
    fn inside<T>(span: Option<&tracing::Span>, f: impl FnOnce() -> T) -> T {
        let entered = span
            .and_then(|span| attempt(|| span.with_subscriber(|(id, dispatch)| dispatch.enter(id))))
            .flatten()
            .is_some();
        let done = std::panic::catch_unwind(AssertUnwindSafe(f));
        if entered {
            attempt(|| {
                span.and_then(|span| span.with_subscriber(|(id, dispatch)| dispatch.exit(id)))
            });
        }
        match done {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

#[cfg(feature = "tracing")]
impl<F: std::future::Future> std::future::Future for InSpan<F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        let this = &mut *self;
        let work = this
            .work
            .as_mut()
            .expect("the future of a request is polled before its destruction");
        Self::inside(this.span.as_ref(), || work.as_mut().poll(cx))
    }
}

#[cfg(feature = "tracing")]
impl<F> Drop for InSpan<F> {
    fn drop(&mut self) {
        let work = self.work.take();
        let destroyed = std::panic::catch_unwind(AssertUnwindSafe(|| {
            Self::inside(self.span.as_ref(), || drop(work));
        }));
        let span = self.span.take();
        attempt(|| drop(span));
        if let Err(payload) = destroyed {
            std::panic::resume_unwind(payload);
        }
    }
}

#[cfg(all(test, feature = "tracing"))]
#[path = "diag_specs.rs"]
mod specs;
