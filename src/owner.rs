//! Reactive cleanup tied to an integration lifetime rather than Owner handles.

use hydration_context::SharedContext;
use leptos::IntoView;
use leptos::reactive::graph::AnySubscriber;
use leptos::reactive::owner::Owner;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream, build_response};
use ntex::http::body::{Body, BodySize, MessageBody, ResponseBody};
use ntex::util::Bytes;
use ntex::web::HttpResponse;
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::BTreeMap,
    error::Error,
    future::Future,
    pin::Pin,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
};

/// The `stream_builder` of a render: it turns the view into a stream of HTML
/// chunks, as `build_response` of `leptos_integration_utils` takes it.
pub(crate) type StreamBuilder<IV> =
    fn(IV, BoxedFnOnce<PinnedStream<String>>, bool) -> PinnedFuture<PinnedStream<String>>;

/// Why a [`Life`] no longer runs application code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// Application code panicked inside the life.
    Panicked,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Panicked => f.write_str("application code panicked"),
        }
    }
}

impl Error for Stopped {}

/// The reactive scope of one unit of application work: the render of a page
/// or of the shell of the file fallback, the context of a file that the
/// fallback serves, the dispatch of a server function, the render of a
/// static page, a regeneration stream of a static page, or the calls of
/// `StaticRouteGenerator::try_generate` into the application outside the
/// render of a page.
///
/// Its root Owner is kept in a private field of this module. [`Life::over`]
/// takes it from its caller, and the other constructors create it. The
/// adapter runs application code under that Owner,
/// or under an Owner nested in it, through [`Life::enter`], [`Life::work`],
/// [`Life::hold`] and the body that [`Life::attach`] wraps, and its
/// `on_cleanup` hooks when the life ends. The life ends when its last handle
/// drops, on the thread that created it, since it is not `Send`; its cleanup
/// is `LifeInner::end`. A life made by [`Life::child`] holds a handle on its
/// parent, so the parent ends after it.
///
/// A panic in [`Life::enter`] or in a poll of an [`InLife`] stops the life,
/// and the panic continues to unwind from that call or poll. After that,
/// [`Life::enter`] does not run its work, and a poll of an [`InLife`] of the
/// life destroys its value instead of polling it; each returns [`Stopped`].
pub(crate) struct Life(Rc<LifeInner>);

struct LifeInner {
    /// The key of the life in `LIVES`.
    id: u64,
    /// The root Owner, `Some` until `end`.
    owner: Option<Owner>,
    /// `Some` once the life no longer runs application code.
    stopped: Cell<Option<Stopped>>,
    /// The life that [`Life::child`] nested this one in. Fields drop after
    /// `Drop::drop`, which ends this life, so the parent ends after it.
    _parent: Option<Life>,
}

/// The context value by which [`Life::current`] finds the life of the
/// current Owner. A context value is `Send` and `Sync`, and a [`Life`] is
/// neither, so the root Owner carries the key of the life in `LIVES`.
#[derive(Clone, Copy)]
struct LifeId(u64);

/// The keys of lives. They are unique in the process, so a key that reaches
/// another thread names no life in that thread's `LIVES`.
static NEXT_LIFE: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The lives of this thread that have not ended. Weak only: a life ends
    /// with its last handle, never because of this table.
    static LIVES: RefCell<BTreeMap<u64, Weak<LifeInner>>> = RefCell::default();
}

