//! Managed, thread-affine access to ntex requests stored in Leptos context.

use futures::task::AtomicWaker;
use ntex::web::HttpRequest;
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map},
    fmt,
    future::Future,
    marker::PhantomData,
    pin::Pin,
    rc::{Rc, Weak},
    sync::{
        Arc, Weak as SyncWeak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    thread::{self, ThreadId},
};

thread_local! {
    // Weak entries never own native requests during TLS destruction.
    static SCOPES: RefCell<Vec<Weak<Registry>>> = const { RefCell::new(Vec::new()) };
}
/// The identity of the next scope: 64 bits wide on every target, as the keys
/// of lives in [`crate::owner`] are.
static NEXT_SCOPE: AtomicU64 = AtomicU64::new(1);

/// A value of a request scope cannot be created or accessed here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestAccessError {
    /// No live [`RequestScope`] exists on this thread.
    MissingScope,
    /// Native access was attempted away from the origin thread of the value.
    WrongThread,
    /// The scope of the value has closed.
    Closed,
    /// The value is borrowed by a callback that has not returned.
    InUse,
}

impl fmt::Display for RequestAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingScope => "no active RequestScope on this thread",
            Self::WrongThread => "request access requires its origin thread",
            Self::Closed => "request scope is closed",
            Self::InUse => "the value is in use",
        })
    }
}
impl std::error::Error for RequestAccessError {}

/// A transferable handle to a value that the request scope of its origin
/// thread owns.
pub(crate) struct Affine<T: 'static> {
    token: Arc<Token>,
    value: PhantomData<fn() -> T>,
}

