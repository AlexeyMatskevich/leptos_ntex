//! Managed, thread-affine access to ntex requests stored in Leptos context.

use futures::task::AtomicWaker;
use ntex::web::HttpRequest;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt,
    future::Future,
    pin::Pin,
    rc::{Rc, Weak},
    sync::{
        Arc, Weak as SyncWeak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::{self, ThreadId},
};

thread_local! {
    // Weak entries never own native requests during TLS destruction.
    static SCOPES: RefCell<Vec<Weak<Registry>>> = const { RefCell::new(Vec::new()) };
}
static NEXT_SCOPE: AtomicUsize = AtomicUsize::new(1);

/// A request cannot be created or accessed in the current execution scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestAccessError {
    /// No live [`RequestScope`] exists on this thread.
    MissingScope,
    /// Native access was attempted away from the request's origin thread.
    WrongThread,
    /// The native request's scope has closed.
    Closed,
}

impl fmt::Display for RequestAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingScope => "no active RequestScope on this thread",
            Self::WrongThread => "request access requires its origin thread",
            Self::Closed => "request scope is closed",
        })
    }
}
impl std::error::Error for RequestAccessError {}

/// A transferable handle to an ntex request owned by a local [`RequestScope`].
///
/// Cloning or dropping this handle is safe on any thread. Native access through
/// [`Self::with`] and [`Self::try_into_inner`] requires the origin thread and a
/// live scope. Closing the scope invalidates handles that remain elsewhere.
/// No native request is stored in the transferable handle.
///
/// Unlike a `Deref` implementation, the callback confines borrowed data to one
/// synchronous operation. Return owned values when data must outlive it.
///
/// ```compile_fail
/// # use leptos_ntex_unofficial::Request;
/// fn escaped(request: &Request) -> &str {
///     request.with(|native| native.path()).unwrap()
/// }
/// ```
///
/// The callback may return an owned `HttpRequest::clone()`. That native handle
/// belongs to the application: it remains thread-affine and can keep its graph
/// alive after this scope closes. The same applies to [`Self::into_inner`].
#[derive(Clone)]
pub struct Request(Arc<Token>);

impl Request {
    /// Registers a clone of a native request in the current local scope.
    ///
    /// # Panics
    /// Panics if this thread has no active [`RequestScope`]. Use
    /// [`Self::try_new`] when absence of a scope is an expected outcome.
    pub fn new(req: &HttpRequest) -> Self {
        Self::try_new(req).expect("Request::new requires an active RequestScope")
    }

    /// Registers a clone of a native request in the current local scope.
    pub fn try_new(req: &HttpRequest) -> Result<Self, RequestAccessError> {
        let registry = current_registry().ok_or(RequestAccessError::MissingScope)?;
        Self::try_new_in(ScopeId(registry.id), req)
    }

    /// Registers a clone of a native request in `scope`, whichever scope is
    /// current on this thread.
    ///
    /// # Errors
    ///
    /// [`RequestAccessError::Closed`] when `scope` is not open on this thread.
    pub(crate) fn try_new_in(
        scope: ScopeId,
        req: &HttpRequest,
    ) -> Result<Self, RequestAccessError> {
        let registry = registry(scope.0).ok_or(RequestAccessError::Closed)?;
        let id = registry.next.get();
        registry
            .next
            .set(id.checked_add(1).expect("request identifiers exhausted"));
        let token = Arc::new(Token {
            scope: registry.id,
            id,
            origin: thread::current().id(),
            wake: registry.wake.clone(),
        });
        registry.entries.borrow_mut().insert(
            id,
            Entry {
                native: Rc::new(req.clone()),
                token: Arc::downgrade(&token),
            },
        );
        Ok(Self(token))
    }

    /// Reads the native request synchronously on its origin thread.
    ///
    /// No registry borrow is held while the callback runs. Nested reads are
    /// allowed. If it closes the scope, this invocation pins its native handle
    /// until the callback returns or unwinds; subsequent access reports Closed.
    pub fn with<R>(
        &self,
        work: impl for<'a> FnOnce(&'a HttpRequest) -> R,
    ) -> Result<R, RequestAccessError> {
        if self.0.origin != thread::current().id() {
            return Err(RequestAccessError::WrongThread);
        }
        let registry = registry(self.0.scope).ok_or(RequestAccessError::Closed)?;
        let native = registry
            .entries
            .borrow()
            .get(&self.0.id)
            .map(|entry| entry.native.clone())
            .ok_or(RequestAccessError::Closed)?;
        Ok(work(&native))
    }

    /// Consumes this handle and returns an owned native clone.
    /// Other Request clones keep their own access until the scope closes.
    /// The returned native request must be used and destroyed on its origin.
    pub fn try_into_inner(self) -> Result<HttpRequest, RequestAccessError> {
        self.with(HttpRequest::clone)
    }

    /// Consumes this handle and returns an owned native clone.
    ///
    /// # Panics
    /// Panics on another thread or after the scope has closed. Use
    /// [`Self::try_into_inner`] for fallible access.
    pub fn into_inner(self) -> HttpRequest {
        self.try_into_inner()
            .expect("Request::into_inner requires its live origin scope")
    }
}