impl Life {
    /// The life of a render, over the root Owner that `build_response`
    /// creates. `build_response` of `leptos_integration_utils` 0.8.8 and
    /// 0.8.9 runs `additional_context` and `app_fn` in the first poll of the
    /// future that it returns, not when it is called; the caller polls that
    /// future in [`Life::work`].
    pub(crate) fn rendering<IV: IntoView + 'static>(
        app_fn: impl FnOnce() -> IV + Send + 'static,
        additional_context: impl FnOnce() + Send + 'static,
        stream_builder: StreamBuilder<IV>,
        supports_ooo: bool,
    ) -> (Life, PinnedFuture<PinnedStream<String>>) {
        let (owner, stream) = {
            let _restore = RestoreOwner::capture();
            build_response(app_fn, additional_context, stream_builder, supports_ooo)
        };
        (Life::install(owner, None), stream)
    }

    /// A life over a new root Owner without a shared context.
    pub(crate) fn root() -> Life {
        let owner = {
            let _restore = RestoreOwner::capture();
            Owner::new_root(None)
        };
        Life::install(owner, None)
    }

    /// A life over `owner`, which the caller created and no other life
    /// holds. `owner` keeps its parent and its shared context.
    pub(crate) fn over(owner: Owner) -> Life {
        Life::install(owner, None)
    }

    /// A life nested in this one, over a child of its root Owner, whose
    /// contexts it reads. It holds a handle on this life.
    ///
    /// # Errors
    ///
    /// The cause when this life is stopped.
    pub(crate) fn child(&self) -> Result<Life, Stopped> {
        if let Some(cause) = self.0.stopped.get() {
            return Err(cause);
        }
        Ok(Life::install(
            self.owner().child(),
            Some(Life(self.0.clone())),
        ))
    }

    /// Registers a life over `owner`, nested in `parent`, in `LIVES` and
    /// provides its key on `owner`.
    fn install(owner: Owner, parent: Option<Life>) -> Life {
        let id = NEXT_LIFE.fetch_add(1, Ordering::Relaxed);
        {
            let _restore = RestoreOwner::capture();
            owner.set();
            leptos::context::provide_context(LifeId(id));
        }
        let inner = Rc::new(LifeInner {
            id,
            owner: Some(owner),
            stopped: Cell::new(None),
            _parent: parent,
        });
        LIVES.with(|lives| lives.borrow_mut().insert(id, Rc::downgrade(&inner)));
        Life(inner)
    }

    /// The life whose root Owner is the current Owner or an ancestor of it,
    /// when that life runs on this thread and is neither stopped nor ending.
    pub(crate) fn current() -> Option<Life> {
        let LifeId(id) = leptos::context::use_context::<LifeId>()?;
        let inner = LIVES.with(|lives| lives.borrow().get(&id).and_then(Weak::upgrade))?;
        inner.stopped.get().is_none().then_some(Life(inner))
    }

    fn owner(&self) -> &Owner {
        self.0
            .owner
            .as_ref()
            .expect("a life keeps its Owner until its last handle drops")
    }

    /// Runs `work` under the root Owner of the life.
    ///
    /// # Errors
    ///
    /// The cause when the life is stopped; `work` does not run then.
    pub(crate) fn enter<R>(&self, work: impl FnOnce() -> R) -> Result<R, Stopped> {
        if let Some(cause) = self.0.stopped.get() {
            return Err(cause);
        }
        match run_app(self.owner(), None, work) {
            Ok(value) => Ok(value),
            Err(payload) => self.0.stop(payload),
        }
    }

    /// The shared context of the root Owner.
    pub(crate) fn shared_context(&self) -> Option<Arc<dyn SharedContext + Send + Sync>> {
        self.owner().shared_context()
    }

    /// `future`, polled and destroyed under the root Owner of the life.
    pub(crate) fn work<F: Future>(&self, future: F) -> InLife<F> {
        self.work_pinned(Box::pin(future))
    }

    /// `inner`, a future or a stream, polled and destroyed under the root
    /// Owner of the life.
    pub(crate) fn work_pinned<T: ?Sized>(&self, inner: Pin<Box<T>>) -> InLife<T> {
        InLife {
            inner: Some(inner),
            scope: None,
            observer: None,
            life: Life(self.0.clone()),
        }
    }

    /// `inner`, polled and destroyed under the Owner and the observer that
    /// are current now, which belong to this life; the root Owner when no
    /// Owner is current. It keeps the life until it is dropped.
    pub(crate) fn hold<T>(&self, inner: T) -> InLife<T> {
        InLife {
            inner: Some(Box::pin(inner)),
            scope: Owner::current(),
            observer: leptos::reactive::graph::Observer::get(),
            life: Life(self.0.clone()),
        }
    }

    /// Moves the life into the body of `response`, which is then polled and
    /// destroyed under the root Owner of the life.
    pub(crate) fn attach(self, response: HttpResponse) -> HttpResponse {
        response.map_body(|_, body| {
            ResponseBody::Body(Body::from_message(InLife {
                inner: Some(Box::pin(body)),
                scope: None,
                observer: None,
                life: self,
            }))
        })
    }
}

