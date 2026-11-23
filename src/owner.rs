//! The reactive scopes in which the adapter runs application code, the
//! boundaries at which it stops a panic of that code, and the batches of
//! destructor steps that it runs.

use crate::request::{ScopeOfLives, Teardown};
use crate::shared::Shared;
use futures::StreamExt;
use hydration_context::SharedContext;
use leptos::IntoView;
use leptos::reactive::graph::AnySubscriber;
use leptos::reactive::owner::{Owner, Sandboxed};
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use ntex::http::body::{Body, BodySize, MessageBody};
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
    task::{Context, Poll, Waker},
};

/// The `stream_builder` of a render: it turns the view into a stream of HTML
/// chunks, as [`Life::rendering`] takes it.
pub(crate) type StreamBuilder<IV> =
    fn(IV, BoxedFnOnce<PinnedStream<String>>, bool) -> PinnedFuture<PinnedStream<String>>;

/// Why a [`Life`] no longer runs application code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// Application code panicked inside the life.
    Panicked,
    /// The request scope of the life closed, as [`end_lives`] says.
    ScopeClosed,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Panicked => f.write_str("application code panicked"),
            Self::ScopeClosed => f.write_str("the request scope closed"),
        }
    }
}

impl Error for Stopped {}

/// What [`spawn`] does with the tasks that it is given for a [`Life`]; the
/// rule is in [`spawn`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tasks {
    /// The tasks run on the ntex runtime.
    Run,
    /// The life keeps the tasks until it ends.
    Park,
}

/// Where the adapter stopped a panic. The one report of the panic names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Boundary {
    /// A call of application code in [`Life::enter`] or a poll of an
    /// [`InLife`].
    Life,
    /// A poll of a task that [`spawn`] spawned on the ntex runtime.
    Task,
    /// The handler of a route of the adapter, in [`guarded`], and the polls
    /// of the payload of the body of its request, and the destructions of
    /// that payload by [`Unbound::end`], that `RequestBody::poll_unread` and
    /// `RequestBody::poll_discard` of `crate::entry` make outside it.
    Handler,
    /// A step of a batch that [`contained`] runs, the destructor of the
    /// payload that a [`Caught`] drops, or of a value that [`destroy_each`]
    /// destroys while the thread unwinds.
    Destructor,
    /// The service of a server function that `get_server_fn_service`
    /// returned, in [`caught`], [`bounded`] and [`bounded_body`].
    Service,
    /// The `PanicResponse` of the application and the body of its response,
    /// in [`caught`] and [`bounded_body`].
    PanicResponse,
}

impl Boundary {
    fn what(self) -> &'static str {
        match self {
            Self::Life => "application code panicked while the adapter ran it",
            Self::Task => "a task spawned through the adapter panicked",
            Self::Handler => "a handler of the adapter panicked",
            Self::Destructor => "a destructor that the adapter ran panicked",
            Self::Service => "the service of a server function panicked",
            Self::PanicResponse => "the `PanicResponse` of the application panicked",
        }
    }
}

/// The reactive scope of one unit of application work: the render of a page
/// or of the shell of the file fallback, the context of a file that the
/// fallback serves, the dispatch of a server function, the render of a
/// static page with its regeneration streams, the calls of
/// `StaticRouteGenerator::try_generate` into the application outside the
/// render of a page, or the route walk of `generate_route_list*`.
///
/// Its root Owner is kept in a private field of this module. [`Life::over`]
/// takes it from its caller, and the other constructors create it. The
/// adapter runs application code under that Owner,
/// or under an Owner nested in it, through [`Life::enter`] and the
/// [`InLife`]s that [`Life::work`], [`Life::work_pinned`], [`Life::hold`]
/// and [`Life::attach`] make, as the paragraphs below say, and runs the
/// `on_cleanup` hooks of that Owner when the life ends, as `LifeInner::end`
/// says. The life ends when its last handle
/// drops, on the thread that created it, since it is not `Send`, or earlier,
/// when the request scope that its constructor is given closes, as
/// [`end_lives`] says; its cleanup is `LifeInner::end`. When the
/// [`ScopeOfLives`] that its constructor is given has recorded
/// [`Teardown::Destroy`], the constructor ends the life before it returns,
/// as `LifeInner::close` says; when it has recorded [`Teardown::Forget`],
/// the life belongs to no request scope. A life whose request scope closed
/// with [`Teardown::Forget`] before it ended is the exception:
/// [`Teardown::Forget`] says what its cleanup does with its root Owner.
///
/// The tasks that [`spawn`] is given for the life go as its [`Tasks`] says.
///
/// A panic in [`Life::enter`] or in a poll of an [`InLife`] stops the life,
/// is reported once, at [`Boundary::Life`], and makes the call or the poll
/// return [`Stopped::Panicked`]; a panic in [`Life::attempt`] stops the life
/// and is handed to its caller. A panic of a task that [`spawn`] started for
/// the life stops it as [`spawn`] says. After that, [`Life::enter`] does not
/// run its work, and a poll of an [`InLife`] of the life destroys its value
/// instead of polling it; each returns [`Stopped`]. A life that
/// [`end_lives`] or its constructor ends is stopped with
/// [`Stopped::ScopeClosed`] when it is not stopped yet; after that,
/// [`Life::enter`] of the life does not run its work, and it and a poll of an [`InLife`] of the life return
/// [`Stopped::ScopeClosed`]. Stopping a life wakes the tasks that last polled
/// its [`InLife`]s, and the end of a life that is not a branch wakes the
/// tasks that last polled the [`InLife`]s of its branches. The value of an
/// [`InLife`] of the life is polled, and destroyed, under the scope of that
/// [`InLife`] while the life, or the trunk of the branch, that holds it has
/// not ended. Once that life has ended, the value is not polled again, and
/// it is not destroyed under that scope.
///
/// A life that [`Life::branch`] makes is a branch of the life that it was made
/// from, its trunk: a `Life` that runs application code under the root Owner of
/// its trunk, with the [`Tasks`] of its trunk, and is
/// stopped on its own. It holds a handle of its trunk, and it ends no Owner
/// itself. What the paragraph above says of a life holds for a
/// branch: a panic in its [`Life::enter`], in a poll of its [`InLife`]s or in a
/// poll of a task that [`spawn`] spawned on the ntex runtime for it stops the
/// branch and nothing else, and a stop of its trunk by a panic or of another
/// branch of that trunk does not stop it. Once its trunk has ended,
/// [`Life::enter`] of a branch that is not stopped does not run its work,
/// and it and a poll of an [`InLife`] of such a branch return
/// [`Stopped::ScopeClosed`]. [`Life::here`] says when a task
/// that the executor of the adapter or `Server::spawn` starts is spawned
/// for a branch.
pub(crate) struct Life(Rc<LifeInner>);