#[cfg(test)]
impl Request {
    /// The scope this request is registered in.
    pub(crate) fn scope(&self) -> ScopeId {
        ScopeId(self.0.scope)
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("scope", &self.0.scope)
            .field("origin", &self.0.origin)
            .finish_non_exhaustive()
    }
}

struct Token {
    scope: usize,
    id: usize,
    origin: ThreadId,
    wake: Arc<RetirementWake>,
}
impl Drop for Token {
    fn drop(&mut self) {
        if self.origin == thread::current().id() {
            if let Some(registry) = registry(self.scope) {
                let entry = registry.entries.borrow_mut().remove(&self.id);
                drop_entries(entry);
            }
        } else {
            // AtomicWaker consumes its registered waker, coalescing concurrent
            // retirements until the next root poll registers again.
            self.wake.dirty.store(true, Ordering::Release);
            self.wake.waker.wake();
        }
    }
}
struct RetirementWake {
    waker: AtomicWaker,
    dirty: AtomicBool,
}
struct Entry {
    native: Rc<HttpRequest>,
    token: SyncWeak<Token>,
}
struct Registry {
    id: usize,
    next: Cell<usize>,
    closed: Cell<bool>,
    entries: RefCell<HashMap<usize, Entry>>,
    wake: Arc<RetirementWake>,
    /// What [`bind_to_scope`] bound to this scope.
    bound: RefCell<Vec<SyncWeak<dyn ScopeBound>>>,
    /// The runner of this scope returned the panic of its thread.
    unwound: Cell<bool>,
}
impl Registry {
    fn collect(&self) -> usize {
        let entries = {
            let mut live = self.entries.borrow_mut();
            let retired: Vec<_> = live
                .iter()
                .filter_map(|(id, entry)| (entry.token.strong_count() == 0).then_some(*id))
                .collect();
            retired
                .into_iter()
                .filter_map(|id| live.remove(&id))
                .collect::<Vec<_>>()
        };
        let count = entries.len();
        drop_entries(entries);
        count
    }
}

fn current_registry() -> Option<Rc<Registry>> {
    SCOPES
        .try_with(|scopes| {
            scopes
                .borrow()
                .iter()
                .rev()
                .filter_map(Weak::upgrade)
                .find(|scope| !scope.closed.get())
        })
        .ok()
        .flatten()
}
fn registry(id: usize) -> Option<Rc<Registry>> {
    SCOPES
        .try_with(|scopes| {
            scopes
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .find(|scope| scope.id == id && !scope.closed.get())
        })
        .ok()
        .flatten()
}

/// The identity of one [`RequestScope`], unique in the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ScopeId(usize);

/// How a [`RequestScope`] closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeEnd {
    /// No panic closed it: it closed while its thread did not unwind, and
    /// not after a runner of [`RequestRuntime`] returned a panic.
    Returned,
    /// A panic closed it: it closed while its thread unwound, or after the
    /// runner of [`RequestRuntime`] returned the panic of its thread.
    Unwound,
}

/// State that ends together with the scope it was bound to.
pub(crate) trait ScopeBound: Send + Sync {
    /// Runs once on the scope's thread while the scope closes, before the
    /// scope releases its native requests; `end` says how it closed.
    fn scope_closed(&self, scope: ScopeId, end: ScopeEnd);
}

/// The scope that owns the static work started on this thread: the earliest
/// opened scope of this thread that is still open.
pub(crate) fn executor_scope() -> Result<ScopeId, RequestAccessError> {
    SCOPES
        .try_with(|scopes| {
            scopes
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .find(|scope| !scope.closed.get())
                .map(|scope| ScopeId(scope.id))
        })
        .ok()
        .flatten()
        .ok_or(RequestAccessError::MissingScope)
}

/// Has `bound` told when `scope` closes. Binding one value to a scope again
/// has no further effect.
///
/// The scope holds `bound` weakly: a value that is gone when the scope
/// closes is not told. Bind a value that lives as long as anything it has
/// to end when the scope closes.
///
/// # Errors
///
/// [`RequestAccessError::Closed`] when `scope` is not open on this thread.
pub(crate) fn bind_to_scope(
    scope: ScopeId,
    bound: SyncWeak<dyn ScopeBound>,
) -> Result<(), RequestAccessError> {
    let registry = registry(scope.0).ok_or(RequestAccessError::Closed)?;
    let mut values = registry.bound.borrow_mut();
    if !values.iter().any(|value| value.ptr_eq(&bound)) {
        values.push(bound);
    }
    Ok(())
}