impl LifeInner {
    /// Stops the life for the panic of `payload`, then continues that panic.
    fn stop(&self, payload: Box<dyn Any + Send>) -> ! {
        self.stopped.set(Some(Stopped::Panicked));
        std::panic::resume_unwind(payload)
    }

    /// The cleanup of the life. Its root Owner is made current and cleaned
    /// up with `unset_with_forced_cleanup`, which removes it as the current
    /// Owner first, so `on_cleanup` hooks run without a current Owner. The
    /// Owner that was current before is current again afterwards, also when
    /// a hook panics; the panic policy is [`finish_all`]'s.
    fn end(&mut self) {
        let Some(owner) = self.owner.take() else {
            return;
        };
        // The table is gone when the thread is ending.
        let _ = LIVES.try_with(|lives| lives.borrow_mut().remove(&self.id));
        let _restore = RestoreOwner::capture();
        owner.set();
        finish_all([|| owner.unset_with_forced_cleanup()]);
    }
}

impl Drop for LifeInner {
    fn drop(&mut self) {
        self.end();
    }
}

/// A future, a stream or a response body that runs inside a [`Life`]: each
/// poll runs under its scope, and the value is destroyed under it before this
/// handle of the life drops. The scope is the root Owner of the life, or the
/// Owner and the observer that [`Life::hold`] found.
pub(crate) struct InLife<T: ?Sized> {
    inner: Option<Pin<Box<T>>>,
    /// The Owner of the scope; `None` for the root Owner of the life.
    scope: Option<Owner>,
    observer: Option<AnySubscriber>,
    life: Life,
}

impl<T: ?Sized> InLife<T> {
    /// The cause when the life is stopped, after the value was destroyed.
    fn stopped(&mut self) -> Option<Stopped> {
        let cause = self.life.0.stopped.get()?;
        self.destroy();
        Some(cause)
    }

    /// Destroys the value under its scope, under the panic policy of
    /// [`finish_all`].
    fn destroy(&mut self) {
        if let Some(inner) = self.inner.take() {
            let owner = self.scope.as_ref().unwrap_or_else(|| self.life.owner());
            let observer = self.observer.as_ref();
            finish_all([|| {
                if let Err(payload) = run_app(owner, observer, || drop(inner)) {
                    std::panic::resume_unwind(payload);
                }
            }]);
        }
    }
}

impl<F: Future + ?Sized> Future for InLife<F> {
    type Output = Result<F::Output, Stopped>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if let Some(cause) = this.stopped() {
            return Poll::Ready(Err(cause));
        }
        let (owner, observer) = (
            this.scope.as_ref().unwrap_or_else(|| this.life.owner()),
            this.observer.as_ref(),
        );
        let inner = this.inner.as_mut().expect("present while the life runs");
        match run_app(owner, observer, || inner.as_mut().poll(cx)) {
            Ok(poll) => poll.map(Ok),
            Err(payload) => this.life.0.stop(payload),
        }
    }
}

/// A stream of a stopped life yields the cause once, after the stream was
/// destroyed, and then ends.
impl<S: futures::Stream + ?Sized> futures::Stream for InLife<S> {
    type Item = Result<S::Item, Stopped>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.inner.is_none() {
            return Poll::Ready(None);
        }
        if let Some(cause) = this.stopped() {
            return Poll::Ready(Some(Err(cause)));
        }
        let (owner, observer) = (
            this.scope.as_ref().unwrap_or_else(|| this.life.owner()),
            this.observer.as_ref(),
        );
        let inner = this.inner.as_mut().expect("present while the life runs");
        match run_app(owner, observer, || inner.as_mut().poll_next(cx)) {
            Ok(poll) => poll.map(|item| item.map(Ok)),
            Err(payload) => this.life.0.stop(payload),
        }
    }
}