impl<T: 'static> Affine<T> {
    /// Registers `value` in `scope`, or in the current scope when `scope` is
    /// `None`; with the handle, the [`ScopeOfLives`] of that scope.
    ///
    /// # Errors
    ///
    /// `Closed` for a `scope` that is not open here, and `MissingScope` for
    /// `None` without an open scope.
    pub(crate) fn try_new_in(
        scope: Option<ScopeId>,
        value: T,
    ) -> Result<(Self, ScopeOfLives), RequestAccessError> {
        let registry = match scope {
            Some(scope) => registry(scope).ok_or(RequestAccessError::Closed)?,
            None => current_registry().ok_or(RequestAccessError::MissingScope)?,
        };
        let mut entries = registry.entries.borrow_mut();
        let mut id = registry.next.get();
        let slot = loop {
            match entries.entry(id) {
                hash_map::Entry::Vacant(slot) => break slot,
                hash_map::Entry::Occupied(_) => id = id.wrapping_add(1),
            }
        };
        registry.next.set(id.wrapping_add(1));
        let token = Arc::new(Token {
            scope: registry.id,
            id,
            origin: thread::current().id(),
            wake: registry.wake.clone(),
        });
        slot.insert(Entry {
            value: Rc::new(RefCell::new(value)),
            token: Arc::downgrade(&token),
        });
        drop(entries);
        let handle = Self {
            token,
            value: PhantomData,
        };
        Ok((handle, ScopeOfLives::of(&registry)))
    }

    /// Registers `value` in the current scope after [`ensure_scope`].
    pub(crate) fn try_new(value: T) -> Result<Self, RequestAccessError> {
        ensure_scope();
        Self::try_new_in(None, value).map(|(handle, _)| handle)
    }

    /// The value of this handle.
    fn entry(&self) -> Result<Rc<RefCell<T>>, RequestAccessError> {
        if self.token.origin != thread::current().id() {
            return Err(RequestAccessError::WrongThread);
        }
        let registry = registry(self.token.scope).ok_or(RequestAccessError::Closed)?;
        let value = registry
            .entries
            .borrow()
            .get(&self.token.id)
            .map(|entry| entry.value.clone())
            .ok_or(RequestAccessError::Closed)?;
        // The entry of this token holds a `RefCell<T>`; a failure would
        // report `Closed` rather than panic.
        value
            .downcast::<RefCell<T>>()
            .map_err(|_| RequestAccessError::Closed)
    }

    /// Reads the value on its origin thread.
    pub(crate) fn with<R>(&self, work: impl FnOnce(&T) -> R) -> Result<R, RequestAccessError> {
        let value = self.entry()?;
        let borrowed = value.try_borrow().map_err(|_| RequestAccessError::InUse)?;
        let result = work(&borrowed);
        drop(borrowed);
        Ok(result)
    }

    /// Changes the value on its origin thread.
    pub(crate) fn with_mut<R>(
        &self,
        work: impl FnOnce(&mut T) -> R,
    ) -> Result<R, RequestAccessError> {
        let value = self.entry()?;
        let mut borrowed = value
            .try_borrow_mut()
            .map_err(|_| RequestAccessError::InUse)?;
        let result = work(&mut borrowed);
        drop(borrowed);
        Ok(result)
    }

    /// [`Self::with_mut`] for a poll: an access error is a ready result.
    pub(crate) fn poll_mut<R>(
        &self,
        work: impl FnOnce(&mut T) -> Poll<R>,
    ) -> Poll<Result<R, RequestAccessError>> {
        match self.with_mut(work) {
            Ok(Poll::Ready(result)) => Poll::Ready(Ok(result)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// Registers `value` in the scope of this handle, on its origin thread.
    pub(crate) fn try_beside<U: 'static>(&self, value: U) -> Result<Affine<U>, RequestAccessError> {
        self.entry()?;
        Affine::try_new_in(Some(self.token.scope), value).map(|(handle, _)| handle)
    }

    /// Removes the entry of this handle and returns its value.
    pub(crate) fn try_take(self) -> Result<T, RequestAccessError> {
        let value = self.entry()?;
        // On the origin thread, the drop of the token removes the entry.
        drop(self);
        // Only a borrow through the handle holds the value too; a failure
        // would report `InUse` rather than panic.
        Rc::try_unwrap(value)
            .map(RefCell::into_inner)
            .map_err(|_| RequestAccessError::InUse)
    }
}

/// A transferable handle to an ntex request owned by a local [`RequestScope`].
///
/// Cloning or dropping this handle is safe on any thread. Native access through
/// [`Self::with`] and [`Self::try_into_inner`] requires the origin thread and a
/// live scope. Closing the scope invalidates handles that remain elsewhere.
/// No native request is stored in the transferable handle.
///
/// Unlike a `Deref` implementation, the callback confines borrowed data to one
/// synchronous operation. When data must outlive it, return an owned value or
/// one that borrows only the caller's data:
///
/// ```no_run
/// # use leptos_ntex_unofficial::Request;
/// fn owned(request: &Request) -> String {
///     request.with(|native| native.path().to_owned()).unwrap()
/// }
///
/// fn prefixed<'p>(request: &Request, prefix: &'p str) -> Option<&'p str> {
///     request
///         .with(|native| native.path().starts_with(prefix).then_some(prefix))
///         .unwrap()
/// }
/// ```
///
/// A borrow of the native request does not leave the callback:
///
/// ```compile_fail
/// # use leptos_ntex_unofficial::Request;
/// fn escaped(request: &Request) -> &str {
///     request.with(|native| native.path()).unwrap()
/// }
/// ```
///
/// The callback can store an owned value in a variable of the caller:
///
/// ```no_run
/// # use leptos_ntex_unofficial::Request;
/// fn noted(request: &Request) -> Option<String> {
///     let mut kept = None;
///     request.with(|native| kept = Some(native.path().to_owned())).unwrap();
///     kept
/// }
/// ```
///
/// but not a borrow of the native request:
///
/// ```compile_fail
/// # use leptos_ntex_unofficial::Request;
/// fn captured(request: &Request) -> Option<&str> {
///     let mut kept = None;
///     request.with(|native| kept = Some(native.path())).unwrap();
///     kept
/// }
/// ```
///
/// The callback may return an owned `HttpRequest::clone()`. That native handle
/// belongs to the application: it remains thread-affine and can keep its graph
/// alive after this scope closes. The same applies to [`Self::into_inner`].
#[derive(Clone)]
pub struct Request(Arc<Affine<HttpRequest>>);

impl Request {
    /// Registers a clone of a native request in the current local scope.
    ///
    /// # Panics
    /// Panics if this thread has no active [`RequestScope`]. Use
    /// [`Self::try_new`] when absence of a scope is an expected outcome.
    #[allow(
        clippy::disallowed_methods,
        reason = "one constructor of Request delegates to another"
    )]
    pub fn new(req: &HttpRequest) -> Self {
        Self::try_new(req).expect("Request::new requires an active RequestScope")
    }

    /// Registers a clone of a native request in the current local scope.
    ///
    /// # Errors
    ///
    /// [`RequestAccessError::MissingScope`] when no [`RequestScope`] is open
    /// on this thread.
    #[allow(
        clippy::disallowed_methods,
        reason = "one constructor of Request delegates to another"
    )]
    pub fn try_new(req: &HttpRequest) -> Result<Self, RequestAccessError> {
        Self::try_new_in(None, req).map(|(request, _)| request)
    }

    /// Registers a clone of a native request as [`Affine::try_new_in`] does.
    pub(crate) fn try_new_in(
        scope: Option<ScopeId>,
        req: &HttpRequest,
    ) -> Result<(Self, ScopeOfLives), RequestAccessError> {
        Affine::try_new_in(scope, req.clone())
            .map(|(handle, scope)| (Self(Arc::new(handle)), scope))
    }

    /// Registers what `make` builds from the native request in the scope of
    /// this request.
    pub(crate) fn beside<U: 'static>(
        &self,
        make: impl FnOnce(&HttpRequest) -> U,
    ) -> Result<Affine<U>, RequestAccessError> {
        let value = self.0.with(make)?;
        self.0.try_beside(value)
    }

    /// Reads the native request synchronously on its origin thread.
    ///
    /// No registry borrow is held while the callback runs. Nested reads are
    /// allowed. If it closes the scope, this invocation pins its native handle
    /// until the callback returns or unwinds.
    ///
    /// # Errors
    ///
    /// [`RequestAccessError::WrongThread`] away from the origin thread,
    /// whether the scope is open or has closed, and
    /// [`RequestAccessError::Closed`] on the origin thread after the scope
    /// has closed.
    pub fn with<R>(
        &self,
        work: impl for<'a> FnOnce(&'a HttpRequest) -> R,
    ) -> Result<R, RequestAccessError> {
        self.0.with(work)
    }

    /// Consumes this handle and returns an owned native clone.
    /// Other Request clones keep their own access until the scope closes.
    /// The returned native request must be used and destroyed on its origin.
    ///
    /// # Errors
    ///
    /// Those of [`Self::with`].
    pub fn try_into_inner(self) -> Result<HttpRequest, RequestAccessError> {
        self.with(HttpRequest::clone)
    }

    /// Consumes this handle and returns an owned native clone.
    ///
    /// # Panics
    ///
    /// Where [`Self::try_into_inner`] returns an error.
    pub fn into_inner(self) -> HttpRequest {
        self.try_into_inner()
            .expect("Request::into_inner requires its live origin scope")
    }
}