// Native destructors run after all our borrows have ended, under the panic
// policy that `crate::owner::finish_all` documents.
fn drop_entries(entries: impl IntoIterator<Item = Entry>) {
    crate::owner::finish_all(entries.into_iter().map(|entry| move || drop(entry)));
}

/// Registers the request for an adapter handler, or returns
/// [`Refusal::MissingScope`](crate::entry::Refusal::MissingScope), whose
/// handler answers with it in place of a panic, when no [`RequestScope`] is
/// active on this worker. The cause is reported once per process.
pub(crate) fn scoped_request(req: &HttpRequest) -> Result<Request, crate::entry::Refusal> {
    Request::try_new(req).map_err(|error| {
        report_missing_scope(&error);
        crate::entry::Refusal::MissingScope
    })
}

/// Reports the runtime misconfiguration behind a [`RequestAccessError`] once
/// per process, through [`ReportOnce`](crate::diag::ReportOnce).
///
/// Handlers and static generation share the one report, and whichever meets
/// the misconfiguration first makes it, so its text names the outcome of both.
pub(crate) fn report_missing_scope(error: &RequestAccessError) {
    static REPORT: crate::diag::ReportOnce = crate::diag::ReportOnce::new();
    REPORT.report(crate::diag::Level::Error, || {
        format!(
            "leptos_ntex cannot serve requests: {error}. Build the ntex System with \
             `RequestRuntime::new(DefaultRuntime)` (see the README quick start) or open a \
             `RequestScope` around manual embedding; requests that need one are answered \
             with 500, and static paths are not generated without one"
        )
    });
}

/// Startup diagnostic for handler registration, which ntex performs on the
/// same worker threads that later serve requests: a missing scope here means
/// every request would fail, so say so before the first one arrives.
pub(crate) fn check_registration_scope() {
    if current_registry().is_none() {
        report_missing_scope(&RequestAccessError::MissingScope);
    }
}