struct LifeInner {
    /// The key of the life in `LIVES`; for a branch, that of its trunk.
    id: u64,
    /// The request scope whose close ends the life, as [`end_lives`] says;
    /// for a branch, that of its trunk. `None` when the constructor was
    /// given no scope, or one that had recorded [`Teardown::Forget`].
    scope: Option<ScopeOfLives>,
    /// The root Owner, `Some` until `end`; `None` for a branch.
    owner: RefCell<Option<Owner>>,
    /// The shared context that the constructor gave the root Owner, whose
    /// deferred work `end` destroys; `None` for a life of [`Life::over`], a
    /// root Owner without one and a branch.
    deferred: Option<Arc<Shared>>,
    /// What the life does with the tasks that [`spawn`] is given for it.
    tasks: Tasks,
    /// The tasks that the life keeps, with [`Tasks::Park`].
    parked: RefCell<Vec<Unowned<dyn Future<Output = ()>>>>,
    /// `Some` once the life no longer runs application code.
    stopped: Cell<Option<Stopped>>,
    /// The functions that [`Life::report_stops`] was given.
    reports: RefCell<Vec<Report>>,
    /// The wakers of the tasks that last polled the [`InLife`]s of the life.
    holders: RefCell<Vec<Weak<Holder>>>,
    /// The wakers of the tasks that last polled the [`InLife`]s of the
    /// branches of the life; empty for a branch.
    branch_holders: RefCell<Vec<Weak<Holder>>>,
    /// The trunk of a branch; `None` for a life that is not a branch. Fields
    /// drop after `Drop::drop`, so a branch drops this handle of its trunk
    /// after its own cleanup.
    trunk: Option<Life>,
}

/// The waker of the task that last polled one [`InLife`].
type Holder = RefCell<Option<Waker>>;

/// A function that [`Life::report_stops`] was given.
type Report = Box<dyn Fn(Stopped)>;

/// The context value by which [`Life::here`] finds the life of the
/// current Owner. A context value is `Send` and `Sync`, and a [`Life`] is
/// neither, so the root Owner carries the key of the life in `LIVES`.
#[derive(Clone, Copy)]
struct LifeId(u64);

/// The keys of lives. They are unique in the process, so a key that reaches
/// another thread names no life in that thread's `LIVES`.
static NEXT_LIFE: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The lives of this thread that have not ended. Weak only: the table
    /// keeps no life alive; [`end_lives`] finds the lives of a closing
    /// request scope in it.
    static LIVES: RefCell<BTreeMap<u64, Weak<LifeInner>>> = RefCell::default();
    /// How many [`Ending`] are held on this thread now; [`spawn`] reads it.
    static ENDING: Cell<usize> = const { Cell::new(0) };
    /// The place that a [`Running`] names on this thread now; [`Life::here`]
    /// says which and reads it.
    static RUNNING: RefCell<Option<Place>> = const { RefCell::new(None) };
}

/// A life held weakly, with its key in `LIVES`: where code runs, as
/// [`Life::here`] says. It names a life after that life has ended.
#[derive(Clone)]
pub(crate) struct Place {
    id: u64,
    inner: Weak<LifeInner>,
}

impl Place {
    /// The life, when it exists and is not stopped.
    pub(crate) fn life(&self) -> Option<Life> {
        let inner = self.inner.upgrade()?;
        inner.stopped.get().is_none().then_some(Life(inner))
    }
}

/// The place in [`RUNNING`] while it is held; the place that was there
/// before is there again when it drops, also on an unwind.
struct Running(Option<Place>);

impl Running {
    /// Makes `place` the one that [`RUNNING`] names, until the result drops;
    /// `None` names no place.
    fn name(place: Option<Place>) -> Self {
        // The table is gone when the thread is ending.
        Self(
            RUNNING
                .try_with(|running| running.replace(place))
                .ok()
                .flatten(),
        )
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let previous = self.0.take();
        // The table is gone when the thread is ending.
        let _ = RUNNING.try_with(|running| running.replace(previous));
    }
}

/// One count of `ENDING`, held on the thread of a life with [`Tasks::Park`]
/// by [`Life::end`], while it destroys the tasks that the life keeps and
/// drops its handle, and by `LifeInner::end`, while it destroys those tasks
/// and cleans up the root Owner of the life; by [`end_lives`], while it
/// ends the lives of a request scope; and by `LifeInner::close`, while it
/// ends a life.
struct Ending;

impl Ending {
    fn enter() -> Self {
        ENDING.set(ENDING.get() + 1);
        Self
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        ENDING.set(ENDING.get() - 1);
    }
}

/// A new root Owner with the shared context `shared`. The Owner that was
/// current before is current again afterwards.
fn new_root(shared: Option<Arc<Shared>>) -> Owner {
    let _restore = RestoreOwner::capture();
    #[allow(
        clippy::disallowed_methods,
        reason = "the end of a life destroys the deferred work of the shared context of its root Owner, which this gives it"
    )]
    Owner::new_root(shared.map(|shared| shared as Arc<dyn SharedContext + Send + Sync>))
}