#[cfg(test)]
impl Request {
    /// The scope this request is registered in.
    pub(crate) fn scope(&self) -> ScopeId {
        self.0.token.scope
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("scope", &self.0.token.scope.0)
            .field("origin", &self.0.token.origin)
            .finish_non_exhaustive()
    }
}

struct Token {
    scope: ScopeId,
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
    value: Rc<dyn Any>,
    token: SyncWeak<Token>,
}
struct Registry {
    id: ScopeId,
    /// The key from which [`Affine::try_new_in`] searches the key of the
    /// next entry.
    next: Cell<usize>,
    entries: RefCell<HashMap<usize, Entry>>,
    wake: Arc<RetirementWake>,
    /// What [`bind_to_scope`] bound to this scope.
    bound: RefCell<Vec<SyncWeak<dyn ScopeBound>>>,
    /// The runner of this scope returned the panic of its thread.
    unwound: Cell<bool>,
    /// The teardown with which this scope closed, as [`ScopeOfLives`] says.
    teardown: Rc<Cell<Option<Teardown>>>,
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

/// The most recently opened scope of this thread that is still open.
fn current_registry() -> Option<Rc<Registry>> {
    SCOPES
        .try_with(|scopes| scopes.borrow().iter().rev().find_map(Weak::upgrade))
        .ok()
        .flatten()
}
fn registry(id: ScopeId) -> Option<Rc<Registry>> {
    SCOPES
        .try_with(|scopes| {
            scopes
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .find(|scope| scope.id == id)
        })
        .ok()
        .flatten()
}

/// The identity of one [`RequestScope`], unique in the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ScopeId(u64);

/// A request scope as a life of the adapter that belongs to it holds it:
/// its identity, and the [`Teardown`] with which it closed, which
/// [`crate::owner::end_lives`] records when it closes. The scope and each
/// such life share that teardown, so a life reads it without a
/// thread-local value of its thread.
#[derive(Clone)]
pub(crate) struct ScopeOfLives {
    id: ScopeId,
    teardown: Rc<Cell<Option<Teardown>>>,
}

impl ScopeOfLives {
    fn of(registry: &Registry) -> Self {
        Self {
            id: registry.id,
            teardown: registry.teardown.clone(),
        }
    }

    /// The identity of the scope.
    pub(crate) fn id(&self) -> ScopeId {
        self.id
    }

    /// The teardown with which the scope closed; `None` until
    /// [`ScopeOfLives::record`].
    pub(crate) fn teardown(&self) -> Option<Teardown> {
        self.teardown.get()
    }

    /// Records `teardown` as the one with which the scope closed.
    pub(crate) fn record(&self, teardown: Teardown) {
        self.teardown.set(Some(teardown));
    }
}

/// How a request scope closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeEnd {
    /// No panic closed it: a [`RequestScope`] dropped while its thread did
    /// not unwind, and not after a runner of [`RequestRuntime`] returned a
    /// panic; a scope of [`ensure_scope`] whose thread's runner returned
    /// without a panic.
    Returned,
    /// A panic closed it: a [`RequestScope`] dropped while its thread
    /// unwound, or after the runner of [`RequestRuntime`] returned the panic
    /// of its thread; a scope of [`ensure_scope`] whose thread's runner
    /// returned a panic or unwound, that was open when its thread
    /// destroyed its thread-local values, or that was open under another
    /// arbiter than the current one when ntex cleared the storage of its
    /// thread, as [`close_left_scope`] says.
    Unwound,
}