impl<B: MessageBody + Unpin + ?Sized> MessageBody for InLife<B> {
    fn size(&self) -> BodySize {
        self.inner
            .as_ref()
            .map_or(BodySize::None, |body| body.size())
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        if let Some(cause) = self.stopped() {
            return Poll::Ready(Some(Err(Rc::new(cause))));
        }
        let (owner, observer) = (
            self.scope.as_ref().unwrap_or_else(|| self.life.owner()),
            self.observer.as_ref(),
        );
        let body = self.inner.as_mut().expect("present while the life runs");
        match run_app(owner, observer, || {
            body.as_mut().get_mut().poll_next_chunk(cx)
        }) {
            Ok(poll) => poll,
            Err(payload) => self.life.0.stop(payload),
        }
    }
}

impl<T: ?Sized> Drop for InLife<T> {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Runs `work` under `owner`, an Owner of a [`Life`], and `observer`, as one
/// poll of reactive_graph's `ScopedFuture`, and returns its panic instead of
/// unwinding. The Owner that was current before is current again afterwards.
/// [`Life::enter`], the polls of an [`InLife`] and the destruction of its
/// value run through it; the `on_cleanup` hooks of the life run in
/// `LifeInner::end`.
fn run_app<R>(
    owner: &Owner,
    observer: Option<&AnySubscriber>,
    work: impl FnOnce() -> R,
) -> std::thread::Result<R> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _restore = RestoreOwner::capture();
        let mut work = Some(work);
        let scoped = leptos::reactive::computed::ScopedFuture {
            owner: owner.clone(),
            observer: observer.cloned(),
            fut: std::future::poll_fn(|_| {
                Poll::Ready(work.take().expect("the scoped poll runs once")())
            }),
        };
        match std::pin::pin!(scoped).poll(&mut Context::from_waker(std::task::Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => unreachable!("the scoped poll completes immediately"),
        }
    }))
}

/// Runs a batch of destructor steps that application code can make panic.
///
/// Every step runs, even after an earlier step panicked. When the batch
/// started on a thread that was not unwinding, the first panic is resumed
/// after the last step; the payloads of later panics are dropped. When the
/// thread was already unwinding, every panic of the batch is dropped and the
/// existing unwind continues, instead of a second panic leaving a destructor
/// and aborting the process. A dropped payload's own destructor runs outside
/// this policy.
pub(crate) fn finish_all<S: FnOnce()>(steps: impl IntoIterator<Item = S>) {
    let unwinding = std::thread::panicking();
    let mut first_panic = None;
    for step in steps {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(step))
            && first_panic.is_none()
        {
            first_panic = Some(payload);
        }
    }
    if !unwinding && let Some(payload) = first_panic {
        std::panic::resume_unwind(payload);
    }
}

/// Restores the caller's Owner even when upstream `Owner::with` unwinds.
/// A present caller Owner also restores its arena. Without a caller Owner,
/// this restores absence of an Owner, not an independent ownerless arena.
/// This guard must never be held across an await.
pub(crate) struct RestoreOwner(Option<Owner>);

impl RestoreOwner {
    pub(crate) fn capture() -> Self {
        Self(Owner::current())
    }
}

impl Drop for RestoreOwner {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            previous.set();
        } else if let Some(current) = Owner::current() {
            current.unset();
        }
    }
}

/// Keeps the context boundary around every poll and around cancellation.
/// The inner allocation permits safe pinning of arbitrary !Unpin futures.
pub(crate) struct OwnerContextFuture<F: ?Sized> {
    inner: Option<std::pin::Pin<Box<F>>>,
}

impl<F> OwnerContextFuture<F> {
    pub(crate) fn new(future: F) -> Self {
        Self {
            inner: Some(Box::pin(future)),
        }
    }
}

impl<F: ?Sized> OwnerContextFuture<F> {
    pub(crate) fn from_pin(future: std::pin::Pin<Box<F>>) -> Self {
        Self {
            inner: Some(future),
        }
    }
}

impl<F: std::future::Future + ?Sized> std::future::Future for OwnerContextFuture<F> {
    type Output = F::Output;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let _restore = RestoreOwner::capture();
        self.get_mut()
            .inner
            .as_mut()
            .expect("future present until drop")
            .as_mut()
            .poll(cx)
    }
}

impl<F: ?Sized> Drop for OwnerContextFuture<F> {
    fn drop(&mut self) {
        let _restore = RestoreOwner::capture();
        drop(self.inner.take());
    }
}

#[cfg(test)]
#[path = "owner_specs.rs"]
mod specs;