impl Life {
    /// The life of a render, over a new root Owner with a new [`Shared`], in
    /// `scope`, as the documentation of [`Life`] says; with it, the future of
    /// the render and that shared context. The future takes the steps of the
    /// future that `build_response` of `leptos_integration_utils` 0.8.8
    /// returns: it runs `additional_context` and `app_fn` under that Owner in
    /// its first poll, not when this is called. The caller polls it in
    /// [`Life::work`].
    pub(crate) fn rendering<IV: IntoView + 'static>(
        app_fn: impl FnOnce() -> IV + Send + 'static,
        additional_context: impl FnOnce() + Send + 'static,
        stream_builder: StreamBuilder<IV>,
        supports_ooo: bool,
        scope: Option<ScopeOfLives>,
    ) -> (
        Life,
        PinnedFuture<PinnedStream<String>>,
        Arc<dyn SharedContext + Send + Sync>,
    ) {
        let shared = Arc::new(Shared::new());
        let owner = new_root(Some(shared.clone()));
        let stream = {
            let _restore = RestoreOwner::capture();
            owner.set();
            let owner = owner.clone();
            let data: Arc<dyn SharedContext + Send + Sync> = shared.clone();
            Box::pin(Sandboxed::new(async move {
                owner
                    .with(|| {
                        additional_context();
                        let app = app_fn();
                        #[allow(
                            clippy::disallowed_methods,
                            reason = "the <script> tags of the data of a render carry the nonce of the page"
                        )]
                        let nonce = leptos::nonce::use_nonce()
                            .as_ref()
                            .map(|nonce| format!(" nonce=\"{nonce}\""))
                            .unwrap_or_default();
                        let chunks: BoxedFnOnce<PinnedStream<String>> = Box::new(move || {
                            Box::pin(
                                data.pending_data()
                                    .expect("an SsrSharedContext has pending data")
                                    .map(move |chunk| format!("<script{nonce}>{chunk}</script>")),
                            ) as PinnedStream<String>
                        });
                        stream_builder(app, chunks, supports_ooo)
                    })
                    .await
            })) as PinnedFuture<PinnedStream<String>>
        };
        let life = Life::install(owner, Tasks::Run, Some(shared.clone()), scope);
        (life, stream, shared)
    }

    /// A life over a new root Owner, with the shared context `shared` when it
    /// is `Some`, in `scope`, as the documentation of [`Life`] says.
    pub(crate) fn root(tasks: Tasks, shared: Option<Shared>, scope: Option<ScopeOfLives>) -> Life {
        let deferred = shared.map(Arc::new);
        let owner = new_root(deferred.clone());
        Life::install(owner, tasks, deferred, scope)
    }

    /// A life over `owner`, which the caller created and no other life
    /// holds, in `scope`, as the documentation of [`Life`] says. `owner`
    /// keeps its parent and its shared context, whose deferred work the end
    /// of the life does not destroy.
    pub(crate) fn over(owner: Owner, scope: Option<ScopeOfLives>) -> Life {
        Life::install(owner, Tasks::Run, None, scope)
    }

    /// A life over `owner`, in `scope`, as the documentation of [`Life`]
    /// says, that provides its key on `owner`; a life that this does not
    /// end is registered in `LIVES`. `deferred` is the shared context that
    /// the caller gave `owner`.
    fn install(
        owner: Owner,
        tasks: Tasks,
        deferred: Option<Arc<Shared>>,
        scope: Option<ScopeOfLives>,
    ) -> Life {
        let id = NEXT_LIFE.fetch_add(1, Ordering::Relaxed);
        {
            let _restore = RestoreOwner::capture();
            owner.set();
            #[allow(
                clippy::disallowed_methods,
                reason = "the key of a life is a context of the adapter that application code does not read"
            )]
            leptos::context::provide_context(LifeId(id));
        }
        let teardown = scope.as_ref().and_then(ScopeOfLives::teardown);
        let inner = Rc::new(LifeInner {
            id,
            scope: scope.filter(|_| teardown != Some(Teardown::Forget)),
            owner: RefCell::new(Some(owner)),
            deferred,
            tasks,
            parked: RefCell::default(),
            stopped: Cell::new(None),
            reports: RefCell::default(),
            holders: RefCell::default(),
            branch_holders: RefCell::default(),
            trunk: None,
        });
        match teardown {
            None | Some(Teardown::Forget) => {
                LIVES.with(|lives| lives.borrow_mut().insert(id, Rc::downgrade(&inner)));
            }
            Some(Teardown::Destroy) => inner.close(),
        }
        Life(inner)
    }

    /// A new branch of the trunk of this life: of this life, or, when this
    /// life is a branch, of its trunk. The branch runs whether or not a panic
    /// stopped the trunk.
    pub(crate) fn branch(&self) -> Life {
        let trunk = self.0.trunk.as_ref().unwrap_or(self);
        Life(Rc::new(LifeInner {
            id: trunk.0.id,
            scope: trunk.0.scope.clone(),
            owner: RefCell::new(None),
            deferred: None,
            tasks: trunk.0.tasks,
            parked: RefCell::default(),
            stopped: Cell::new(None),
            reports: RefCell::default(),
            holders: RefCell::default(),
            branch_holders: RefCell::default(),
            trunk: Some(Life(trunk.0.clone())),
        }))
    }

    /// Where the code that runs now runs, when the current Owner is the
    /// root Owner of a life that runs on this thread, or a descendant of it:
    ///
    /// - The place that [`RUNNING`] names, when it is that life or a branch of
    ///   it, also after it has ended. [`RUNNING`] names the life or the branch
    ///   of each call of [`Life::enter`], poll of an [`InLife`] and destruction
    ///   of its value, and, in each poll of a task that [`spawn`] spawned on
    ///   the ntex runtime and its destruction, the place that [`spawn`] was
    ///   given for the task, or no place when it was given none.
    /// - Otherwise that life, while `LifeInner::end` has not removed it from
    ///   `LIVES`.
    ///
    /// `None` without such an Owner.
    pub(crate) fn here() -> Option<Place> {
        let LifeId(id) = leptos::context::use_context::<LifeId>()?;
        RUNNING
            .with(|running| {
                running
                    .borrow()
                    .as_ref()
                    .filter(|running| running.id == id)
                    .cloned()
            })
            .or_else(|| {
                LIVES.with(|lives| {
                    let inner = lives.borrow().get(&id)?.clone();
                    Some(Place { id, inner })
                })
            })
    }

    /// The life of [`Life::here`], when it exists and is not stopped.
    pub(crate) fn current() -> Option<Life> {
        Life::here()?.life()
    }

    /// Calls `report` with the cause of the stop of this life now, when it
    /// is stopped, and makes `LifeInner::halt` call it with each cause that
    /// it is given for this life afterwards: the cause of the stop of the
    /// life, and then [`Stopped::Panicked`] for each panic, and
    /// [`Stopped::ScopeClosed`] for each close of its request scope, that
    /// finds the life stopped already, where the documentation of [`Life`]
    /// says that a panic or that close stops a life. `LifeInner::halt` calls
    /// it in the call or the poll in which the panic is caught or the scope
    /// closes, before an [`InLife`] of the life destroys its value for that
    /// stop.
    pub(crate) fn report_stops(&self, report: impl Fn(Stopped) + 'static) {
        if let Some(cause) = self.0.stopped.get() {
            report(cause);
        }
        self.0.reports.borrow_mut().push(Box::new(report));
    }

    /// This life, held weakly.
    pub(crate) fn place(&self) -> Place {
        Place {
            id: self.0.id,
            inner: Rc::downgrade(&self.0),
        }
    }

    /// The root Owner of the life, or of its trunk; `None` once that life
    /// has ended.
    fn owner(&self) -> Option<Owner> {
        match &self.0.trunk {
            Some(trunk) => trunk.owner(),
            None => self.0.owner.borrow().clone(),
        }
    }

    /// Makes this life the one that [`RUNNING`] names, until the result
    /// drops.
    fn running(&self) -> Running {
        Running::name(Some(self.place()))
    }

    /// Runs `work` under the root Owner of the life.
    ///
    /// # Errors
    ///
    /// The cause when the life is stopped, and [`Stopped::ScopeClosed`] when
    /// it is a branch that is not stopped and its trunk has ended; `work`
    /// does not run then. When `work` panics, [`Stopped::Panicked`], after
    /// the panic was reported once, at [`Boundary::Life`].
    pub(crate) fn enter<R>(&self, work: impl FnOnce() -> R) -> Result<R, Stopped> {
        self.attempt(work)
            .unwrap_or_else(|payload| Err(self.0.panicked(payload)))
    }

    /// Runs `work` under the root Owner of the life, as [`Life::enter`]
    /// does, but hands a panic of `work` to the caller without a report: the
    /// life is stopped, and the result is the payload of the panic.
    ///
    /// # Errors
    ///
    /// `Ok` of the cause when the life is stopped, and of
    /// [`Stopped::ScopeClosed`] when it is a branch that is not stopped and
    /// its trunk has ended; `work` does not run then. `Err` of the payload
    /// when `work` panics.
    pub(crate) fn attempt<R>(
        &self,
        work: impl FnOnce() -> R,
    ) -> Result<Result<R, Stopped>, Caught> {
        let owner = match (self.0.stopped.get(), self.owner()) {
            (Some(cause), _) => return Ok(Err(cause)),
            (None, None) => return Ok(Err(Stopped::ScopeClosed)),
            (None, Some(owner)) => owner,
        };
        let _running = self.running();
        run_app(Scope::In(&owner, None), work)
            .map(Ok)
            .inspect_err(|_| {
                self.0.halt(Stopped::Panicked);
            })
    }

    /// Drops this handle of the life after destroying the tasks that it
    /// keeps, which may hold other handles of it.
    pub(crate) fn end(self) {
        let _ending = (self.0.tasks == Tasks::Park).then(Ending::enter);
        let parked = std::mem::take(&mut *self.0.parked.borrow_mut());
        drop(parked);
        drop(self);
    }

    /// `future`, held in this life with the root Owner of the life as its
    /// scope, as [`InLife`] says.
    pub(crate) fn work<F: Future>(&self, future: F) -> InLife<F> {
        self.work_pinned(Box::pin(future))
    }

    /// `inner`, a future or a stream, held in this life with the root Owner
    /// of the life as its scope, as [`InLife`] says.
    pub(crate) fn work_pinned<T: ?Sized>(&self, inner: Pin<Box<T>>) -> InLife<T> {
        self.in_life(inner, None, None)
    }

    /// `inner`, held in this life with the Owner and the observer that are
    /// current now, which belong to this life, as its scope, or with the
    /// root Owner of the life when no Owner is current, as [`InLife`] says.
    /// It holds a handle of the life until it is dropped.
    pub(crate) fn hold<T>(&self, inner: T) -> InLife<T> {
        self.in_life(
            Box::pin(inner),
            Owner::current(),
            leptos::reactive::graph::Observer::get(),
        )
    }

    /// Moves the life into the body of `response`, which it holds in the
    /// life with the root Owner of the life as its scope, as [`InLife`]
    /// says. The body is asked for its size once, here, as `InLife::measure`
    /// says, and reports that size from then on: the HTTP/1 dispatcher of
    /// ntex 4.8 asks for it after the handler returned the response.
    /// `Err` of the cause that `InLife::measure` returns.
    pub(crate) fn attach(self, response: HttpResponse) -> Result<HttpResponse, Stopped> {
        let (response, body) = response.into_parts();
        let mut body = self.in_life(Box::pin(body), None, None);
        let size = body.measure()?;
        Ok(response.set_body(Body::from_message(Measured { body, size })))
    }

    /// `inner` in this life, with `scope` and `observer` as its scope, the
    /// root Owner of the life when `scope` is `None`, and with a holder that
    /// stopping the life wakes and, for a branch, the end of its trunk.
    fn in_life<T: ?Sized>(
        &self,
        inner: Pin<Box<T>>,
        scope: Option<Owner>,
        observer: Option<AnySubscriber>,
    ) -> InLife<T> {
        let holder = Rc::new(Holder::default());
        let lists = std::iter::once(&self.0.holders)
            .chain(self.0.trunk.as_ref().map(|trunk| &trunk.0.branch_holders));
        for list in lists {
            let mut holders = list.borrow_mut();
            holders.retain(|holder| holder.strong_count() > 0);
            holders.push(Rc::downgrade(&holder));
        }
        InLife {
            inner: Some(inner),
            scope,
            observer,
            holder,
            life: Life(self.0.clone()),
        }
    }
}