/// What closing a request scope does with the values it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Teardown {
    /// Destroys them.
    Destroy,
    /// Leaves them undestroyed until the process exits: the values of the
    /// entries of the scope, what a value bound to it holds that
    /// [`ScopeBound::scope_closed`] leaves, and the root Owner of each life
    /// of the adapter that has not ended then and whose constructor was
    /// given the scope before it closed.
    /// [`crate::owner::end_lives`] ends none of those lives then, and when
    /// the last handle of such a life drops afterwards, its cleanup leaves
    /// its root Owner instead of cleaning it up, so the adapter runs none of
    /// the `on_cleanup` hooks of that Owner.
    Forget,
}

/// State that ends together with the scope it was bound to.
pub(crate) trait ScopeBound: Send + Sync {
    /// Runs once on the scope's thread while the scope closes, after the step
    /// of [`close`] that hands the lives of the scope to
    /// [`crate::owner::end_lives`] and before the scope releases its native
    /// requests, as [`close`] says; `end` says how it closed, and `teardown`
    /// what the scope does with the values it holds.
    fn scope_closed(&self, scope: ScopeId, end: ScopeEnd, teardown: Teardown);
}

/// The scope that owns the static work started on this thread: the earliest
/// opened scope of this thread that is still open, after [`ensure_scope`].
///
/// # Errors
///
/// [`RequestAccessError::MissingScope`] when no scope is open on this thread
/// after [`ensure_scope`].
pub(crate) fn executor_scope() -> Result<ScopeId, RequestAccessError> {
    ensure_scope();
    SCOPES
        .try_with(|scopes| {
            scopes
                .borrow()
                .iter()
                .find_map(Weak::upgrade)
                .map(|scope| scope.id)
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
    let registry = registry(scope).ok_or(RequestAccessError::Closed)?;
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

/// The message of the panic of [`registration_scope`].
const REGISTRATION_WITHOUT_SCOPE: &str = "leptos_ntex: a route that runs the application was \
     registered on a thread without a running ntex System and without a `RequestScope`; \
     register it inside an ntex System, where the adapter opens the request scope itself, or \
     open a `RequestScope` on this thread before registering it and keep it open while the \
     route serves requests";

/// Opens the request scope of this thread for the registration of a route
/// of the adapter that runs application code, as [`ensure_scope`] does.
///
/// # Panics
///
/// When no scope is open on this thread after [`ensure_scope`]: the thread
/// has no running ntex System and no [`RequestScope`] is open on it.
pub(crate) fn registration_scope() {
    if !ensure_scope() {
        panic!("{REGISTRATION_WITHOUT_SCOPE}");
    }
}

/// Opens a request scope on this thread when no scope is open on it and the
/// thread runs an ntex System, and returns whether a scope is open on this
/// thread afterwards.
///
/// A scope of this function that the arbiter of its thread did not close
/// closes when ntex clears the storage of the thread for the next System
/// there, as [`close_left_scope`] says. The scope opens when
/// [`current_registry`] finds no open scope, the thread has a current ntex
/// System and an arbiter, and no scope of this function closed on this
/// thread under that System. Each call of this function that finds
/// such a scope as the current scope of its thread reclaims its retired
/// entries, as [`collect_lazy`] says. It closes in the `on_stop` callback of
/// the arbiter of the thread, as [`arbiter_stopped`] says, on a worker and
/// on the thread of the System alike; when the thread destroys its
/// thread-local values while the scope is open, because that arbiter had
/// already stopped when the scope opened, or never stops, it closes in the
/// destructor of [`LAZY`], as [`LazySlot`] says.
///
/// Each of these closes the scope as [`close`] says, with the panic policy
/// of [`crate::owner::contained`]. A [`RequestScope`] that is open on the
/// thread keeps this function from opening one; one opened after it takes
/// the requests of the thread, as the rustdoc of [`RequestScope`] says.
pub(crate) fn ensure_scope() -> bool {
    if let Some(current) = current_registry() {
        collect_lazy(&current);
        return true;
    }
    let Some(system) = current_system() else {
        return false;
    };
    let Some(arbiter) = current_arbiter() else {
        return false;
    };
    LAZY.try_with(|lazy| {
        if lazy.closed_in.get() == Some(system) {
            return false;
        }
        *lazy.open.borrow_mut() = Some(Lazy {
            registry: open(),
            system,
            arbiter: arbiter.id(),
        });
        ntex::rt::set_item(RunnerPending {
            _item: Rc::new(StorageItem),
        });
        let _ = arbiter.on_stop(arbiter_stopped);
        true
    })
    .unwrap_or(false)
}

/// The current ntex System of this thread. As the next System starts on a
/// thread, ntex-rt 4.12 destroys the one that unwound there, with the values
/// of its storage, while it holds the cell of the current System mutably
/// borrowed; this read then panics in a destructor of such a value. The
/// panic is caught here, so the panic hook still runs and a build with
/// `panic = "abort"` aborts. Only [`ensure_scope`] reads it, when no scope
/// is open.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place that reads the System of a thread"
)]
fn current_system() -> Option<ntex::rt::Id> {
    std::panic::catch_unwind(ntex::rt::System::try_current)
        .ok()
        .flatten()
        .map(|system| system.id())
}

/// The arbiter of this thread, read as [`current_system`] reads the System,
/// by [`ensure_scope`] when no scope is open and by [`close_left_scope`];
/// `None` where no arbiter runs, and once the thread destroyed it.
#[allow(
    clippy::disallowed_methods,
    reason = "the one place that reads the arbiter of a thread"
)]
fn current_arbiter() -> Option<ntex::rt::Arbiter> {
    std::panic::catch_unwind(ntex::rt::Arbiter::current).ok()
}