/// Owns native requests for one explicitly bounded origin-thread lifetime.
///
/// A scope is thread-wide, not task-local. Keep a manual guard around an entire
/// execution boundary (such as `run_local`), not an individual request future
/// that can yield while other tasks use the same thread.
///
/// Create this guard outside the work that may retain Request handles, and
/// destroy it on that thread before thread-local teardown. Nested scopes select
/// the most recently created live scope; closing a parent first is supported.
/// Closing releases this scope's native handles even if transferable Request
/// handles remain elsewhere. An executing callback or application-owned native
/// clone can keep its own handle alive longer.
///
/// A static generation started on this thread belongs not to the most
/// recently created live scope but to the earliest opened scope of the thread
/// that is still open, and ends when that scope closes, even while it renders;
/// closing a scope opened after it does not end it. The request in the context
/// of its renders is registered in that scope too, so closing a scope opened
/// after it does not close that request either. Keep that scope open while
/// the generations started under it should run, and close it when the
/// executor that runs them stops.
///
/// Origin-thread final token drops retire immediately. In a manual scope,
/// foreign-thread retirements are reclaimed by [`Self::collect`] or scope Drop.
/// [`RequestRuntime`] also collects them when the runtime's root future is polled.
/// Cleanup invokes native destructors outside this crate's locks/borrows; it
/// does not change reentrancy restrictions inside ntex or user extensions.
/// [`Self::collect`] and the Drop of the scope complete the cleanup batch
/// before resuming its first destructor panic, and suppress a second
/// destructor panic during an existing unwind. When [`RequestRuntime`]
/// collects them in its root future, a destructor panic does not leave that
/// root future.
///
/// ```compile_fail
/// # use leptos_ntex_unofficial::RequestScope;
/// fn requires_send<T: Send>() {}
/// requires_send::<RequestScope>();
/// ```
#[must_use = "keep the scope alive while its Request handles need native access"]
pub struct RequestScope {
    registry: Rc<Registry>,
}
impl RequestScope {
    /// Opens a local scope, making it current until it is closed.
    pub fn new() -> Self {
        let mut current = NEXT_SCOPE.load(Ordering::Relaxed);
        let id = loop {
            let next = current
                .checked_add(1)
                .expect("request scope identifiers exhausted");
            match NEXT_SCOPE.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(id) => break id,
                Err(actual) => current = actual,
            }
        };
        let registry = Rc::new(Registry {
            id,
            next: Cell::new(0),
            closed: Cell::new(false),
            entries: RefCell::new(HashMap::new()),
            wake: Arc::new(RetirementWake {
                waker: AtomicWaker::new(),
                dirty: AtomicBool::new(false),
            }),
            bound: RefCell::new(Vec::new()),
            unwound: Cell::new(false),
        });
        SCOPES.with(|scopes| {
            let mut scopes = scopes.borrow_mut();
            scopes.retain(|scope| scope.strong_count() != 0);
            scopes.push(Rc::downgrade(&registry));
        });
        Self { registry }
    }

    /// Reclaims entries whose final Request token was dropped on another thread.
    /// Returns the number of registry entries removed. Native clones owned by
    /// callers or callbacks may delay destruction of the underlying graph.
    pub fn collect(&self) -> usize {
        self.registry.collect()
    }
}
#[cfg(test)]
impl RequestScope {
    /// The identity of this scope.
    pub(crate) fn id(&self) -> ScopeId {
        ScopeId(self.registry.id)
    }
}
impl Default for RequestScope {
    fn default() -> Self {
        Self::new()
    }
}
impl fmt::Debug for RequestScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestScope")
            .field("id", &self.registry.id)
            .finish_non_exhaustive()
    }
}
impl Drop for RequestScope {
    fn drop(&mut self) {
        self.registry.closed.set(true);
        let _ = SCOPES.try_with(|scopes| {
            scopes
                .borrow_mut()
                .retain(|scope| scope.as_ptr() != Rc::as_ptr(&self.registry))
        });
        self.registry.wake.waker.take();
        // What was bound to the scope ends first, then the native requests,
        // in one batch under the panic policy of `crate::owner::finish_all`.
        // Both lists leave their cells before the batch runs.
        let scope = ScopeId(self.registry.id);
        let end = if self.registry.unwound.get() || std::thread::panicking() {
            ScopeEnd::Unwound
        } else {
            ScopeEnd::Returned
        };
        let bound = std::mem::take(&mut *self.registry.bound.borrow_mut());
        let entries = std::mem::take(&mut *self.registry.entries.borrow_mut());
        crate::owner::finish_all(
            bound
                .into_iter()
                .map(|bound| {
                    Box::new(move || {
                        if let Some(bound) = bound.upgrade() {
                            bound.scope_closed(scope, end);
                        }
                    }) as Box<dyn FnOnce()>
                })
                .chain(
                    entries
                        .into_values()
                        .map(|entry| Box::new(move || drop(entry)) as Box<dyn FnOnce()>),
                ),
        );
    }
}

/// Adds an outer [`RequestScope`] to an existing ntex runtime backend.
///
/// Pass this Runner to `ntex::rt::System::build().build(...)`. ntex uses the
/// configured Runner on the main runtime and on newly created arbiters/workers.
/// Wrapping `ntex::rt::DefaultRuntime` preserves its selected Neon/Tokio backend;
/// this wrapper does not install or replace the Leptos executor.
///
/// The scope closes after the inner Runner returns or unwinds, before normal
/// thread-local teardown. This guarantees origin-thread cleanup, not an active
/// inner runtime during arbitrary native destructors. `SystemRunner::run_local`
/// bypasses its Runner: use a manual RequestScope around that execution instead.
#[derive(Clone, Copy, Debug)]
pub struct RequestRuntime<R> {
    inner: R,
}
impl<R> RequestRuntime<R> {
    /// Wraps an existing Runner without changing its backend.
    pub const fn new(inner: R) -> Self {
        Self { inner }
    }
}
impl<R: ntex::rt::Runner> ntex::rt::Runner for RequestRuntime<R> {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let scope = RequestScope::new();
        let outcome = self.inner.block_on(Box::pin(CollectingFuture {
            future,
            registry: Rc::downgrade(&scope.registry),
        }));
        scope.registry.unwound.set(outcome.is_err());
        outcome
    }
}

struct CollectingFuture {
    future: ntex::rt::BlockFuture,
    registry: Weak<Registry>,
}
impl Future for CollectingFuture {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(registry) = self.registry.upgrade() {
            // Register before inspecting retirement. A drop after collection
            // wakes this root; Ready instead closes the outer scope immediately.
            registry.wake.waker.register(cx.waker());
            if registry.wake.dirty.swap(false, Ordering::AcqRel) {
                // A panic of a native destructor is reported here and does
                // not reach the runtime.
                crate::owner::contained([|| {
                    registry.collect();
                }]);
            }
        }
        self.future.as_mut().poll(cx)
    }
}

#[cfg(test)]
#[path = "request/scope_specs.rs"]
mod scope_specs;