impl LifeInner {
    /// The one transition out of running: marks the life stopped by
    /// `cause` and wakes the tasks whose wakers `holders` keeps. `false`
    /// when the life was stopped already. Either way, it first calls each
    /// function of `reports` with `cause`.
    fn halt(&self, cause: Stopped) -> bool {
        for report in self.reports.borrow().iter() {
            report(cause);
        }
        if self.stopped.get().is_some() {
            return false;
        }
        self.stopped.set(Some(cause));
        wake(&self.holders);
        true
    }

    /// Stops the life for the panic of `payload`, which `by` caught, and
    /// makes the one report of that panic.
    fn stop(&self, by: Boundary, payload: Caught) {
        self.halt(Stopped::Panicked);
        report_panic(by, &*payload);
    }

    /// Stops the life for the panic of `payload` in a call or a poll of
    /// application code in it, and makes the one report of that panic, at
    /// [`Boundary::Life`].
    fn panicked(&self, payload: Caught) -> Stopped {
        self.stop(Boundary::Life, payload);
        Stopped::Panicked
    }

    /// The cleanup of the life, once: a later call does nothing. It takes
    /// the root Owner of the life and removes the life from `LIVES`. When
    /// the request scope of the life closed with [`Teardown::Forget`], it
    /// leaves that Owner, as [`Teardown::Forget`] says, and does nothing
    /// more; it reads that teardown from the scope that the life holds, not
    /// from a thread-local value. Otherwise it wakes the tasks whose wakers
    /// `branch_holders` keeps, whose next poll finds no Owner then. The
    /// tasks that it keeps are destroyed next. Then the units of deferred
    /// work that `deferred`, the shared context that the constructor gave its
    /// root Owner, holds are taken out one at a time, each destroyed under
    /// that Owner, until none is left, also after a destructor panicked or
    /// registered more; this is one [`contained`] step, which reports the
    /// first such panic and closes that shared context. Then its root Owner
    /// is made current and cleaned up with `unset_with_forced_cleanup`, which
    /// removes it as the current Owner first, so `on_cleanup` hooks run
    /// without a current Owner. The Owner that was current before is current
    /// again afterwards, also when a hook panics, which is [`contained`]. A
    /// branch has no root Owner of its own: its cleanup only destroys the
    /// tasks that it keeps.
    fn end(&self) {
        let owner = self.owner.borrow_mut().take();
        if owner.is_some() {
            // The table is gone when the thread is ending.
            let _ = LIVES.try_with(|lives| lives.borrow_mut().remove(&self.id));
            let teardown = self.scope.as_ref().and_then(ScopeOfLives::teardown);
            if teardown == Some(Teardown::Forget) {
                std::mem::forget(owner);
                return;
            }
            wake(&self.branch_holders);
        }
        let _ending = (self.tasks == Tasks::Park).then(Ending::enter);
        let parked = std::mem::take(&mut *self.parked.borrow_mut());
        drop(parked);
        // A branch ends no Owner; its trunk, which it holds, does.
        let Some(owner) = owner else {
            return;
        };
        if let Some(shared) = &self.deferred {
            contained([|| {
                let mut reported = false;
                while let Some(work) = shared.take_or_close() {
                    if let Err(payload) = run_app(Scope::In(&owner, None), move || drop(work)) {
                        if !std::mem::replace(&mut reported, true) {
                            report_panic(Boundary::Destructor, &*payload);
                        }
                        // Before the next unit is taken: its destructor may
                        // register work.
                        drop(payload);
                    }
                }
            }]);
        }
        let _restore = RestoreOwner::capture();
        owner.set();
        contained([|| owner.unset_with_forced_cleanup()]);
    }

    /// The end of the life by the close of its request scope with
    /// [`Teardown::Destroy`]: stops it with [`Stopped::ScopeClosed`] when it
    /// is not stopped yet, then runs its cleanup, whatever still holds it,
    /// while it holds an [`Ending`].
    fn close(&self) {
        let _ending = Ending::enter();
        self.halt(Stopped::ScopeClosed);
        self.end();
    }
}