/// The open scope of [`ensure_scope`] on a thread.
struct Lazy {
    registry: Rc<Registry>,
    /// The System that was current when it opened.
    system: ntex::rt::Id,
    /// The arbiter on which [`arbiter_stopped`] is registered for it.
    arbiter: ntex::rt::Id,
}

/// The scope of [`ensure_scope`] on this thread, and the System under which
/// the last such scope of this thread closed.
struct LazySlot {
    open: RefCell<Option<Lazy>>,
    closed_in: Cell<Option<ntex::rt::Id>>,
}

impl LazySlot {
    /// Takes the open scope out of this slot, and records its System as the
    /// one under which a scope of [`ensure_scope`] closed on this thread.
    fn take(&self) -> Option<Lazy> {
        let lazy = self.open.borrow_mut().take()?;
        self.closed_in.set(Some(lazy.system));
        Some(lazy)
    }

    /// [`LazySlot::take`] when the open scope opened under another arbiter
    /// than `arbiter`.
    fn take_of_another(&self, arbiter: ntex::rt::Id) -> Option<Lazy> {
        let another = self
            .open
            .borrow()
            .as_ref()
            .is_some_and(|open| open.arbiter != arbiter);
        if another { self.take() } else { None }
    }
}

/// Closes the scope of [`ensure_scope`] on this thread when it opened under
/// another arbiter than the current one, as [`ScopeEnd::Unwound`] with
/// [`Teardown::Destroy`] and the panic policy of [`crate::owner::contained`],
/// since the arbiter of its System did not close it.
///
/// [`StorageItem`] calls it as ntex drops that item. While the thread
/// destroys the ntex storage, it returns before it reads the arbiter. When
/// ntex clears the storage as the next System starts on the thread, the
/// arbiter is that of the next System, which ntex-rt 4.12 records just before.
fn close_left_scope() {
    let open = LAZY
        .try_with(|lazy| lazy.open.borrow().is_some())
        .unwrap_or(false);
    if !open || !storage_alive() {
        return;
    }
    let Some(arbiter) = current_arbiter() else {
        return;
    };
    if let Some(left) = LAZY
        .try_with(|lazy| lazy.take_of_another(arbiter.id()))
        .ok()
        .flatten()
    {
        crate::owner::contained(close(&left.registry, ScopeEnd::Unwound, Teardown::Destroy));
    }
}

impl Drop for LazySlot {
    /// Closes a scope still open while the thread destroys its thread-local
    /// values, as [`ScopeEnd::Unwound`] with [`Teardown::Forget`]: the
    /// thread-local values of ntex, Leptos and the adapter that the
    /// destructors of the values of the scope would reach may be gone then.
    fn drop(&mut self) {
        if let Some(lazy) = self.open.get_mut().take() {
            crate::owner::contained(close(&lazy.registry, ScopeEnd::Unwound, Teardown::Forget));
        }
    }
}

thread_local! {
    static LAZY: LazySlot = const {
        LazySlot {
            open: RefCell::new(None),
            closed_in: Cell::new(None),
        }
    };
}

/// Whether the ntex storage of this thread is not destroyed yet.
fn storage_alive() -> bool {
    #[derive(Clone)]
    struct Probe;
    ntex::rt::set_item(Probe);
    ntex::rt::get_item::<Probe>().is_some()
}

/// The item of the ntex storage of a thread that says its runner has not
/// returned without a panic: ntex-rt 4.12 removes the items of that storage
/// after the runner returned without a panic and before the `on_stop`
/// callbacks of the arbiter of the thread, and keeps them when the runner
/// returned a panic or unwound. `ntex::rt::get_item` hands out clones, so
/// [`StorageItem`] drops only when the storage drops this item.
#[derive(Clone)]
struct RunnerPending {
    _item: Rc<StorageItem>,
}

/// What [`RunnerPending`] holds; its destructor calls [`close_left_scope`].
struct StorageItem;

impl Drop for StorageItem {
    fn drop(&mut self) {
        close_left_scope();
    }
}

