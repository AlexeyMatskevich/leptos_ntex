//! The shared context that the adapter gives the root Owner of a render and
//! of a route walk.

use hydration_context::{
    PinnedFuture, PinnedStream, SerializedDataId, SharedContext, SsrSharedContext,
};
use leptos::error::{Error, ErrorId};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll};

/// The deferred work of a [`Shared`].
enum Deferred {
    Open(VecDeque<PinnedFuture<()>>),
    /// The context takes no more.
    Closed,
}

/// The shared context of the root Owner of a life that the adapter creates.
/// It answers as an `SsrSharedContext` does, but keeps the deferred work
/// itself: `await_deferred` takes all of it as a [`Batch`], and
/// [`Shared::take_or_close`] takes its first unit. Once closed,
/// `defer_stream` destroys the work that it is given.
pub(crate) struct Shared {
    inner: SsrSharedContext,
    deferred: Mutex<Deferred>,
}

impl Shared {
    /// A new context, empty.
    pub(crate) fn new() -> Self {
        #[allow(
            clippy::disallowed_methods,
            reason = "the adapter keeps the deferred work of the context that it makes here"
        )]
        let inner = SsrSharedContext::new();
        Self {
            inner,
            deferred: Mutex::new(Deferred::Open(VecDeque::new())),
        }
    }

    fn deferred(&self) -> std::sync::MutexGuard<'_, Deferred> {
        self.deferred.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the first unit of deferred work, or closes this context when
    /// it holds none, under one lock.
    pub(crate) fn take_or_close(&self) -> Option<PinnedFuture<()>> {
        let mut deferred = self.deferred();
        let Deferred::Open(units) = &mut *deferred else {
            return None;
        };
        let unit = units.pop_front();
        if unit.is_none() {
            *deferred = Deferred::Closed;
        }
        unit
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.inner, f)
    }
}

impl SharedContext for Shared {
    fn is_browser(&self) -> bool {
        self.inner.is_browser()
    }

    fn next_id(&self) -> SerializedDataId {
        self.inner.next_id()
    }

    fn write_async(&self, id: SerializedDataId, fut: PinnedFuture<String>) {
        self.inner.write_async(id, fut);
    }

    fn read_data(&self, id: &SerializedDataId) -> Option<String> {
        self.inner.read_data(id)
    }

    fn await_data(&self, id: &SerializedDataId) -> Option<String> {
        self.inner.await_data(id)
    }

    fn pending_data(&self) -> Option<PinnedStream<String>> {
        self.inner.pending_data()
    }

    fn during_hydration(&self) -> bool {
        self.inner.during_hydration()
    }

    fn hydration_complete(&self) {
        self.inner.hydration_complete();
    }

    fn get_is_hydrating(&self) -> bool {
        self.inner.get_is_hydrating()
    }

    fn set_is_hydrating(&self, is_hydrating: bool) {
        self.inner.set_is_hydrating(is_hydrating);
    }

    fn take_errors(&self) -> Vec<(SerializedDataId, ErrorId, Error)> {
        self.inner.take_errors()
    }

    fn errors(&self, boundary_id: &SerializedDataId) -> Vec<(ErrorId, Error)> {
        self.inner.errors(boundary_id)
    }

    fn seal_errors(&self, boundary_id: &SerializedDataId) {
        self.inner.seal_errors(boundary_id);
    }

    fn register_error(&self, error_boundary: SerializedDataId, error_id: ErrorId, error: Error) {
        self.inner.register_error(error_boundary, error_id, error);
    }

    fn defer_stream(&self, wait_for: PinnedFuture<()>) {
        let refused = match &mut *self.deferred() {
            Deferred::Open(units) => {
                units.push_back(wait_for);
                None
            }
            Deferred::Closed => Some(wait_for),
        };
        // Outside the lock: its destructor may register more.
        drop(refused);
    }

    fn await_deferred(&self) -> Option<PinnedFuture<()>> {
        let units = match &mut *self.deferred() {
            Deferred::Open(units) => std::mem::take(units),
            Deferred::Closed => VecDeque::new(),
        };
        (!units.is_empty()).then(|| Box::pin(Batch(units.into())) as PinnedFuture<()>)
    }

    fn set_incomplete_chunk(&self, id: SerializedDataId) {
        self.inner.set_incomplete_chunk(id);
    }

    fn get_incomplete_chunk(&self, id: &SerializedDataId) -> bool {
        self.inner.get_incomplete_chunk(id)
    }
}

/// The deferred work that `await_deferred` took: each poll polls, in order,
/// each unit that has not finished and destroys a unit once it finishes. It
/// is ready when no unit is left. Its drop runs
/// [`destroy_each`](crate::owner::destroy_each).
struct Batch(Vec<PinnedFuture<()>>);

impl Drop for Batch {
    fn drop(&mut self) {
        crate::owner::destroy_each(std::mem::take(&mut self.0));
    }
}

impl Future for Batch {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0
            .retain_mut(|unit| unit.as_mut().poll(cx).is_pending());
        if self.0.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}