/// Takes the wakers that `holders` keeps and wakes their tasks.
fn wake(holders: &RefCell<Vec<Weak<Holder>>>) {
    let holders = std::mem::take(&mut *holders.borrow_mut());
    for holder in holders.iter().filter_map(Weak::upgrade) {
        if let Some(waker) = holder.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// Records that `scope`, a request scope that closes, closed with
/// `teardown`, and ends the lives of this thread whose constructor was given
/// that scope before this call, as `teardown` says:
///
/// - With [`Teardown::Destroy`], from the last created to the first, each
///   life that is not stopped is stopped with [`Stopped::ScopeClosed`], and
///   the cleanup of each runs then, whatever still holds it. While this
///   runs, [`spawn`] destroys the tasks that it is given at once.
/// - With [`Teardown::Forget`], it ends none of them; [`Teardown::Forget`]
///   says what becomes of them.
pub(crate) fn end_lives(scope: ScopeOfLives, teardown: Teardown) {
    scope.record(teardown);
    if let Teardown::Forget = teardown {
        return;
    }
    // The table is gone when the thread is ending.
    let lives: Vec<Rc<LifeInner>> = LIVES
        .try_with(|lives| {
            lives
                .borrow()
                .values()
                .rev()
                .filter_map(Weak::upgrade)
                .filter(|life| life.scope.as_ref().map(ScopeOfLives::id) == Some(scope.id()))
                .collect()
        })
        .unwrap_or_default();
    let _ending = Ending::enter();
    for life in lives {
        life.close();
    }
}

impl Drop for LifeInner {
    fn drop(&mut self) {
        self.end();
    }
}

/// A future, a stream or a response body that runs inside a [`Life`], with
/// a scope: the root Owner of the life, or the Owner and the observer that
/// [`Life::hold`] found. The documentation of [`Life`] says when the value
/// is polled and destroyed under that scope, and when it is not. The value
/// is destroyed as a [`contained`] step, before this handle of the life
/// drops.
///
/// Where the documentation of [`Life`] says that a poll returns a cause
/// instead of polling the value, a future is ready with that cause, and a
/// stream or a body yields it; a body yields it once and then ends.
pub(crate) struct InLife<T: ?Sized> {
    inner: Option<Pin<Box<T>>>,
    /// The Owner of the scope; `None` for the root Owner of the life.
    scope: Option<Owner>,
    observer: Option<AnySubscriber>,
    /// The waker that stopping the life wakes.
    holder: Rc<Holder>,
    life: Life,
}

impl<T: ?Sized> InLife<T> {
    /// Keeps the waker of `cx` as the one that stopping the life wakes.
    fn held_by(&self, cx: &Context<'_>) {
        let mut holder = self.holder.borrow_mut();
        if !holder
            .as_ref()
            .is_some_and(|waker| waker.will_wake(cx.waker()))
        {
            *holder = Some(cx.waker().clone());
        }
    }

    /// The cause when the life is stopped, after the value was destroyed.
    fn stopped(&mut self) -> Option<Stopped> {
        let cause = self.life.0.stopped.get()?;
        self.destroy();
        Some(cause)
    }

    /// Polls the value under its scope; on a panic, stops the life as
    /// `LifeInner::panicked` says and destroys the value. Once the trunk of a
    /// branch has ended, it returns [`Stopped::ScopeClosed`].
    fn poll_in<R>(&mut self, poll: impl FnOnce(Pin<&mut T>) -> R) -> Result<R, Stopped> {
        let Some(root) = self.life.owner() else {
            self.destroy();
            return Err(Stopped::ScopeClosed);
        };
        let _running = self.life.running();
        let owner = self.scope.clone().unwrap_or(root);
        let observer = self.observer.as_ref();
        let inner = self.inner.as_mut().expect("present while the life runs");
        match run_app(Scope::In(&owner, observer), || poll(inner.as_mut())) {
            Ok(polled) => Ok(polled),
            Err(payload) => {
                let cause = self.life.0.panicked(payload);
                self.destroy();
                Err(cause)
            }
        }
    }

    /// Destroys the value under its scope, or without a current Owner once
    /// the life, or the trunk of the branch, has ended, as a [`contained`]
    /// step.
    fn destroy(&mut self) {
        if let Some(inner) = self.inner.take() {
            let _running = self.life.running();
            let owner = self
                .life
                .owner()
                .map(|root| self.scope.clone().unwrap_or(root));
            let observer = self.observer.as_ref();
            contained([|| {
                let scope = match &owner {
                    Some(owner) => Scope::In(owner, observer),
                    None => Scope::None,
                };
                if let Err(payload) = run_app(scope, || drop(inner)) {
                    payload.resume();
                }
            }]);
        }
    }
}

impl<F: Future + ?Sized> Future for InLife<F> {
    type Output = Result<F::Output, Stopped>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.held_by(cx);
        if let Some(cause) = this.stopped() {
            return Poll::Ready(Err(cause));
        }
        match this.poll_in(|inner| inner.poll(cx)) {
            Ok(poll) => poll.map(Ok),
            Err(cause) => Poll::Ready(Err(cause)),
        }
    }
}

impl<S: futures::Stream + ?Sized> futures::Stream for InLife<S> {
    type Item = Result<S::Item, Stopped>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.inner.is_none() {
            return Poll::Ready(None);
        }
        this.held_by(cx);
        if let Some(cause) = this.stopped() {
            return Poll::Ready(Some(Err(cause)));
        }
        match this.poll_in(|inner| inner.poll_next(cx)) {
            Ok(poll) => poll.map(|item| item.map(Ok)),
            Err(cause) => Poll::Ready(Some(Err(cause))),
        }
    }
}

impl<B: MessageBody + Unpin + ?Sized> InLife<B> {
    /// The size of the body, from a call of its `size`. Where the
    /// documentation of [`Life`] says that a poll returns a cause instead of
    /// polling the value, the call is not made and the result is that cause;
    /// a panic of the call stops the life, as a panic of a poll does, and
    /// the result is [`Stopped::Panicked`].
    fn measure(&mut self) -> Result<BodySize, Stopped> {
        if let Some(cause) = self.stopped() {
            return Err(cause);
        }
        self.poll_in(|body| body.size())
    }
}

/// The chunks of a body whose size [`Measured`] keeps.
trait Chunks: 'static {
    /// The next chunk of the body.
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>>;
}

impl<B: MessageBody + Unpin + ?Sized> Chunks for InLife<B> {
    /// The next chunk of the body, from a poll of it. Where the
    /// documentation of [`Life`] says that a poll returns a cause, or the
    /// poll panics, the body is destroyed and the cause is yielded once;
    /// the body ends after that.
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        if self.inner.is_none() {
            return Poll::Ready(None);
        }
        self.held_by(cx);
        if let Some(cause) = self.stopped() {
            return Poll::Ready(Some(Err(Rc::new(cause))));
        }
        match self.poll_in(|body| body.get_mut().poll_next_chunk(cx)) {
            Ok(poll) => poll,
            Err(cause) => Poll::Ready(Some(Err(Rc::new(cause)))),
        }
    }
}

/// The body that [`Life::attach`] and [`bounded_body`] give a response: a
/// body in a life or outside one, with the size that they measured. The
/// chunks of the body come from its [`Chunks`].
struct Measured<C> {
    body: C,
    size: BodySize,
}

impl<C: Chunks> MessageBody for Measured<C> {
    fn size(&self) -> BodySize {
        self.size
    }