/// The `on_stop` callback of the arbiter of a thread with a scope of
/// [`ensure_scope`]: closes it with [`Teardown::Destroy`], as
/// [`ScopeEnd::Unwound`] while the ntex storage of the thread holds
/// [`RunnerPending`] and as [`ScopeEnd::Returned`] otherwise.
fn arbiter_stopped() {
    let Some(lazy) = LAZY.try_with(LazySlot::take).ok().flatten() else {
        return;
    };
    let end = if ntex::rt::get_item::<RunnerPending>().is_some() {
        ScopeEnd::Unwound
    } else {
        ScopeEnd::Returned
    };
    crate::owner::contained(close(&lazy.registry, end, Teardown::Destroy));
}

/// Reclaims the entries of `registry` whose final handle was dropped on
/// another thread since the last collection, as the root future
/// of [`RequestRuntime`] does, when `registry` is the open scope of
/// [`ensure_scope`] on this thread; a panic of a native destructor is
/// reported as [`crate::owner::contained`] says.
fn collect_lazy(registry: &Rc<Registry>) {
    let lazy = LAZY
        .try_with(|lazy| {
            lazy.open
                .borrow()
                .as_ref()
                .is_some_and(|open| Rc::ptr_eq(&open.registry, registry))
        })
        .unwrap_or(false);
    if lazy && registry.wake.dirty.swap(false, Ordering::AcqRel) {
        crate::owner::contained([|| {
            registry.collect();
        }]);
    }
}

/// Closes the scope of `registry` as `end` says, and returns the steps that
/// do it, for the panic policy of the caller to run.
///
/// The first step hands the lives of the adapter that belong to the scope
/// to [`crate::owner::end_lives`] with `teardown`, while the scope is still
/// open. Taking the next step removes the scope from the scopes of this
/// thread; the steps after it tell each value bound
/// to the scope with `end` and `teardown`, in the order of binding, and with
/// [`Teardown::Destroy`] one further step for each of its entries destroys
/// its value, while with [`Teardown::Forget`] they are left. Both lists
/// leave their cells before those steps run. Each caller runs the steps
/// with [`crate::owner::finish_all`] or [`crate::owner::contained`], with
/// either teardown, so under the gate of the route walks that their rustdoc
/// names.
fn close(
    registry: &Rc<Registry>,
    end: ScopeEnd,
    teardown: Teardown,
) -> impl Iterator<Item = Box<dyn FnOnce()>> + '_ {
    let scope = ScopeOfLives::of(registry);
    let lives = Box::new(move || crate::owner::end_lives(scope, teardown)) as Box<dyn FnOnce()>;
    std::iter::once(lives)
        .chain(std::iter::once(()).flat_map(move |()| closed(registry, end, teardown)))
}

/// Removes the scope of `registry` from the scopes of this thread and
/// returns the steps of [`close`] that follow the end of its lives.
fn closed(registry: &Rc<Registry>, end: ScopeEnd, teardown: Teardown) -> Vec<Box<dyn FnOnce()>> {
    let _ = SCOPES.try_with(|scopes| {
        scopes
            .borrow_mut()
            .retain(|scope| scope.as_ptr() != Rc::as_ptr(registry))
    });
    registry.wake.waker.take();
    let scope = registry.id;
    let bound = std::mem::take(&mut *registry.bound.borrow_mut());
    let entries = std::mem::take(&mut *registry.entries.borrow_mut());
    let mut steps: Vec<Box<dyn FnOnce()>> = bound
        .into_iter()
        .map(|bound| {
            Box::new(move || {
                if let Some(bound) = bound.upgrade() {
                    bound.scope_closed(scope, end, teardown);
                }
            }) as Box<dyn FnOnce()>
        })
        .collect();
    match teardown {
        Teardown::Destroy => steps.extend(
            entries
                .into_values()
                .map(|entry| Box::new(move || drop(entry)) as Box<dyn FnOnce()>),
        ),
        Teardown::Forget => std::mem::forget(entries),
    }
    steps
}