    fn poll_next_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        self.body.poll_chunk(cx)
    }
}

impl<T: ?Sized> Drop for InLife<T> {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Where [`run_app`] runs application code.
enum Scope<'a> {
    /// Without a current Owner: code that belongs to no life.
    None,
    /// Under the Owner and the observer that are current when the code
    /// begins: code that belongs to no life and runs for its caller.
    Caller,
    /// Under an Owner of a [`Life`] and an observer.
    In(&'a Owner, Option<&'a AnySubscriber>),
}

/// Where application code that belongs to no [`Life`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bare {
    /// Without a current Owner.
    Ownerless,
    /// Under the Owner and the observer that are current when each call,
    /// poll or drop of it begins.
    Caller,
}

impl Bare {
    fn scope(self) -> Scope<'static> {
        match self {
            Self::Ownerless => Scope::None,
            Self::Caller => Scope::Caller,
        }
    }
}

/// Runs `work` in `scope` and returns its panic, as a [`Caught`], instead of
/// unwinding. The Owner that was current before is current again afterwards.
/// Under an Owner, `work` runs as one poll of reactive_graph's
/// `ScopedFuture`.
/// [`Life::enter`], the polls of an [`InLife`] and the destruction of its
/// value, the calls, polls and destructions of [`caught`], [`bounded`] and
/// [`bounded_body`], and so [`guarded`], and the tasks of [`spawn`] run
/// through it. `work` runs under the
/// [`app_run`](crate::routes::walk_gate::app_run) of the gate of the route
/// walks, as do the steps of the batches of [`finish`], in one of which
/// `LifeInner::end` runs the `on_cleanup` hooks of a life.
fn run_app<R>(scope: Scope<'_>, work: impl FnOnce() -> R) -> Result<R, Caught> {
    let _app = crate::routes::walk_gate::app_run();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _restore = RestoreOwner::capture();
        match scope {
            Scope::None => {
                if let Some(current) = Owner::current() {
                    current.unset();
                }
                work()
            }
            Scope::Caller => work(),
            Scope::In(owner, observer) => {
                let mut work = Some(work);
                let scoped = leptos::reactive::computed::ScopedFuture {
                    owner: owner.clone(),
                    observer: observer.cloned(),
                    fut: std::future::poll_fn(|_| {
                        Poll::Ready(work.take().expect("the scoped poll runs once")())
                    }),
                };
                match std::pin::pin!(scoped)
                    .poll(&mut Context::from_waker(std::task::Waker::noop()))
                {
                    Poll::Ready(value) => value,
                    Poll::Pending => unreachable!("the scoped poll completes immediately"),
                }
            }
        }
    }));
    ran.map_err(Caught::new)
}

/// The payload of a panic of application code that [`run_app`] or [`finish`]
/// caught.
///
/// Dropping it destroys the payload as [`crate::payload::destroy`] says,
/// each destruction under the
/// [`app_run`](crate::routes::walk_gate::app_run) of the gate of the route
/// walks, with the Owner that is current. The Owner that was current before
/// is current again afterwards when the Owner of this thread can still be
/// read; as the thread-local values of the thread are destroyed it may not,
/// and the payload is destroyed all the same. Each panic of a destructor is
/// reported at [`Boundary::Destructor`].
/// [`Caught::resume`] takes the payload out instead.
pub(crate) struct Caught(Option<Box<dyn Any + Send>>);

impl Caught {
    fn new(payload: Box<dyn Any + Send>) -> Self {
        Self(Some(payload))
    }

    /// Resumes the panic with the payload, which this value then no longer
    /// destroys.
    pub(crate) fn resume(mut self) -> ! {
        let payload = self
            .0
            .take()
            .expect("present until it is resumed or dropped");
        std::panic::resume_unwind(payload)
    }

    /// Reports the panic once, at `boundary`; the result is
    /// [`Stopped::Panicked`].
    pub(crate) fn stop(self, boundary: Boundary) -> Stopped {
        report_panic(boundary, &*self);
        Stopped::Panicked
    }
}

impl std::ops::Deref for Caught {
    type Target = dyn Any + Send;

    fn deref(&self) -> &Self::Target {
        self.0
            .as_deref()
            .expect("present until it is resumed or dropped")
    }
}

impl Drop for Caught {
    fn drop(&mut self) {
        if let Some(payload) = self.0.take() {
            crate::payload::destroy(
                payload,
                || {
                    let app = crate::routes::walk_gate::app_run();
                    let restore = std::panic::catch_unwind(RestoreOwner::capture).ok();
                    (restore, app)
                },
                |next| report_panic(Boundary::Destructor, next),
            );
        }
    }
}

/// The future that the handler of a route of the adapter answers with:
/// [`bounded`], at [`Boundary::Handler`] and without a current Owner, of a
/// future that calls `handler` at its first poll and then polls the future
/// that `handler` makes. Application code that the handler runs in a
/// [`Life`] stops that life instead, as the documentation of [`Life`] says.
pub(crate) fn guarded<F: Future>(
    handler: impl FnOnce() -> F,
) -> Bounded<impl Future<Output = F::Output>> {
    bounded(Bare::Ownerless, Boundary::Handler, async move {
        handler().await
    })
}

/// Calls `work` where `bare` says. A panic of the call is reported once, at
/// `boundary`, and the result is [`Stopped::Panicked`].
pub(crate) fn caught<R>(
    bare: Bare,
    boundary: Boundary,
    work: impl FnOnce() -> R,
) -> Result<R, Stopped> {
    run_app(bare.scope(), work).map_err(|payload| {
        report_panic(boundary, &*payload);
        Stopped::Panicked
    })
}

/// `future`, held from this call on as a value that belongs to no life:
/// polled and destroyed where `bare` says.
///
/// - The poll in which `future` completes also destroys it. A panic of a
///   poll, or of the destruction in the poll in which `future` completes, is
///   reported once, at `boundary`, and the result is [`Stopped::Panicked`];
///   what is left of `future` after a panic of a poll, and the output of
///   `future` when its destruction panicked, are destroyed as [`contained`]
///   steps.
/// - When the returned future is dropped before `future` completes, also
///   before its first poll, `future` is destroyed as a [`contained`] step.
pub(crate) fn bounded<F: Future>(bare: Bare, boundary: Boundary, future: F) -> Bounded<F> {
    Bounded {
        task: Unowned::new(bare, Box::pin(future)),
        boundary,
    }
}

/// The future of [`bounded`].
pub(crate) struct Bounded<F: ?Sized> {
    task: Unowned<F>,
    boundary: Boundary,
}

impl<F: Future + ?Sized> Future for Bounded<F> {
    type Output = Result<F::Output, Stopped>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match this.task.poll(cx) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => match this.task.end() {
                Ok(()) => Poll::Ready(Ok(output)),
                Err(payload) => {
                    report_panic(this.boundary, &*payload);
                    destroy_contained(this.task.bare, output);
                    Poll::Ready(Err(Stopped::Panicked))
                }
            },
            Err(payload) => {
                report_panic(this.boundary, &*payload);
                this.task.destroy();
                Poll::Ready(Err(Stopped::Panicked))
            }
        }
    }
}

/// `response` with its body asked for its size once, here, and then polled
/// and destroyed, where `bare` says; the body reports that size from then
/// on. A panic of the call of `size` is reported once, at `boundary`, the
/// body is destroyed as a [`contained`] step, and the result is
/// [`Stopped::Panicked`]. A panic of a poll is reported once, at `boundary`,
/// the body is destroyed as a [`contained`] step, yields
/// [`Stopped::Panicked`] once, and then ends.
pub(crate) fn bounded_body(
    bare: Bare,
    boundary: Boundary,
    response: HttpResponse,
) -> Result<HttpResponse, Stopped> {
    let (response, body) = response.into_parts();
    let mut body = Loose {
        body: Unowned::new(bare, Box::pin(body)),
        boundary,
    };
    let size = match body.body.run(|body| body.size()) {
        Ok(size) => size,
        Err(payload) => return Err(body.stop(&*payload)),
    };
    Ok(response.set_body(Body::from_message(Measured { body, size })))
}

/// A body of [`bounded_body`].
struct Loose<B: ?Sized> {
    body: Unowned<B>,
    boundary: Boundary,
}

impl<B: ?Sized> Loose<B> {
    /// Reports the panic of `payload` at the boundary of the body and
    /// destroys the body.
    fn stop(&mut self, payload: &(dyn Any + Send)) -> Stopped {
        report_panic(self.boundary, payload);
        self.body.destroy();
        Stopped::Panicked
    }
}

impl<B: MessageBody + Unpin + ?Sized> Chunks for Loose<B> {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Rc<dyn Error>>>> {
        if self.body.inner.is_none() {
            return Poll::Ready(None);
        }
        match self.body.run(|body| body.get_mut().poll_next_chunk(cx)) {
            Ok(poll) => poll,
            Err(payload) => Poll::Ready(Some(Err(Rc::new(self.stop(&*payload))))),
        }
    }
}

/// A value that belongs to no life: polled and destroyed where its [`Bare`]
/// says, and destroyed as a [`contained`] step unless [`Unowned::end`]
/// destroys it.
struct Unowned<F: ?Sized> {
    inner: Option<Pin<Box<F>>>,
    bare: Bare,
}

impl<F: ?Sized> Unowned<F> {
    fn new(bare: Bare, inner: Pin<Box<F>>) -> Self {
        Self {
            inner: Some(inner),
            bare,
        }
    }

    /// Calls `work` with the value where its [`Bare`] says; `Err` of the
    /// payload of its panic.
    fn run<R>(&mut self, work: impl FnOnce(Pin<&mut F>) -> R) -> Result<R, Caught> {
        let inner = self.inner.as_mut().expect("present until it is destroyed");
        run_app(self.bare.scope(), || work(inner.as_mut()))
    }

    fn destroy(&mut self) {
        if let Some(inner) = self.inner.take() {
            destroy_contained(self.bare, inner);
        }
    }

    /// Destroys the value where its [`Bare`] says, as a part of the call
    /// that asks for it; `Err` of the payload of the panic of its destructor.
    fn end(&mut self) -> Result<(), Caught> {
        match self.inner.take() {
            Some(inner) => run_app(self.bare.scope(), || drop(inner)),
            None => Ok(()),
        }
    }
}

/// Destroys `value` where `bare` says, as a [`contained`] step.
fn destroy_contained<T>(bare: Bare, value: T) {
    let scope = bare.scope();
    contained([|| {
        if let Err(payload) = run_app(scope, || drop(value)) {
            payload.resume();
        }
    }]);
}

impl<F: Future + ?Sized> Unowned<F> {
    /// Polls the future; `Err` of the payload of its panic.
    fn poll(&mut self, cx: &mut Context<'_>) -> Result<Poll<F::Output>, Caught> {
        self.run(|future| future.poll(cx))
    }
}

impl<F: ?Sized> Drop for Unowned<F> {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// A value that the adapter holds outside a [`Life`] and calls into itself
/// as application code: [`Unbound::run`] and [`Unbound::end`] run in
/// [`run_app`], where [`Bare::Caller`] says, and return the panic of their
/// work as a [`Caught`]. Dropped, it destroys the value there as a
/// [`contained`] step; [`Unbound::into_inner`] takes the value out instead.
pub(crate) struct Unbound<T>(Unowned<T>);

impl<T> Unbound<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Unowned::new(Bare::Caller, Box::pin(value)))
    }

    /// Destroys the value; `Err` of the payload of the panic of its
    /// destructor.
    pub(crate) fn end(mut self) -> Result<(), Caught> {
        self.0.end()
    }
}

impl<T: Unpin> Unbound<T> {
    /// Calls `work` with the value; `Err` of the payload of its panic.
    pub(crate) fn run<R>(&mut self, work: impl FnOnce(&mut T) -> R) -> Result<R, Caught> {
        self.0.run(|value| work(value.get_mut()))
    }

    /// The value, which this handle then no longer destroys.
    pub(crate) fn into_inner(mut self) -> T {
        let inner = self.0.inner.take().expect("present until it is taken");
        *Pin::into_inner(inner)
    }
}

/// The answer of [`spawn`] for a task that it destroyed at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refused;

/// Starts `task` in `place`, as an [`Unowned`] future, which is destroyed
/// as such; `life` is the life of `place`, when it exists and is not
/// stopped:
///
/// - While an [`Ending`] is held on this thread, `task` is destroyed
///   at once.
/// - Otherwise, when `life` has [`Tasks::Park`], the life keeps `task`.
/// - Otherwise `task` is spawned on the ntex runtime of this thread and
///   polled there. Each poll of `task` and its destruction run in `place`,
///   as [`Life::here`] says. A panic of a poll ends the task and is reported
///   once, at [`Boundary::Task`]; while the life of `place` exists, the
///   panic also stops it. The task holds that life weakly.
///
/// # Errors
///
/// [`Refused`] in the first case above.
pub(crate) fn spawn(
    task: Pin<Box<dyn Future<Output = ()>>>,
    place: Option<Place>,
) -> Result<(), Refused> {
    let task = Unowned::new(Bare::Ownerless, task);
    match place.as_ref().and_then(Place::life) {
        _ if ENDING.get() > 0 => {
            drop(task);
            return Err(Refused);
        }
        Some(life) if life.0.tasks == Tasks::Park => life.0.parked.borrow_mut().push(task),
        _ => {
            ntex::rt::spawn(TaskShell { task, place });
        }
    }
    Ok(())
}

/// A task that [`spawn`] spawned on the ntex runtime in `place`.
struct TaskShell {
    task: Unowned<dyn Future<Output = ()>>,
    place: Option<Place>,
}

impl Future for TaskShell {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let _running = Running::name(this.place.clone());
        match this.task.poll(cx) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(())) => {
                this.task.destroy();
                Poll::Ready(())
            }
            Err(payload) => {
                match this.place.as_ref().and_then(|place| place.inner.upgrade()) {
                    Some(life) => life.stop(Boundary::Task, payload),
                    None => report_panic(Boundary::Task, &*payload),
                }
                this.task.destroy();
                Poll::Ready(())
            }
        }
    }
}