/// Owns native requests for one explicitly bounded origin-thread lifetime.
///
/// # The reactive scopes that a scope ends
///
/// The reactive scopes of a request that the documentation of
/// [`NtexExecutor`] lists belong to the scope in which the request is
/// registered. The reactive scope of the render of a page of a static route,
/// and the scope of each regeneration function of that page that
/// [`NtexExecutor`] defines, belong to the scope that owns the static
/// generation of that render. The scope that the adapter opens on a thread
/// that ends with that scope open ends none of them, as the next section
/// says. Any other scope, when it closes, first ends each such reactive scope that
/// belongs to it and that a value still holds, while the requests
/// registered in the scope can still be read: it cleans up the reactive
/// Owner of that reactive scope then. While it ends them, a task that
/// [`NtexExecutor`] or the `Server::spawn` of [`NtexServerFnBackend`] is
/// given is destroyed without being run, and `Server::spawn` returns an
/// error. Then it closes its requests.
///
/// The rest of this section is about a scope closed in the root future of a
/// System: a scope that the application opens in the future that
/// `block_on` of an ntex `System` runs on its thread, and drops in that
/// future without a panic of that future. When a scope closed in the root
/// future of a System ends the reactive scope of a page that
/// [`handle_response_inner`] renders while the page waits for the stream
/// that its stream builder gives, before its response exists, the page
/// answers `500` with an empty body. The documentation of
/// [`handle_response_inner`] says what the future that it returns does with
/// the body of the request, and
/// [the guide on the runtime](crate::guide::runtime) how a
/// request is answered when that body panics while that future reads or
/// drops it. When a scope closed in the root future of a System ends the
/// reactive scope of the page while the body of the response of the page
/// waits for its next chunk, that body ends with an error at its next poll.
/// [`NtexServerFnBackend`] says what the close of a scope closed in the root
/// future of a System does to a task of its `Server::spawn` that keeps the
/// reactive scope of a request. When a scope closed in the root future of a
/// System closes while the regeneration streams of a page of a static
/// generation that it owns wait, it cleans up the reactive Owner of the
/// render of that page first, and drops those streams after that.
///
/// [`NtexExecutor`]: crate::NtexExecutor
/// [`NtexServerFnBackend`]: crate::NtexServerFnBackend
/// [`NtexRequest`]: crate::NtexRequest
/// [`NtexServerResponse`]: crate::NtexServerResponse
///
/// # The scope that the adapter opens
///
/// On a thread of a running ntex System where no scope is open, the adapter
/// opens one itself: when a route of the adapter that runs the application
/// is registered there, when such a route or [`handle_response_inner`]
/// answers a request there, when static generation starts its work there,
/// and when an [`NtexRequest`] or an [`NtexServerResponse`] is created there.
/// It closes when the arbiter of the thread stops, on a worker and on the
/// thread of the System alike: after the runner of the thread returned,
/// returned a panic or unwound, and on the thread of the System before its
/// `block_on` or `run` returns or unwinds. Under the Neon runtime of ntex 4,
/// a panic of a task that the application started with `ntex::rt::spawn`
/// leaves the runtime, and the runner `DefaultRuntime` returns it; under
/// Tokio it stays in the task, and the thread runs on. It ends the reactive
/// scopes that belong to it, as the previous section says, and destroys its
/// native requests and what its static generations hold of the application;
/// a panic of such a destructor is reported and does not leave the close.
/// A scope that the adapter opened under one System and that is still open
/// when a later System starts on the same thread, such as one opened after
/// the `block_on` of the first System unwound, closes the same way when the
/// later System starts.
/// A scope that the adapter opens and that is still open when its thread
/// ends, such as one opened on the thread of a System after its `block_on`
/// unwound, closes then and ends none of the reactive scopes that belong to
/// it. The reactive scopes of it that a value still holds when it closes,
/// the native requests of the scope and what its static generations hold of
/// the application, their tasks and callbacks, are not destroyed but left
/// until the process exits: the reactive Owner of such a reactive scope is
/// not cleaned up when the last value that holds it drops afterwards.
/// A scope opened by hand before that, or the scope of [`RequestRuntime`],
/// takes its place. In a scope that the adapter opened, the entries whose
/// final handle was dropped on another thread are reclaimed when the adapter
/// next opens or finds the scope of that thread: when it registers a route,
/// answers a request, starts static generation or creates an [`NtexRequest`]
/// or an [`NtexServerResponse`] there.
///
/// On a thread without a running ntex System the adapter opens none. There,
/// unless a `RequestScope` is open, registering a route of the adapter that
/// runs the application panics, and static generation publishes nothing; the
/// rustdoc of
/// [`StaticRouteGenerator::try_generate`](crate::StaticRouteGenerator::try_generate)
/// says for which of its paths the missing scope is reported. When a route
/// of the adapter that runs the application, such as one registered there
/// under a `RequestScope` that has closed since, or
/// [`handle_response_inner`] comes, in its answer to a request there, to
/// the step at which the adapter registers the request for the application,
/// or, for a static route, to the step at which it starts the generation of
/// a page, and no scope is open on the thread, it answers `500` with an
/// empty body, and the missing scope is reported at most once per process.
/// An answer that a route gives before that step does not depend on a scope.
///
/// [`handle_response_inner`]: crate::handle_response_inner
///
/// # Scopes opened by hand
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
/// foreign-thread retirements are reclaimed by [`Self::collect`] or scope
/// Drop, and by nothing else, on a thread of [`RequestRuntime`] too.
/// [`RequestRuntime`] collects those of its own scope alone: while its root
/// future is pending, that future is woken for them, and a poll of it
/// collects them.
/// Cleanup invokes native destructors outside this crate's locks/borrows; it
/// does not change reentrancy restrictions inside ntex or user extensions.
/// [`Self::collect`] and the Drop of the scope complete the cleanup batch
/// before resuming its first destructor panic, and suppress a second
/// destructor panic during an existing unwind. The drop of the last handle
/// of a value on its origin thread resumes a panic of the destructor that it
/// runs once the scope has released the value, and suppresses that panic
/// during an existing unwind. When [`RequestRuntime`]
/// collects those of its scope in its root future, a destructor panic does
/// not leave that root future.
///
/// A scope stays on the thread that opened it. Its type can be named where
/// nothing is required of it:
///
/// ```no_run
/// # use leptos_ntex_unofficial::RequestScope;
/// fn stays<T>() {}
/// stays::<RequestScope>();
/// ```
///
/// but not where `Send` is required:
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
        Self { registry: open() }
    }

    /// Reclaims entries whose final handle was dropped on another thread.
    /// Returns the number of registry entries removed. Native clones owned by
    /// callers or callbacks may delay destruction of the underlying graph.
    pub fn collect(&self) -> usize {
        self.registry.collect()
    }
}