impl Drop for TaskShell {
    fn drop(&mut self) {
        let _running = Running::name(self.place.clone());
        self.task.destroy();
    }
}

/// The one report of a panic that `boundary` stopped: an error of
/// [`crate::diag::report`] that names the boundary and the payload, when it
/// is text.
fn report_panic(boundary: Boundary, payload: &(dyn Any + Send)) {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    #[cfg(test)]
    journal::record(boundary, text);
    crate::diag::report(crate::diag::Level::Error, || match text {
        Some(text) => format!("leptos_ntex_unofficial: {}: {text}", boundary.what()),
        None => format!("leptos_ntex_unofficial: {}", boundary.what()),
    });
}

/// What [`finish`] does with the panics of the steps of its batch.
#[derive(Clone, Copy)]
enum Panics {
    /// The policy of [`finish_all`].
    Resume,
    /// Each is reported at [`Boundary::Destructor`] and none is resumed.
    Report,
}

/// Runs every step of a batch, also after an earlier step panicked, and
/// does with their panics what `panics` says. The steps run as application
/// code, under one [`app_run`](crate::routes::walk_gate::app_run) of the
/// gate of the route walks, taken before the first step and held until the
/// batch ends; a batch without steps does not take it.
fn finish<S: FnOnce()>(panics: Panics, steps: impl IntoIterator<Item = S>) {
    // Declared before `first_panic`, so that a payload kept there drops
    // under it.
    let mut batch = None;
    let unwinding = std::thread::panicking();
    let mut first_panic = None;
    for step in steps {
        batch.get_or_insert_with(crate::routes::walk_gate::app_run);
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(step)) {
            let payload = Caught::new(payload);
            match panics {
                Panics::Report => report_panic(Boundary::Destructor, &*payload),
                Panics::Resume => {
                    if first_panic.is_none() {
                        first_panic = Some(payload);
                    }
                }
            }
        }
    }
    if !unwinding && let Some(payload) = first_panic {
        payload.resume();
    }
}

/// Runs a batch of destructor steps and resumes the first of their panics.
///
/// Every step runs, even after an earlier step panicked. When the batch
/// started on a thread that was not unwinding, the first panic is resumed
/// after the last step; the payloads of later panics are dropped as
/// [`Caught`] says. When the thread was already unwinding, the payload of
/// every panic of the batch is dropped as [`Caught`] says and the existing
/// unwind continues, instead of a second panic leaving a destructor and
/// aborting the process.
pub(crate) fn finish_all<S: FnOnce()>(steps: impl IntoIterator<Item = S>) {
    finish(Panics::Resume, steps);
}

/// Destroys each of `values`, also after a destructor panicked, and resumes
/// the first panic, or reports it when the thread was unwinding. It takes
/// no [`app_run`](crate::routes::walk_gate::app_run): the application may
/// hold the values on a thread of its own.
pub(crate) fn destroy_each<T>(values: impl IntoIterator<Item = T>) {
    let destroy = |payload| {
        crate::payload::destroy(
            payload,
            || (),
            |next| report_panic(Boundary::Destructor, next),
        );
    };
    let unwinding = std::thread::panicking();
    let mut first = None;
    for value in values {
        let destroyed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value)));
        if let Err(payload) = destroyed {
            match first {
                None => first = Some(payload),
                Some(_) => destroy(payload),
            }
        }
    }
    if let Some(payload) = first {
        if !unwinding {
            std::panic::resume_unwind(payload);
        }
        report_panic(Boundary::Destructor, &*payload);
        destroy(payload);
    }
}

/// Runs a batch of destructor steps and reports their panics: every step
/// runs, even after an earlier step panicked, and each panic is reported at
/// [`Boundary::Destructor`] and leaves none of them, whether or not the
/// thread was unwinding. The payload of each such panic is then dropped as
/// [`Caught`] says.
pub(crate) fn contained<S: FnOnce()>(steps: impl IntoIterator<Item = S>) {
    finish(Panics::Report, steps);
}

/// The reports of [`report_panic`] in this process, for the specifications
/// of the crate.
#[cfg(test)]
pub(crate) mod journal {
    use super::Boundary;
    use std::{sync::Mutex, thread::ThreadId};

    /// The reports: the thread that made each, the text of its payload and
    /// its boundary.
    static REPORTS: Mutex<Vec<(ThreadId, Option<String>, Boundary)>> = Mutex::new(Vec::new());

    pub(super) fn record(boundary: Boundary, text: Option<&str>) {
        REPORTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                std::thread::current().id(),
                text.map(str::to_owned),
                boundary,
            ));
    }

    /// The boundaries of the reports of the panics whose payload is the
    /// text `payload`, in the order of the reports.
    pub(crate) fn reports_of(payload: &str) -> Vec<Boundary> {
        reports_where(|_| true, payload)
    }

    /// [`reports_of`] for the reports that `thread` made.
    pub(crate) fn reports_on(thread: ThreadId, payload: &str) -> Vec<Boundary> {
        reports_where(|made| made == thread, payload)
    }

    fn reports_where(by: impl Fn(ThreadId) -> bool, payload: &str) -> Vec<Boundary> {
        REPORTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(thread, text, _)| by(*thread) && text.as_deref() == Some(payload))
            .map(|(_, _, boundary)| *boundary)
            .collect()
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

/// A value of the application that the adapter holds: dropping it destroys
/// the value as the one step of a [`finish_all`] batch, so under the
/// [`app_run`](crate::routes::walk_gate::app_run) of the gate of the route
/// walks.
pub(crate) struct AppHeld<T>(Option<T>);

impl<T> AppHeld<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Some(value))
    }
}

impl<T> std::ops::Deref for AppHeld<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("present until it drops")
    }
}

impl<T> std::ops::DerefMut for AppHeld<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().expect("present until it drops")
    }
}

impl<T> Drop for AppHeld<T> {
    fn drop(&mut self) {
        let value = self.0.take();
        finish_all([move || drop(value)]);
    }
}

/// A future whose polls and drop end with the Owner that was current
/// when each of them began. Each poll runs under the
/// [`app_run`](crate::routes::walk_gate::app_run) of the gate of the route
/// walks, and a panic of a poll continues from it; the drop destroys the
/// future as the one step of a [`finish_all`] batch.
/// [`crate::entry::start`] runs application work that does not arrive
/// through a route in it.
pub(crate) struct OwnerContextFuture<F> {
    inner: Option<Pin<Box<F>>>,
}

impl<F> OwnerContextFuture<F> {
    pub(crate) fn new(future: F) -> Self {
        Self {
            inner: Some(Box::pin(future)),
        }
    }
}

impl<F: Future> Future for OwnerContextFuture<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let _app = crate::routes::walk_gate::app_run();
        let _restore = RestoreOwner::capture();
        self.get_mut()
            .inner
            .as_mut()
            .expect("future present until drop")
            .as_mut()
            .poll(cx)
    }
}

impl<F> Drop for OwnerContextFuture<F> {
    fn drop(&mut self) {
        let inner = self.inner.take();
        finish_all([move || {
            let _restore = RestoreOwner::capture();
            drop(inner);
        }]);
    }
}

#[cfg(test)]
#[path = "owner_specs.rs"]
mod specs;