/// Opens a scope on this thread, making it current until it is closed.
fn open() -> Rc<Registry> {
    let id = ScopeId(NEXT_SCOPE.fetch_add(1, Ordering::Relaxed));
    let registry = Rc::new(Registry {
        id,
        next: Cell::new(0),
        entries: RefCell::new(HashMap::new()),
        wake: Arc::new(RetirementWake {
            waker: AtomicWaker::new(),
            dirty: AtomicBool::new(false),
        }),
        bound: RefCell::new(Vec::new()),
        unwound: Cell::new(false),
        teardown: Rc::default(),
    });
    SCOPES.with(|scopes| {
        let mut scopes = scopes.borrow_mut();
        scopes.retain(|scope| scope.strong_count() != 0);
        scopes.push(Rc::downgrade(&registry));
    });
    registry
}
#[cfg(test)]
impl RequestScope {
    /// The identity of this scope.
    pub(crate) fn id(&self) -> ScopeId {
        self.registry.id
    }

    /// This scope as a life of the adapter that belongs to it holds it.
    pub(crate) fn lives(&self) -> ScopeOfLives {
        ScopeOfLives::of(&self.registry)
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
            .field("id", &self.registry.id.0)
            .finish_non_exhaustive()
    }
}
impl Drop for RequestScope {
    fn drop(&mut self) {
        // Closes this scope as `close` says, with `Teardown::Destroy`, under
        // the panic policy of `crate::owner::finish_all`.
        let end = if self.registry.unwound.get() || std::thread::panicking() {
            ScopeEnd::Unwound
        } else {
            ScopeEnd::Returned
        };
        crate::owner::finish_all(close(&self.registry, end, Teardown::Destroy));
    }
}

/// Adds an outer [`RequestScope`] to an existing ntex runtime backend.
///
/// The adapter does not need it: inside a running ntex System it opens the
/// request scope of a thread itself, as the rustdoc of [`RequestScope`]
/// says. On the threads that this Runner runs, its scope is open before the
/// adapter would open one, so the adapter opens none there.
///
/// Pass this Runner to `ntex::rt::System::build().build(...)`, or name
/// [`REQUEST_RUNTIME`], which is this Runner around `ntex::rt::DefaultRuntime`,
/// as the `rt` argument of `#[ntex::main]`. ntex uses the
/// configured Runner on the main runtime and on newly created arbiters/workers.
/// Wrapping `ntex::rt::DefaultRuntime` preserves its selected Neon/Tokio backend;
/// this wrapper does not install or replace the Leptos executor.
///
/// The scope closes after the inner Runner returns or unwinds, before normal
/// thread-local teardown, ends the reactive scopes that belong to it, as the
/// rustdoc of [`RequestScope`] says, and destroys its native requests and
/// what its static generations hold of the application. This guarantees
/// origin-thread cleanup, not an active inner runtime
/// during arbitrary native destructors. `SystemRunner::run_local` bypasses its
/// Runner.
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

/// [`RequestRuntime`] around `ntex::rt::DefaultRuntime`, as a constant.
///
/// The `rt` argument of `#[ntex::main]` takes a path, and
/// `RequestRuntime::new(ntex::rt::DefaultRuntime)` is a call. This constant is
/// that value under a path, so the attribute that names it as `rt` builds the
/// System of the function on that value, with the request scope that the
/// rustdoc of [`RequestRuntime`] gives: open on a thread of the System before
/// the first poll of what the runner runs there, where [`Request::try_new`]
/// returns `Ok` before a route is registered, and closed as that rustdoc says.
/// Under the attribute without the argument, the adapter opens and closes the
/// request scope of a thread as the rustdoc of [`RequestScope`] says.
///
/// ```
/// use leptos_ntex_unofficial::Request;
///
/// #[ntex::main(rt = leptos_ntex_unofficial::REQUEST_RUNTIME)]
/// async fn main() {
///     let request = ntex::web::test::TestRequest::default().to_http_request();
///     assert!(Request::try_new(&request).is_ok());
/// }
/// ```
pub const REQUEST_RUNTIME: RequestRuntime<ntex::rt::DefaultRuntime> =
    RequestRuntime::new(ntex::rt::DefaultRuntime);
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
