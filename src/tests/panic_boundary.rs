//! What a client, and another request in progress on the same worker, see
//! when application code panics while the adapter answers a request.
//!
//! Each leaf starts a server with `ntex::web::test::server`, which runs one
//! worker on a thread of its own, with the route of its case and the route
//! `/slow`. A request to `/slow`, the bystander, is in progress on that
//! worker when the request of the case is sent; it is let finish once the
//! answer to that request was read. Both are sent with `connection: close`
//! and read over TCP until the server ends the connection.
//!
//! The rows are the places where the panic begins, [`PanicCase`]. The pages
//! of `handle_response_inner` and of the routes of the `render_app_*`
//! functions get their life in one place, `crate::response::render_page`,
//! and `build_response` of `leptos_integration_utils` 0.8.8 calls the
//! `additional_context` callback and `app_fn` before the stream builder of
//! the route. So the rows of a page go through
//! `render_app_async_with_context`, whose headers wait for everything that
//! the page renders, and the rows of a panic after the headers through the
//! out-of-order stream of `render_app_to_stream_with_context`;
//! [`InnerPanic`] adds the future that `handle_response_inner` returns. A
//! server function gets its life in
//! `crate::server_fn::handlers::dispatch_server_fn`, and its response keeps
//! that life in its body, so the rows of a poll of that body that panics, and
//! of a task that panics while that body is sent, go through a server
//! function whose response streams its body.
//! The rows of [`PanicCase::BodySize`] answer with a body that a middleware
//! made, for a function called with POST, with GET and with HEAD; the
//! function of the HEAD row uses [`HeadOnly`], a protocol whose method is
//! HEAD.
//! Pruned:
//! - The in-order stream: its headers wait for the same resources as the
//!   async render does in the rows of resources before their first await,
//!   and for none after it, as the out-of-order stream.
//! - A task that the `additional_context` callback spawns, in the
//!   out-of-order stream: the loader rows of that stream report their panic
//!   at [`Boundary::Task`], as a task that `NtexExecutor` spawns does, a task
//!   of `Server::spawn` stops the life of the page as in its row of the async
//!   render, and the body of a life that another party stopped yields its
//!   error, which `crate::owner::specs`
//!   `a_value_that_a_life_holds::when_it_is_a_body` holds.
//! - The body of the shell of the file fallback after the headers: the
//!   shell gets its life in `crate::response::render_page`, as the pages
//!   do, and the reply that this function returns keeps the life in its
//!   body for pages and the shell alike, so the rows of a page after the
//!   headers stand for it.
//! - A panic in the render of a static page: `crate::tests::task_panic_scope`
//!   specifies what a cache miss gets when the view of the page, or a task
//!   spawned in its render, panics, and the fifth subject below what the
//!   application can make of that answer.
//! - The reactive scope in which the work of a request is destroyed after
//!   its life stopped: `InLife` destroys that work in one place, and
//!   `crate::owner::specs` `the_value_of_a_life` holds that scope.
//! - Whether the bystander ran on the thread of the request of the case:
//!   the server has one worker, so it did.
//!
//! A second subject is a task spawned through `NtexExecutor` or
//! `Server::spawn` whose panic no answer of a request waits for,
//! [`Detached`]: it runs on the thread of the run, on a runtime of its own,
//! and reports which boundaries reported the panic, whether a task of
//! `Server::spawn` that keeps the reactive scope of the page ran to its end
//! when the place has one, and whether the run went on to its end. A third
//! is the future that `handle_response_inner` returns for a page that
//! panics, [`InnerPanic`], polled by the fixture itself. A fourth is a task
//! of `Server::spawn` that the `additional_context` callback of such a page
//! starts and that keeps the reactive scope of the page, [`PageApp`]:
//! whether it was polled and ran to its end when the `app_fn` of the page
//! panics before the first poll of the task, and when it returns. Other
//! panics stop the scope of a request through the same transition, and
//! `crate::owner::specs` `a_value_that_a_life_holds` holds what a poll of a
//! future of a stopped life does, so they have no row of the fourth subject;
//! [`Detached::KeptAfterTheResponse`] is the one of a task of
//! `NtexExecutor` that panics while the task of `Server::spawn` waits.
//!
//! No answer waits for the tasks of [`PanicCase::FileHitExecutorTask`] and
//! [`PanicCase::FileHitServerSpawnTask`], so the fixture reads the reports
//! of those rows once [`Probe::reported`] was dropped.
//!
//! A fifth subject is the answer to such a panic by the [`Answering`] of the
//! application, [`answered`], on the stand of the first: for a page, a
//! server function that a route of the adapter dispatches, the service of a
//! server function that a handler of the application runs from
//! `get_server_fn_service` ([`OwnService`]), that service when the
//! middleware of a function that a route of the adapter dispatches runs it
//! ([`PanicCase::NestedService`]), a file that the fallback serves, and the
//! render of a page of a static route for a cache miss ([`StaticMiss`]),
//! where the view of the page panics or a task that it spawned stops the
//! render; [`two_misses`] adds two cache misses that wait for one
//! generation. The rows of that service go through each place where its
//! application code runs: the `layer` and the `run` of a middleware, the
//! function, the `size` of the body of its response, a poll of that body
//! after the headers and a poll of that body while the handler reads it
//! before it answers; two rows have no panic, a body of its response that
//! yields an error after the headers, and one that yields an error while
//! the handler reads it before it answers. The rows of the function of the
//! service also set its `ResponseOptions` before the panic ([`Options`]),
//! which the handler of the application applies to a response that
//! `PanicResponse::is_answer` does not take for the answer to a panic, and
//! which the dispatch of the adapter applies to the response of its
//! function. Pruned:
//! - The panic responses whose body panics, for the other places than a
//!   page: the adapter answers each place with the panic response from one
//!   function, `crate::entry::Refusal::response`, which also puts the body
//!   of that response inside its boundary.
//! - The other places of the first subject: each answers its panic through
//!   that one function.
//!
//! The reports that a leaf reads are those that the worker of its server
//! made, so that the leaves that panic with one payload do not read the
//! reports of each other.

use super::*;
use crate::owner::{
    Boundary,
    journal::{reports_of, reports_on},
};
use leptos_router::Method;
use lets_expect::*;
use ntex::web::{self, App, HttpRequest, HttpResponse, Route};
use server_fn::{ServerFn, codec::TextStream};
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use support::{
    http::Call,
    wire::{self, Framing, Version},
};

/// Where the panic of a row begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanicCase {
    /// The `app_fn` of an async render.
    AppFn,
    /// The `additional_context` callback of an async render.
    AdditionalContext,
    /// The loader of a resource under `<Suspense>`, before its first
    /// await, in an async render.
    SuspenseBeforeAwait,
    /// The loader of a resource under `<Suspense>`, after its first await,
    /// in an async render.
    SuspenseAfterAwait,
    /// The loader of a resource under `<Suspense>`, in an out-of-order
    /// stream, once the client has read the first bytes of the answer.
    SuspenseAfterAwaitOutOfOrder,
    /// The loader of a blocking resource, after its first await, in an
    /// out-of-order stream.
    BlockingResourceAfterAwait,
    /// The future of a `<Suspense>`, in an out-of-order stream, once the
    /// client has read the first bytes of the answer.
    BodyChunkAfterHeaders,
    /// An `on_cleanup` hook that the `additional_context` callback of an
    /// async render registers.
    CleanupHook,
    /// The body of a server function.
    ServerFnBody,
    /// A poll of the body of the response of a server function that
    /// streams its body, once the client has read the first bytes of the
    /// answer.
    ServerFnStreamBody,
    /// The `run` of a server-function middleware.
    MiddlewareRun,
    /// The `layer` of a server-function middleware, which wraps the
    /// function before it runs.
    MiddlewareLayer,
    /// The `size` of the body of the response that a server-function middleware
    /// answers with in place of a function called with this method.
    BodySize(Verb),
    /// The shell of `file_and_error_handler_with_context` for a path
    /// without a file.
    FallbackShell,
    /// The `additional_context` callback of
    /// `file_and_error_handler_with_context` for a file that it serves.
    FileHitContext,
    /// A task that the `additional_context` callback of an async render
    /// spawns through `Server::spawn`, while the render waits for it.
    ServerSpawnTask,
    /// A task that the `additional_context` callback of an async render
    /// spawns through `leptos::task::spawn_local`, while the render waits
    /// for a future that nothing completes.
    ExecutorTask,
    /// A task that a server function spawns through
    /// `leptos::task::spawn_local`, while the function waits for a future
    /// that nothing completes.
    ServerFnExecutorTask,
    /// A task that the `additional_context` callback of
    /// `file_and_error_handler_with_context` spawns through
    /// `leptos::task::spawn_local` for a file that it serves.
    FileHitExecutorTask,
    /// A task that a server function spawns through `Server::spawn`, while
    /// the function waits for a future that nothing completes.
    ServerFnServerSpawnTask,
    /// A task that a server function whose response streams its body
    /// spawns through `leptos::task::spawn_local`, once the client has read
    /// the first bytes of the answer; the body ends when the task ends.
    ServerFnStreamExecutorTask,
    /// A task that a server function whose response streams its body
    /// spawns through `Server::spawn`, once the client has read the first
    /// bytes of the answer; the body ends when the task ends.
    ServerFnStreamServerSpawnTask,
    /// A task that the `additional_context` callback of
    /// `file_and_error_handler_with_context` spawns through `Server::spawn`
    /// for a file that it serves.
    FileHitServerSpawnTask,
    /// The service of a server function that a handler of the application
    /// runs from `get_server_fn_service`, where [`OwnService`] says.
    OwnService(OwnService),
    /// The function of the service that the middleware of a server
    /// function, which a route of the adapter dispatches, runs from
    /// `get_server_fn_service` in place of that function, after it set its
    /// `ResponseOptions` as [`Options`] says.
    NestedService(Options),
    /// The render of a page of a static route for a cache miss, where
    /// [`StaticMiss`] says.
    StaticMiss(StaticMiss),
}

/// What the function of a service sets in the `ResponseOptions` of its
/// context before it panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Options {
    /// Nothing.
    Untouched,
    /// The status `201`.
    Status,
    /// The header field [`BEFORE_THE_PANIC`].
    Header,
}

/// The header field that [`Options::Header`] sets.
const BEFORE_THE_PANIC: &str = "x-before-the-panic";

/// Where the render of a page of a static route for a cache miss panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StaticMiss {
    /// The view of the page.
    View,
    /// A task that the view spawns through `leptos::task::spawn_local`,
    /// after its first await, while the page waits for a future that
    /// nothing completes: the panic stops the scope of the render.
    Task,
    /// That task, once a second cache miss of the page waits for the same
    /// generation.
    TaskOnceTwoMissesWait,
}

/// Where the application code of the service of a server function that a
/// handler of the application runs from `get_server_fn_service` panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnService {
    /// The function, after it set its `ResponseOptions` as [`Options`]
    /// says; the handler applies them to the response of the service, as the
    /// documentation of `get_server_fn_service` says.
    Function(Options),
    /// The `layer` of a server-function middleware of the function.
    MiddlewareLayer,
    /// The `run` of a server-function middleware of the function.
    MiddlewareRun,
    /// The `size` of the body of the response that a server-function
    /// middleware answers with in place of the function.
    BodySize,
    /// A poll of the body of the response of a function that streams its
    /// body, once the client has read the first bytes of the answer.
    BodyAfterHeaders,
    /// No panic: the body of the response of a function that streams its
    /// body yields an error, once the client has read the first bytes of the
    /// answer.
    BodyErrorAfterHeaders,
    /// No panic: the body of the response of a function that streams its
    /// body yields an error after its first chunk, and the handler reads
    /// that body itself before it answers with `502`.
    BodyErrorReadByTheHandler,
    /// A poll of the body of the response of a function that streams its
    /// body, after its first chunk, while the handler reads that body itself
    /// before it answers with `502`.
    BodyReadByTheHandler,
}

/// What the application registers with `App::with_config` to answer the panic of
/// a request, as [`crate::PanicResponse`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answering {
    /// Nothing.
    Default,
    /// A response with the status `418` and the body `teapot`.
    Teapot,
    /// A function that panics.
    Panics,
    /// A response with the status `418` whose body panics in its `size`.
    BodySizePanics,
    /// A response with the status `418` whose body yields a chunk and
    /// panics once the client has read the first bytes of the answer.
    BodyPanicsAfterHeaders,
}

impl Answering {
    /// The payload of the panics of the panic response.
    fn payload(self) -> String {
        format!("panic response: {self:?}")
    }
}

/// The method of the requests that call a server function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Get,
    Post,
    Head,
}

impl PanicCase {
    /// The payload of the panic of the row.
    fn payload(self) -> String {
        format!("panic boundary: {self:?}")
    }
}

/// What a client read from a connection that carried one request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// A whole response with this status.
    Status(u16),
    /// Bytes that are not a whole response, then the end of the
    /// connection: a response whose body ended early.
    Truncated,
    /// Bytes that are not a whole response, then neither more bytes nor the
    /// end of the connection within the wait of the leaf: a response whose
    /// body stalled.
    Stalled,
    /// The end of the connection without a byte.
    Disconnected,
    /// Nothing within the wait of the leaf.
    Timeout,
    /// A second status line inside the bytes: another response put into
    /// the one that began.
    Spliced,
}

/// What a leaf observes.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// The answer to the request of the case.
    own: Answer,
    /// The answer to the bystander.
    bystander: Answer,
    /// The boundaries at which the adapter reported the panic of the case.
    reports: Vec<Boundary>,
    /// The runs of the `on_cleanup` hook of the request of the case, once
    /// the bystander was answered.
    cleanups: usize,
}

/// The values that the routes of a leaf share with it.
#[derive(Clone)]
struct Probe {
    case: PanicCase,
    answering: Answering,
    cleanups: Arc<AtomicUsize>,
    /// The calls of the panic response.
    calls: Arc<AtomicUsize>,
    /// Told the thread of the worker when the bystander has reached its
    /// handler.
    started: Arc<Mutex<mpsc::Sender<std::thread::ThreadId>>>,
    /// Lets the bystander finish.
    release: Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
    /// Ready when the client has read the first bytes of the answer to the
    /// request of the case.
    read: ReadSignal,
    /// The runtime of the static route of a [`PanicCase::StaticMiss`].
    static_runtime: Arc<crate::static_routes::StaticRuntime>,
    /// Dropped after the report of the panic of a case that no answer waits
    /// for: [`PanicCase::FileHitExecutorTask`] drops it when its task is
    /// destroyed, and [`PanicCase::FileHitServerSpawnTask`] when the scope
    /// that its task keeps ends.
    reported: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
}

/// A future that polls `task` and holds `alive` until it is destroyed: a
/// panic of `task` unwinds out of a poll without dropping `alive`.
struct HoldsUntilDestroyed<F> {
    task: std::pin::Pin<Box<F>>,
    _alive: Option<futures::channel::oneshot::Sender<()>>,
}

impl<F: std::future::Future<Output = ()>> std::future::Future for HoldsUntilDestroyed<F> {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        self.get_mut().task.as_mut().poll(cx)
    }
}

/// See [`Probe::read`].
type ReadSignal = futures::future::Shared<futures::channel::oneshot::Receiver<()>>;

/// Panics with the payload of `case`, without the panic hook: the panics
/// of the rows begin on the worker of the server, whose output libtest
/// captures with the output of the leaf.
fn fail<T>(case: PanicCase) -> T {
    fail_with(case.payload())
}

/// Panics with `payload`, as [`fail`] does.
fn fail_with<T>(payload: String) -> T {
    std::panic::resume_unwind(Box::new(payload))
}

/// A future that is pending once, waking its task, and then ready.
async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(move |cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await
}

impl Probe {
    /// The `additional_context` callback of the case: it registers the
    /// `on_cleanup` hook of the request, and then does what the case needs
    /// of it.
    fn context(&self) -> impl Fn() + Clone + Send + 'static {
        let probe = self.clone();
        move || {
            let case = probe.case;
            let cleanups = probe.cleanups.clone();
            let reported = match case {
                PanicCase::FileHitServerSpawnTask => probe.reported.lock().unwrap().take(),
                _ => None,
            };
            on_cleanup(move || {
                cleanups.fetch_add(1, Ordering::SeqCst);
                drop(reported);
                if case == PanicCase::CleanupHook {
                    fail::<()>(case);
                }
            });
            provide_context(Case(case));
            match case {
                PanicCase::AdditionalContext | PanicCase::FileHitContext => fail::<()>(case),
                PanicCase::ServerFnStreamBody
                | PanicCase::ServerFnStreamExecutorTask
                | PanicCase::ServerFnStreamServerSpawnTask => {
                    provide_context(FirstBytesRead(probe.read.clone()));
                }
                PanicCase::ServerSpawnTask => {
                    use server_fn::server::Server;
                    let (finished, waiting) = futures::channel::oneshot::channel::<()>();
                    provide_context(Waiting(Arc::new(Mutex::new(Some(waiting)))));
                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
                        let _finished = finished;
                        yield_once().await;
                        fail::<()>(case);
                    })
                    .expect("the backend spawns the task");
                }
                PanicCase::ExecutorTask => leptos::task::spawn_local(async move {
                    yield_once().await;
                    fail::<()>(case);
                }),
                PanicCase::FileHitExecutorTask => {
                    let alive = probe.reported.lock().unwrap().take();
                    leptos::task::spawn_local(HoldsUntilDestroyed {
                        task: Box::pin(async move {
                            yield_once().await;
                            fail::<()>(case);
                        }),
                        _alive: alive,
                    });
                }
                PanicCase::FileHitServerSpawnTask => {
                    use server_fn::server::Server;
                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
                        yield_once().await;
                        fail::<()>(case);
                    })
                    .expect("the backend spawns the task");
                }
                _ => {}
            }
        }
    }
}

impl Probe {
    /// The panic response that the application registers for the leaf, by
    /// its [`Answering`]; it counts its calls in [`Probe::calls`].
    fn panic_response(&self) -> Option<crate::PanicResponse> {
        use futures::StreamExt;
        let answering = self.answering;
        if answering == Answering::Default {
            return None;
        }
        let calls = self.calls.clone();
        let read = self.read.clone();
        Some(crate::PanicResponse::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            let mut teapot = HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT);
            match answering {
                Answering::Default | Answering::Teapot => teapot.body("teapot"),
                Answering::Panics => fail_with(answering.payload()),
                Answering::BodySizePanics => teapot.body(ntex::http::body::Body::from_message(
                    SizePanics(answering.payload()),
                )),
                Answering::BodyPanicsAfterHeaders => {
                    let read = read.clone();
                    teapot.streaming(Box::pin(
                        futures::stream::once(async {
                            Ok::<_, std::io::Error>(ntex::util::Bytes::from_static(b"teapot"))
                        })
                        .chain(futures::stream::once(async move {
                            let _ = read.await;
                            fail_with::<Result<ntex::util::Bytes, std::io::Error>>(
                                answering.payload(),
                            )
                        })),
                    ))
                }
            }
        }))
    }
}

/// The case of the leaf, in the context of the code of the case.
#[derive(Clone, Copy)]
struct Case(PanicCase);

impl PanicCase {
    /// What the function of the service of the case sets in its
    /// `ResponseOptions` before it panics.
    fn options(self) -> Options {
        match self {
            PanicCase::OwnService(OwnService::Function(options))
            | PanicCase::NestedService(options) => options,
            _ => Options::Untouched,
        }
    }
}

/// What the page of [`PanicCase::ServerSpawnTask`] waits for: the end of the
/// task.
#[derive(Clone)]
struct Waiting(Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>);

/// What the task of a streaming server function waits for before it
/// panics: [`Probe::read`].
#[derive(Clone)]
struct FirstBytesRead(ReadSignal);

/// How long the panic of a case waits.
#[derive(Clone)]
enum Until {
    /// It does not wait.
    Now,
    /// For one turn of the runtime.
    Yielded,
    /// Until the client has read the first bytes of the answer.
    Read(ReadSignal),
}

impl Until {
    async fn come(self) {
        match self {
            Self::Now => {}
            Self::Yielded => yield_once().await,
            Self::Read(read) => {
                let _ = read.await;
            }
        }
    }
}

/// The loader of the resource of a case.
async fn load(case: PanicCase, until: Until) -> u8 {
    until.come().await;
    fail(case)
}

/// The page of a rendered case.
fn page(probe: &Probe) -> AnyView {
    let case = probe.case;
    match case {
        PanicCase::AppFn | PanicCase::FallbackShell => fail(case),
        PanicCase::SuspenseBeforeAwait => {
            let loaded = Resource::new(|| (), move |_| load(case, Until::Now));
            view! { <Suspense fallback=|| "loading">{move || Suspend::new(async move { loaded.await })}</Suspense> }.into_any()
        }
        PanicCase::SuspenseAfterAwait => {
            let loaded = Resource::new(|| (), move |_| load(case, Until::Yielded));
            view! { <Suspense fallback=|| "loading">{move || Suspend::new(async move { loaded.await })}</Suspense> }.into_any()
        }
        PanicCase::SuspenseAfterAwaitOutOfOrder => {
            let read = probe.read.clone();
            let loaded = Resource::new(|| (), move |_| load(case, Until::Read(read.clone())));
            view! { <Suspense fallback=|| "loading">{move || Suspend::new(async move { loaded.await })}</Suspense> }.into_any()
        }
        PanicCase::BlockingResourceAfterAwait => {
            let loaded = Resource::new_blocking(|| (), move |_| load(case, Until::Yielded));
            view! { <Suspense fallback=|| "loading">{move || Suspend::new(async move { loaded.await })}</Suspense> }.into_any()
        }
        PanicCase::BodyChunkAfterHeaders => {
            let read = probe.read.clone();
            view! {
                <Suspense fallback=|| "loading">
                    {move || {
                        let until = Until::Read(read.clone());
                        Suspend::new(async move {
                            until.come().await;
                            fail::<u8>(case)
                        })
                    }}
                </Suspense>
            }
            .into_any()
        }
        PanicCase::ServerSpawnTask => {
            let waiting = expect_context::<Waiting>();
            view! {
                <Suspense fallback=|| "loading">
                    {move || {
                        let waiting = waiting.0.lock().unwrap().take();
                        Suspend::new(async move {
                            if let Some(waiting) = waiting {
                                let _ = waiting.await;
                            }
                            "done"
                        })
                    }}
                </Suspense>
            }
            .into_any()
        }
        PanicCase::ExecutorTask => view! {
            <Suspense fallback=|| "loading">
                {move || Suspend::new(async move {
                    futures::future::pending::<()>().await;
                    "never"
                })}
            </Suspense>
        }
        .into_any(),
        _ => view! { <p>"page"</p> }.into_any(),
    }
}

#[server(name = PanicBoundaryBody, prefix = "/panic_boundary", endpoint = "body", server = crate::NtexServerFnBackend)]
async fn panic_boundary_body() -> Result<(), ServerFnError> {
    fail(PanicCase::ServerFnBody)
}

#[server(name = PanicBoundaryTask, prefix = "/panic_boundary", endpoint = "task", server = crate::NtexServerFnBackend)]
async fn panic_boundary_task() -> Result<(), ServerFnError> {
    let case = PanicCase::ServerFnExecutorTask;
    leptos::task::spawn_local(async move {
        yield_once().await;
        fail::<()>(case);
    });
    futures::future::pending::<()>().await;
    Ok(())
}

#[server(name = PanicBoundaryKept, prefix = "/panic_boundary", endpoint = "kept", server = crate::NtexServerFnBackend)]
async fn panic_boundary_kept() -> Result<(), ServerFnError> {
    use server_fn::server::Server;
    let case = PanicCase::ServerFnServerSpawnTask;
    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
        yield_once().await;
        fail::<()>(case);
    })
    .expect("the backend spawns the task");
    futures::future::pending::<()>().await;
    Ok(())
}

/// The body of a streaming server function: one chunk, and then its end
/// once `ended` is ready, which the drop of its sender makes it.
fn first_chunk_until(ended: futures::channel::oneshot::Receiver<()>) -> TextStream {
    use futures::StreamExt;
    TextStream::from(
        futures::stream::once(async { "first".to_owned() }).chain(
            futures::stream::once(async move {
                let _ = ended.await;
            })
            .filter_map(|()| async { None::<String> }),
        ),
    )
}

#[server(name = PanicBoundaryStreamBody, prefix = "/panic_boundary", endpoint = "stream_body", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_boundary_stream_body() -> Result<TextStream, ServerFnError> {
    use futures::StreamExt;
    let case = PanicCase::ServerFnStreamBody;
    let FirstBytesRead(read) = expect_context();
    Ok(TextStream::from(
        futures::stream::once(async { "first".to_owned() }).chain(futures::stream::once(
            async move {
                let _ = read.await;
                fail::<String>(case)
            },
        )),
    ))
}

#[server(name = PanicBoundaryStreamTask, prefix = "/panic_boundary", endpoint = "stream_task", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_boundary_stream_task() -> Result<TextStream, ServerFnError> {
    let case = PanicCase::ServerFnStreamExecutorTask;
    let FirstBytesRead(read) = expect_context();
    let (alive, ended) = futures::channel::oneshot::channel::<()>();
    leptos::task::spawn_local(async move {
        let _alive = alive;
        let _ = read.await;
        fail::<()>(case);
    });
    Ok(first_chunk_until(ended))
}

#[server(name = PanicBoundaryStreamKept, prefix = "/panic_boundary", endpoint = "stream_kept", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_boundary_stream_kept() -> Result<TextStream, ServerFnError> {
    use server_fn::server::Server;
    let case = PanicCase::ServerFnStreamServerSpawnTask;
    let FirstBytesRead(read) = expect_context();
    let (alive, ended) = futures::channel::oneshot::channel::<()>();
    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
        let _alive = alive;
        let _ = read.await;
        fail::<()>(case);
    })
    .expect("the backend spawns the task");
    Ok(first_chunk_until(ended))
}

#[server(name = PanicBoundaryRun, prefix = "/panic_boundary", endpoint = "run", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::MiddlewareRun))]
async fn panic_boundary_run() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicBoundaryLayer, prefix = "/panic_boundary", endpoint = "layer", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::MiddlewareLayer))]
async fn panic_boundary_layer() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicBoundarySizePost, prefix = "/panic_boundary", endpoint = "size_post", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::BodySize(Verb::Post)))]
async fn panic_boundary_size_post() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicBoundarySizeGet, prefix = "/panic_boundary", endpoint = "size_get", input = server_fn::codec::GetUrl, server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::BodySize(Verb::Get)))]
async fn panic_boundary_size_get() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicBoundarySizeHead, prefix = "/panic_boundary", endpoint = "size_head", protocol = HeadOnly, server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::BodySize(Verb::Head)))]
async fn panic_boundary_size_head() -> Result<(), ServerFnError> {
    Ok(())
}

/// Sets the `ResponseOptions` of its context as the [`Case`] of its context
/// says, and panics with the payload of that case.
#[server(name = PanicResponseFunction, prefix = "/panic_response", endpoint = "function", server = crate::NtexServerFnBackend)]
async fn panic_response_function() -> Result<(), ServerFnError> {
    let Case(case) = expect_context();
    let options = expect_context::<crate::ResponseOptions>();
    match case.options() {
        Options::Untouched => {}
        Options::Status => options.set_status(ntex::http::StatusCode::CREATED),
        Options::Header => options.insert_header(
            ntex::http::header::HeaderName::from_static(BEFORE_THE_PANIC),
            ntex::http::header::HeaderValue::from_static("set"),
        ),
    }
    fail(case)
}

/// Its middleware answers with the response of the service of
/// [`PanicResponseFunction`] from `get_server_fn_service`.
#[server(name = PanicBoundaryNested, prefix = "/panic_boundary", endpoint = "nested", server = crate::NtexServerFnBackend)]
#[middleware(RunsTheFunction)]
async fn panic_boundary_nested() -> Result<(), ServerFnError> {
    Ok(())
}

/// A server-function middleware whose service answers with the response of
/// the service of [`PanicResponseFunction`] from `get_server_fn_service`,
/// for the request of the function that it wraps.
struct RunsTheFunction;

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse>
    for RunsTheFunction
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, RunsTheFunction)
    }
}

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse>
    for RunsTheFunction
{
    fn run(
        &mut self,
        req: crate::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::NtexServerResponse> + Send>>
    {
        crate::get_server_fn_service(PanicResponseFunction::PATH, &ntex::http::Method::POST)
            .expect("the function is registered")
            .run(req)
    }
}

/// Streams `first`, and then an error once the client has read the first
/// bytes of the answer.
#[server(name = PanicResponseFailingStream, prefix = "/panic_response", endpoint = "failing", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_response_failing_stream() -> Result<TextStream, ServerFnError> {
    use futures::StreamExt;
    let FirstBytesRead(read) = expect_context();
    Ok(TextStream::new(
        futures::stream::once(async { Ok("first".to_owned()) }).chain(futures::stream::once(
            async move {
                let _ = read.await;
                Err(ServerFnError::new("the stream fails"))
            },
        )),
    ))
}

#[server(name = PanicResponseLayer, prefix = "/panic_response", endpoint = "layer", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::OwnService(OwnService::MiddlewareLayer)))]
async fn panic_response_layer() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicResponseRun, prefix = "/panic_response", endpoint = "run", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::OwnService(OwnService::MiddlewareRun)))]
async fn panic_response_run() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicResponseSize, prefix = "/panic_response", endpoint = "size", server = crate::NtexServerFnBackend)]
#[middleware(Panics(PanicCase::OwnService(OwnService::BodySize)))]
async fn panic_response_size() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(name = PanicResponseStream, prefix = "/panic_response", endpoint = "stream", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_response_stream() -> Result<TextStream, ServerFnError> {
    use futures::StreamExt;
    let case = PanicCase::OwnService(OwnService::BodyAfterHeaders);
    let FirstBytesRead(read) = expect_context();
    Ok(TextStream::from(
        futures::stream::once(async { "first".to_owned() }).chain(futures::stream::once(
            async move {
                let _ = read.await;
                fail::<String>(case)
            },
        )),
    ))
}

/// Streams `first`, and then panics.
#[server(name = PanicResponsePanickingAtOnce, prefix = "/panic_response", endpoint = "panicking_at_once", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_response_panicking_at_once() -> Result<TextStream, ServerFnError> {
    use futures::StreamExt;
    let case = PanicCase::OwnService(OwnService::BodyReadByTheHandler);
    Ok(TextStream::from(
        futures::stream::once(async { "first".to_owned() })
            .chain(futures::stream::once(async move { fail::<String>(case) })),
    ))
}

/// Streams `first`, and then an error.
#[server(name = PanicResponseFailingAtOnce, prefix = "/panic_response", endpoint = "failing_at_once", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn panic_response_failing_at_once() -> Result<TextStream, ServerFnError> {
    Ok(TextStream::new(futures::stream::iter([
        Ok("first".to_owned()),
        Err(ServerFnError::new("the stream fails")),
    ])))
}

/// The handler of an application that runs the service of the server
/// function at the path of the request from `get_server_fn_service`, under
/// an Owner of its own whose context holds the [`FirstBytesRead`] of
/// `probe`, the [`Case`] of the leaf and `ResponseOptions`, and answers with
/// the response of that service. As the documentation of
/// `get_server_fn_service` says, it applies the status and the header fields
/// of those `ResponseOptions` to that response, unless
/// `PanicResponse::is_answer` takes it for the answer to a panic. For
/// [`OwnService::BodyErrorReadByTheHandler`] and
/// [`OwnService::BodyReadByTheHandler`] it reads the body of that response
/// to its end or its first error, and answers with `502` instead.
async fn own_service(
    probe: Probe,
    req: HttpRequest,
    payload: ntex::web::types::Payload,
) -> HttpResponse {
    let owner = Owner::new();
    let options = crate::ResponseOptions::default();
    owner.with(|| {
        provide_context(FirstBytesRead(probe.read.clone()));
        provide_context(Case(probe.case));
        provide_context(options.clone());
    });
    let mut service =
        crate::get_server_fn_service(req.path(), req.method()).expect("the function is registered");
    let request = crate::NtexRequest::from((req, payload.into_inner()));
    let mut response = owner
        .with(|| leptos::reactive::computed::ScopedFuture::new(service.run(request)))
        .await
        .take();
    if matches!(
        probe.case,
        PanicCase::OwnService(
            OwnService::BodyErrorReadByTheHandler | OwnService::BodyReadByTheHandler
        )
    ) {
        use ntex::http::body::MessageBody;
        let mut body = response.take_body();
        while let Some(Ok(_)) = std::future::poll_fn(|cx| body.poll_next_chunk(cx)).await {}
        return HttpResponse::BadGateway().build();
    }
    if crate::PanicResponse::is_answer(&response) {
        return response;
    }
    let parts = options.snapshot().unwrap_or_default();
    if let Some(status) = parts.status {
        *response.status_mut() = status;
    }
    for (name, value) in &parts.headers {
        response.headers_mut().insert(name.clone(), value.clone());
    }
    response
}

/// The app of a [`PanicCase::StaticMiss`]: the page `/s` of a static route.
#[component]
fn StaticPageApp(probe: Probe) -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route
                    path=path!("/s")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=move || static_page(&probe)
                />
            </Routes>
        </Router>
    }
}

/// The page of a [`PanicCase::StaticMiss`].
fn static_page(probe: &Probe) -> AnyView {
    let PanicCase::StaticMiss(place) = probe.case else {
        unreachable!("only the rows of a cache miss render the static page")
    };
    let case = probe.case;
    match place {
        StaticMiss::View => fail::<()>(case),
        StaticMiss::Task => leptos::task::spawn_local(async move {
            yield_once().await;
            fail::<()>(case);
        }),
        StaticMiss::TaskOnceTwoMissesWait => {
            let runtime = probe.static_runtime.clone();
            leptos::task::spawn_local(async move {
                runtime.until_waiting_callers(2).await;
                fail::<()>(case);
            });
        }
    }
    view! {
        <Suspense fallback=|| "loading">
            {move || Suspend::new(async move {
                futures::future::pending::<()>().await;
                "never"
            })}
        </Suspense>
    }
    .into_any()
}

/// A protocol whose requests use HEAD. Its function does not run in the
/// rows: their middleware answers in its place.
struct HeadOnly;

impl<Input, Output, Client, Server, E> server_fn::Protocol<Input, Output, Client, Server, E>
    for HeadOnly
where
    Client: server_fn::client::Client<E>,
    Server: server_fn::server::Server<E>,
    E: server_fn::error::FromServerFnError + Send,
{
    const METHOD: ntex::http::Method = ntex::http::Method::HEAD;

    fn run_server<F, Fut>(
        _: Server::Request,
        _: F,
    ) -> impl std::future::Future<Output = Result<Server::Response, E>> + Send
    where
        F: Fn(Input) -> Fut + Send,
        Fut: std::future::Future<Output = Result<Output, E>> + Send,
    {
        std::future::ready(Err(E::from_server_fn_error(
            server_fn::error::ServerFnErrorErr::ServerError(
                "the middleware answers in place of the function".to_owned(),
            ),
        )))
    }

    fn run_client(
        _: &str,
        _: Input,
    ) -> impl std::future::Future<Output = Result<Output, E>> + Send {
        let refused = E::from_server_fn_error(server_fn::error::ServerFnErrorErr::Request(
            "no client in these rows".to_owned(),
        ));
        async move { Err(refused) }
    }
}

/// A body whose `size` panics with its payload, and which has no chunks.
struct SizePanics(String);

impl ntex::http::body::MessageBody for SizePanics {
    fn size(&self) -> ntex::http::body::BodySize {
        fail_with(self.0.clone())
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        std::task::Poll::Ready(None)
    }
}

/// A server-function middleware that panics where its case says: in
/// `layer`, or in the `run` of the service that `layer` makes, or, for
/// [`PanicCase::BodySize`], whose service answers with a [`SizePanics`]
/// body in place of the function.
struct Panics(PanicCase);

struct PanicsInRun(PanicCase);

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse> for PanicsInRun {
    fn run(
        &mut self,
        _: crate::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = crate::NtexServerResponse> + Send>>
    {
        match self.0 {
            case @ (PanicCase::BodySize(_) | PanicCase::OwnService(OwnService::BodySize)) => {
                Box::pin(async move {
                    crate::NtexServerResponse::from(HttpResponse::Ok().body(
                        ntex::http::body::Body::from_message(SizePanics(case.payload())),
                    ))
                })
            }
            case => fail(case),
        }
    }
}

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse> for Panics {
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        match self.0 {
            PanicCase::MiddlewareLayer | PanicCase::OwnService(OwnService::MiddlewareLayer) => {
                fail(self.0)
            }
            case => server_fn::middleware::BoxedService::new(inner.ser, PanicsInRun(case)),
        }
    }
}

/// The path of the route of `case`, the route, and the target of its
/// request.
fn route_of(probe: &Probe) -> (&'static str, Route<()>, String) {
    let case = probe.case;
    let context = probe.context();
    match case {
        PanicCase::AppFn
        | PanicCase::AdditionalContext
        | PanicCase::SuspenseBeforeAwait
        | PanicCase::SuspenseAfterAwait
        | PanicCase::CleanupHook
        | PanicCase::ServerSpawnTask
        | PanicCase::ExecutorTask => (
            "/page",
            crate::render_app_async_with_context(
                context,
                {
                    let probe = probe.clone();
                    move || page(&probe)
                },
                Method::Get,
            ),
            "/page".to_owned(),
        ),
        PanicCase::SuspenseAfterAwaitOutOfOrder
        | PanicCase::BlockingResourceAfterAwait
        | PanicCase::BodyChunkAfterHeaders => (
            "/page",
            crate::render_app_to_stream_with_context(
                context,
                {
                    let probe = probe.clone();
                    move || page(&probe)
                },
                Method::Get,
            ),
            "/page".to_owned(),
        ),
        PanicCase::ServerFnBody
        | PanicCase::ServerFnStreamBody
        | PanicCase::ServerFnExecutorTask
        | PanicCase::ServerFnServerSpawnTask
        | PanicCase::ServerFnStreamExecutorTask
        | PanicCase::ServerFnStreamServerSpawnTask
        | PanicCase::MiddlewareRun
        | PanicCase::MiddlewareLayer
        | PanicCase::BodySize(_)
        | PanicCase::NestedService(_) => {
            let path = match case {
                PanicCase::ServerFnBody => PanicBoundaryBody::PATH,
                PanicCase::ServerFnStreamBody => PanicBoundaryStreamBody::PATH,
                PanicCase::ServerFnExecutorTask => PanicBoundaryTask::PATH,
                PanicCase::ServerFnServerSpawnTask => PanicBoundaryKept::PATH,
                PanicCase::ServerFnStreamExecutorTask => PanicBoundaryStreamTask::PATH,
                PanicCase::ServerFnStreamServerSpawnTask => PanicBoundaryStreamKept::PATH,
                PanicCase::MiddlewareRun => PanicBoundaryRun::PATH,
                PanicCase::BodySize(Verb::Post) => PanicBoundarySizePost::PATH,
                PanicCase::BodySize(Verb::Get) => PanicBoundarySizeGet::PATH,
                PanicCase::BodySize(Verb::Head) => PanicBoundarySizeHead::PATH,
                PanicCase::NestedService(_) => PanicBoundaryNested::PATH,
                _ => PanicBoundaryLayer::PATH,
            };
            (
                "/panic_boundary/{tail}*",
                crate::handle_server_fns_with_context(context),
                path.to_owned(),
            )
        }
        PanicCase::FallbackShell
        | PanicCase::FileHitContext
        | PanicCase::FileHitExecutorTask
        | PanicCase::FileHitServerSpawnTask => (
            "/{tail}*",
            crate::file_and_error_handler_with_context(context, {
                let probe = probe.clone();
                move |_| page(&probe)
            }),
            match case {
                PanicCase::FileHitContext
                | PanicCase::FileHitExecutorTask
                | PanicCase::FileHitServerSpawnTask => "/hello.txt".to_owned(),
                _ => "/missing.txt".to_owned(),
            },
        ),
        PanicCase::OwnService(place) => {
            let path = match place {
                OwnService::Function(_) => PanicResponseFunction::PATH,
                OwnService::MiddlewareLayer => PanicResponseLayer::PATH,
                OwnService::MiddlewareRun => PanicResponseRun::PATH,
                OwnService::BodySize => PanicResponseSize::PATH,
                OwnService::BodyAfterHeaders => PanicResponseStream::PATH,
                OwnService::BodyErrorAfterHeaders => PanicResponseFailingStream::PATH,
                OwnService::BodyErrorReadByTheHandler => PanicResponseFailingAtOnce::PATH,
                OwnService::BodyReadByTheHandler => PanicResponsePanickingAtOnce::PATH,
            };
            let probe = probe.clone();
            (
                "/panic_response/{tail}*",
                web::post().to(
                    move |req: HttpRequest, payload: ntex::web::types::Payload| {
                        own_service(probe.clone(), req, payload)
                    },
                ),
                path.to_owned(),
            )
        }
        PanicCase::StaticMiss(_) => (
            "/s",
            crate::static_routes::handle_static_route(
                Method::Get,
                crate::environment::AppContext::new(context),
                {
                    let probe = probe.clone();
                    move || view! { <StaticPageApp probe=probe.clone() /> }
                },
                Vec::new(),
                probe.static_runtime.clone(),
            )
            .into_route(),
            "/s".to_owned(),
        ),
    }
}

/// The wait for one answer: a quarter of the step deadline, so that two
/// waits that end without an answer stay within the limit of the run.
fn wait() -> Duration {
    super::step_deadline() / 4
}

/// Sends `call` with `connection: close` on a new connection to `address`
/// and returns the connection.
#[allow(
    clippy::disallowed_methods,
    reason = "the answer tells a connection that sends nothing within the wait from one that ends, and a read of support::wire::TcpPeer fails the leaf at its timeout"
)]
fn send(address: SocketAddr, call: &Call) -> TcpStream {
    let mut socket = TcpStream::connect(address).expect("the server accepts a connection");
    socket.set_read_timeout(Some(wait())).unwrap();
    socket
        .write_all(&wire::request(
            call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the server takes the request");
    socket
}

/// Reads `socket` until the server ends the connection, calls `first` once
/// the first bytes have come, and returns what the bytes are as the answer
/// to `call`.
fn answer(socket: TcpStream, call: &Call, first: impl FnOnce()) -> Answer {
    answer_and_body(socket, call, first).0
}

/// [`answer`], with the head of a whole response, and its body when it has
/// one.
fn answer_and_body(
    mut socket: TcpStream,
    call: &Call,
    first: impl FnOnce(),
) -> (Answer, Option<Vec<u8>>, Option<support::http::Head>) {
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let mut first = Some(first);
    let timed_out = loop {
        match socket.read(&mut buffer) {
            Ok(0) => break false,
            Ok(count) => {
                bytes.extend_from_slice(&buffer[..count]);
                if let Some(first) = first.take() {
                    first();
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                break true;
            }
            Err(error) if wire::is_reset(&error) => break false,
            Err(error) => panic!("cannot read the answer: {error}"),
        }
    };
    if wire::status_lines(&bytes) > 1 {
        return (Answer::Spliced, None, None);
    }
    match wire::framed(&bytes, call) {
        Some((response, _)) => (
            Answer::Status(response.head.status),
            match response.body {
                wire::Body::Complete(body) => Some(body),
                wire::Body::Forbidden => None,
            },
            Some(response.head),
        ),
        None => (
            match (bytes.is_empty(), timed_out) {
                (false, false) => Answer::Truncated,
                (false, true) => Answer::Stalled,
                (true, false) => Answer::Disconnected,
                (true, true) => Answer::Timeout,
            },
            None,
            None,
        ),
    }
}

/// The request of `case` for `target`, or the bystander without a case.
fn call(target: &str, case: Option<PanicCase>) -> Call {
    let call = match case {
        Some(
            PanicCase::ServerFnBody
            | PanicCase::ServerFnStreamBody
            | PanicCase::ServerFnExecutorTask
            | PanicCase::ServerFnServerSpawnTask
            | PanicCase::ServerFnStreamExecutorTask
            | PanicCase::ServerFnStreamServerSpawnTask
            | PanicCase::MiddlewareRun
            | PanicCase::MiddlewareLayer
            | PanicCase::BodySize(Verb::Post)
            | PanicCase::OwnService(_)
            | PanicCase::NestedService(_),
        ) => Call::post(target).header("content-type", "application/x-www-form-urlencoded"),
        Some(PanicCase::BodySize(Verb::Head)) => Call {
            method: "HEAD",
            ..Call::get(target)
        },
        _ => Call::get(target),
    };
    call.header("host", "example.test")
        .header("connection", "close")
}

/// What a leaf of [`answered`] observes.
#[derive(Debug, PartialEq)]
struct Answered {
    /// The answer to the request of the case.
    own: Answer,
    /// The body of that answer, when it is a whole response.
    body: Option<Vec<u8>>,
    /// Whether that answer carries the header field [`BEFORE_THE_PANIC`].
    function_header: bool,
    /// The answer to the bystander.
    bystander: Answer,
    /// The boundaries at which the adapter reported the panic of the case.
    reports: Vec<Boundary>,
    /// The calls of the panic response of the application.
    calls: usize,
    /// The boundaries at which the adapter reported a panic of the panic
    /// response.
    response_reports: Vec<Boundary>,
}

/// What a leaf of [`two_misses`] observes.
#[derive(Debug, PartialEq)]
struct TwoMisses {
    /// The answers to the two cache misses, each with its body when it is a
    /// whole response.
    answers: Vec<(Answer, Option<Vec<u8>>)>,
    /// The answer to the bystander.
    bystander: Answer,
    /// The boundaries at which the adapter reported the panic of the render.
    reports: Vec<Boundary>,
    /// The calls of the panic response of the application.
    calls: usize,
    /// The boundaries at which the adapter reported a panic of the panic
    /// response.
    response_reports: Vec<Boundary>,
}

/// What a leaf of the first subject observes.
fn panic_outcome(case: PanicCase) -> Outcome {
    let served = serve(case, Answering::Default);
    Outcome {
        own: served.own,
        bystander: served.bystander,
        reports: served.reports,
        cleanups: served.cleanups,
    }
}

/// What a leaf of the fifth subject observes.
fn answered(case: PanicCase, answering: Answering) -> Answered {
    let served = serve(case, answering);
    Answered {
        own: served.own,
        body: served.body,
        function_header: served
            .head
            .is_some_and(|head| !head.values(BEFORE_THE_PANIC).is_empty()),
        bystander: served.bystander,
        reports: served.reports,
        calls: served.calls,
        response_reports: served.response_reports,
    }
}

/// What a leaf of two cache misses of a page of a static route whose
/// generation panics once both wait for it observes, when the application
/// answers a panic as `answering` says.
fn two_misses(answering: Answering) -> TwoMisses {
    let served = serve(
        PanicCase::StaticMiss(StaticMiss::TaskOnceTwoMissesWait),
        answering,
    );
    TwoMisses {
        answers: std::iter::once((served.own, served.body))
            .chain(served.others)
            .collect(),
        bystander: served.bystander,
        reports: served.reports,
        calls: served.calls,
        response_reports: served.response_reports,
    }
}

/// What the stand observes for the requests of `case` when the application
/// answers a panic as `answering` says.
struct Served {
    own: Answer,
    body: Option<Vec<u8>>,
    head: Option<support::http::Head>,
    /// The answers to the requests of the case after the first, each with
    /// its body.
    others: Vec<(Answer, Option<Vec<u8>>)>,
    bystander: Answer,
    reports: Vec<Boundary>,
    cleanups: usize,
    calls: usize,
    response_reports: Vec<Boundary>,
}

fn serve(case: PanicCase, answering: Answering) -> Served {
    crate::register_explicit::<PanicBoundaryBody>();
    crate::register_explicit::<PanicBoundaryTask>();
    crate::register_explicit::<PanicBoundaryKept>();
    crate::register_explicit::<PanicBoundaryStreamTask>();
    crate::register_explicit::<PanicBoundaryStreamKept>();
    crate::register_explicit::<PanicBoundaryRun>();
    crate::register_explicit::<PanicBoundaryLayer>();
    crate::register_explicit::<PanicBoundarySizePost>();
    crate::register_explicit::<PanicBoundarySizeGet>();
    crate::register_explicit::<PanicBoundarySizeHead>();
    crate::register_explicit::<PanicResponseFunction>();
    crate::register_explicit::<PanicResponseLayer>();
    crate::register_explicit::<PanicResponseRun>();
    crate::register_explicit::<PanicResponseSize>();
    crate::register_explicit::<PanicResponseStream>();
    crate::register_explicit::<PanicResponseFailingStream>();
    crate::register_explicit::<PanicResponseFailingAtOnce>();
    crate::register_explicit::<PanicBoundaryNested>();
    support::runtime::run(move || async move {
        let root = support::root::TempRoot::new("panic_boundary");
        std::fs::write(root.path().join("hello.txt"), "world").unwrap();
        let options = LeptosOptions::builder()
            .output_name("panic_boundary")
            .site_root(root.path().to_string_lossy().into_owned())
            .site_pkg_dir("")
            .build();
        let (started, bystander_started) = mpsc::channel();
        let (release, released) = futures::channel::oneshot::channel::<()>();
        let (first_bytes, read) = futures::channel::oneshot::channel::<()>();
        let (reported, after_report) = futures::channel::oneshot::channel::<()>();
        let probe = Probe {
            case,
            answering,
            cleanups: Arc::new(AtomicUsize::new(0)),
            calls: Arc::new(AtomicUsize::new(0)),
            started: Arc::new(Mutex::new(started)),
            release: Arc::new(Mutex::new(Some(released))),
            read: futures::FutureExt::shared(read),
            reported: Arc::new(Mutex::new(Some(reported))),
            static_runtime: Arc::default(),
        };
        let served = probe.clone();
        let server = ntex::web::test::server(move |_: &()| {
            let probe = served.clone();
            let options = options.clone();
            async move {
                let (path, route, _) = route_of(&probe);
                let slow = probe.clone();
                let config = ntex::web::WebAppConfig::new().set_value(options);
                let config = match probe.panic_response() {
                    Some(response) => config.set_value(response),
                    None => config,
                };
                let app = App::new().with_config(config);
                app.route(
                    "/slow",
                    web::get().to(move || {
                        let slow = slow.clone();
                        async move {
                            let _ = slow
                                .started
                                .lock()
                                .unwrap()
                                .send(std::thread::current().id());
                            let release = slow.release.lock().unwrap().take();
                            if let Some(release) = release {
                                let _ = release.await;
                            }
                            HttpResponse::Ok().body("slow")
                        }
                    }),
                )
                .route(path, route)
            }
        });
        let address = server.addr();
        let slow = call("/slow", None);
        let bystander = send(address, &slow);
        let worker = bystander_started
            .recv_timeout(wait())
            .expect("the bystander must reach its handler");
        let (_, _, target) = route_of(&probe);
        let own = call(&target, Some(case));
        let requests = match case {
            PanicCase::StaticMiss(StaticMiss::TaskOnceTwoMissesWait) => 2,
            _ => 1,
        };
        let mut sockets: Vec<_> = (0..requests).map(|_| send(address, &own)).collect();
        let first = sockets.remove(0);
        let (answer_to_own, body, head) = answer_and_body(first, &own, move || {
            let _ = first_bytes.send(());
        });
        let others = sockets
            .into_iter()
            .map(|socket| {
                let (answer, body, _) = answer_and_body(socket, &own, || {});
                (answer, body)
            })
            .collect();
        let _ = release.send(());
        let bystander = answer(bystander, &slow, || {});
        if matches!(
            case,
            PanicCase::FileHitExecutorTask | PanicCase::FileHitServerSpawnTask
        ) {
            let _ = after_report.await;
        }
        Served {
            own: answer_to_own,
            body,
            head,
            others,
            bystander,
            reports: reports_on(worker, &case.payload()),
            cleanups: probe.cleanups.load(Ordering::SeqCst),
            calls: probe.calls.load(Ordering::SeqCst),
            response_reports: reports_on(worker, &answering.payload()),
        }
    })
}

/// Where a task whose panic no answer of a request waits for was spawned.
#[derive(Clone, Copy, Debug)]
enum Detached {
    /// Outside the reactive scopes of the adapter, with
    /// `leptos::task::spawn_local`.
    Outside,
    /// With `leptos::task::spawn_local`, by the `additional_context`
    /// callback of a page that `handle_response_inner` renders; the task
    /// panics once the body of the response was read to its end and the
    /// response was dropped.
    AfterTheResponse,
    /// As [`Detached::AfterTheResponse`]; the callback also starts a task
    /// with `Server::spawn` of `NtexServerFnBackend`, which keeps the
    /// reactive scope of the page after the response was dropped, waits to
    /// be told to finish, which the fixture does after the panic, and
    /// records whether it then ran to its end.
    KeptAfterTheResponse,
    /// Outside the reactive scopes of the adapter, with `Server::spawn` of
    /// `NtexServerFnBackend`.
    ServerSpawnOutside,
    /// Outside the reactive scopes of the adapter, with
    /// `leptos::task::spawn_local`; the future of the task ends without a
    /// panic, and its destructor panics when the task destroys it.
    DestroyedAfterItEnds,
}

/// The future of [`Detached::DestroyedAfterItEnds`]: it ends once
/// `released` is ready, and its destructor drops `alive` and then panics
/// with `payload`.
struct PanicsWhenDestroyed {
    released: futures::channel::oneshot::Receiver<()>,
    alive: Option<futures::channel::oneshot::Sender<()>>,
    payload: String,
}

impl std::future::Future for PanicsWhenDestroyed {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        std::pin::Pin::new(&mut self.get_mut().released)
            .poll(cx)
            .map(|_| ())
    }
}

impl Drop for PanicsWhenDestroyed {
    fn drop(&mut self) {
        drop(self.alive.take());
        std::panic::resume_unwind(Box::new(self.payload.clone()))
    }
}

impl Detached {
    /// The payload of the panic of the task.
    fn payload(self) -> String {
        format!("detached task: {self:?}")
    }
}

/// The task of `Server::spawn` of [`Detached::KeptAfterTheResponse`], as
/// the fixture sees it.
struct Keeper {
    /// Tells the task to finish.
    finish: futures::channel::oneshot::Sender<()>,
    /// Ready once the task was destroyed.
    destroyed: futures::channel::oneshot::Receiver<()>,
    /// Set when the task ran to its end.
    finished: Arc<AtomicBool>,
}

/// The task of a place other than [`Detached::DestroyedAfterItEnds`]: it
/// holds `alive` and panics with `payload` once `released` is ready.
async fn panics_once_released(
    alive: futures::channel::oneshot::Sender<()>,
    released: futures::channel::oneshot::Receiver<()>,
    payload: String,
) {
    let _alive = alive;
    let _ = released.await;
    std::panic::resume_unwind(Box::new(payload))
}

/// The boundaries that reported the panic of a task spawned at `place`;
/// whether the task of `Server::spawn` that keeps the scope of the page ran
/// to its end, `None` at a place without one; and what the run returned
/// once the tasks were destroyed: `Ok(7)`, or the text of a panic that left
/// it.
fn detached_panic(place: Detached) -> (Vec<Boundary>, Option<bool>, Result<u8, String>) {
    let payload = place.payload();
    let panicking = payload.clone();
    let returned = std::panic::catch_unwind(move || {
        support::runtime::run(move || async move {
            let (release, released) = futures::channel::oneshot::channel::<()>();
            let (alive, destroyed) = futures::channel::oneshot::channel::<()>();
            let keeper = match place {
                Detached::Outside => {
                    // No route of the adapter installs the executor here.
                    let _ = crate::try_init_executor();
                    leptos::task::spawn_local(panics_once_released(alive, released, panicking));
                    None
                }
                Detached::ServerSpawnOutside => {
                    use server_fn::server::Server;
                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(
                        panics_once_released(alive, released, panicking),
                    )
                    .expect("the backend spawns the task");
                    None
                }
                Detached::DestroyedAfterItEnds => {
                    let _ = crate::try_init_executor();
                    leptos::task::spawn_local(PanicsWhenDestroyed {
                        released,
                        alive: Some(alive),
                        payload: panicking,
                    });
                    None
                }
                Detached::AfterTheResponse | Detached::KeptAfterTheResponse => {
                    let (finish, finishing) = futures::channel::oneshot::channel::<()>();
                    let (kept, keeper_destroyed) = futures::channel::oneshot::channel::<()>();
                    let finished = Arc::new(AtomicBool::new(false));
                    let keeping = matches!(place, Detached::KeptAfterTheResponse).then(|| {
                        let finished = finished.clone();
                        async move {
                            let _kept = kept;
                            if finishing.await.is_ok() {
                                finished.store(true, Ordering::SeqCst);
                            }
                        }
                    });
                    let tasks = Arc::new(Mutex::new(Some((
                        keeping,
                        panics_once_released(alive, released, panicking),
                    ))));
                    let mut response = crate::handle_response_inner(
                        move || {
                            if let Some((keeping, task)) = tasks.lock().unwrap().take() {
                                if let Some(keeping) = keeping {
                                    use server_fn::server::Server;
                                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(
                                        keeping,
                                    )
                                    .expect("the backend spawns the task");
                                }
                                leptos::task::spawn_local(task);
                            }
                        },
                        || "page",
                        ntex::web::test::TestRequest::get().to_http_request(),
                        ntex::http::Payload::None,
                        crate::render::async_stream_builder,
                    )
                    .await;
                    let body = ntex::web::test::load_stream(response.take_body()).await;
                    assert!(body.is_ok(), "the body of the page reads to its end");
                    drop(response);
                    matches!(place, Detached::KeptAfterTheResponse).then_some(Keeper {
                        finish,
                        destroyed: keeper_destroyed,
                        finished,
                    })
                }
            };
            let _ = release.send(());
            let _ = destroyed.await;
            let finished = match keeper {
                Some(keeper) => {
                    // The task may already be gone, with its receiver.
                    let _ = keeper.finish.send(());
                    let _ = keeper.destroyed.await;
                    Some(keeper.finished.load(Ordering::SeqCst))
                }
                None => None,
            };
            (7, finished)
        })
    })
    .map_err(|left| {
        left.downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| "a payload that is not a String".to_owned())
    });
    match returned {
        Ok((ran, finished)) => (reports_of(&payload), finished, Ok(ran)),
        Err(left) => (reports_of(&payload), None, Err(left)),
    }
}

/// Where the page that `handle_response_inner` renders panics.
#[derive(Clone, Copy, Debug)]
enum InnerPanic {
    /// The `app_fn` of the page.
    AppFn,
    /// The `additional_context` callback of the page.
    AdditionalContext,
}

/// The status of the response that `handle_response_inner` returns for a
/// page that panics at `place`, and the boundaries that reported the panic.
fn inner_panic(place: InnerPanic) -> (u16, Vec<Boundary>) {
    let payload = format!("handle_response_inner: {place:?}");
    let (in_context, in_app) = (payload.clone(), payload.clone());
    let status = support::runtime::run(move || async move {
        let response = crate::handle_response_inner(
            move || {
                if let InnerPanic::AdditionalContext = place {
                    std::panic::resume_unwind(Box::new(in_context));
                }
            },
            move || {
                if let InnerPanic::AppFn = place {
                    std::panic::resume_unwind(Box::new(in_app));
                }
                "page"
            },
            ntex::web::test::TestRequest::get().to_http_request(),
            ntex::http::Payload::None,
            crate::render::async_stream_builder,
        )
        .await;
        response.status().as_u16()
    });
    (status, reports_of(&payload))
}

/// What the `app_fn` of the page of [`kept_scope`] does.
#[derive(Clone, Copy, Debug)]
enum PageApp {
    /// It returns the view of the page.
    Returns,
    /// It panics, before the task that the `additional_context` callback of
    /// the page started was first polled.
    Panics,
}

/// The `RequestScope` that the request of the page of [`kept_scope`] is
/// registered in.
#[derive(Clone, Copy, Debug)]
enum ScopeOfThePage {
    /// The scope of the `RequestRuntime` of the run, which stays open.
    StaysOpen,
    /// A scope opened before the request, which closes after the response of
    /// the page was dropped and the task was first polled, before the task
    /// is told to finish.
    ClosesWhileTheTaskWaits,
}

/// What a task of `Server::spawn` that the `additional_context` callback
/// of a page started did, once the response of the page was dropped and
/// the task was told to finish.
#[derive(Debug, PartialEq)]
struct TaskRun {
    /// The future of the task was polled.
    polled: bool,
    /// The future of the task ran to its end.
    ran_to_its_end: bool,
}

/// The status of the response that `handle_response_inner` returns for a
/// page whose `additional_context` callback starts a task with
/// `Server::spawn` of `NtexServerFnBackend` that waits to be told to finish,
/// and whose `app_fn` does what `app` says, with its request registered in
/// a `RequestScope` that does what `scope` says, on a System of `runner`;
/// what that task did; and the boundaries that reported the panic of the
/// page.
fn kept_scope(
    app: PageApp,
    scope: ScopeOfThePage,
    runner: super::SystemRuns,
) -> (u16, TaskRun, Vec<Boundary>) {
    let payload = format!("kept scope: {app:?} {scope:?}");
    let in_app = payload.clone();
    let (status, run) = runner.run(move || async move {
        let request_scope =
            matches!(scope, ScopeOfThePage::ClosesWhileTheTaskWaits).then(crate::RequestScope::new);
        let (finish, finishing) = futures::channel::oneshot::channel::<()>();
        let (kept, destroyed) = futures::channel::oneshot::channel::<()>();
        let (started, first_poll) = futures::channel::oneshot::channel::<()>();
        let polled = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let keeping = {
            let (polled, finished) = (polled.clone(), finished.clone());
            async move {
                polled.store(true, Ordering::SeqCst);
                let _ = started.send(());
                let _kept = kept;
                if finishing.await.is_ok() {
                    finished.store(true, Ordering::SeqCst);
                }
            }
        };
        let keeping = Arc::new(Mutex::new(Some(keeping)));
        let response = crate::handle_response_inner(
            move || {
                if let Some(keeping) = keeping.lock().unwrap().take() {
                    use server_fn::server::Server;
                    <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(keeping)
                        .expect("the backend spawns the task");
                }
            },
            move || {
                if let PageApp::Panics = app {
                    std::panic::resume_unwind(Box::new(in_app));
                }
                "page"
            },
            ntex::web::test::TestRequest::get().to_http_request(),
            ntex::http::Payload::None,
            crate::render::async_stream_builder,
        )
        .await;
        let status = response.status().as_u16();
        drop(response);
        if let ScopeOfThePage::ClosesWhileTheTaskWaits = scope {
            super::support::runtime::within("the task is first polled", first_poll)
                .await
                .expect("the task reports its first poll");
            drop(request_scope);
        }
        // The task may already be gone, with its receiver.
        let _ = finish.send(());
        let _ = destroyed.await;
        (
            status,
            TaskRun {
                polled: polled.load(Ordering::SeqCst),
                ran_to_its_end: finished.load(Ordering::SeqCst),
            },
        )
    });
    (status, run, reports_of(&payload))
}

lets_expect! {
    expect(panic_outcome(case)) as a_panic_of_application_code_while_a_request_is_answered {
        let case = PanicCase::AppFn;

        to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
            equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
        }

        when it_begins_in_the_context_callback {
            let case = PanicCase::AdditionalContext;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_a_resource_loader_before_its_first_await {
            let case = PanicCase::SuspenseBeforeAwait;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_a_resource_loader_after_its_first_await {
            let case = PanicCase::SuspenseAfterAwait;
            to is_answered_with_500_and_reported_once_by_the_task {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
            }

            when the_page_streams_out_of_order {
                let case = PanicCase::SuspenseAfterAwaitOutOfOrder;
                to ends_the_body_after_the_headers_and_is_reported_once_by_the_task {
                    equal(Outcome { own: Answer::Truncated, bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
                }
            }
        }

        when it_begins_in_a_task_spawned_through_the_executor_while_the_page_waits_for_something_else {
            let case = PanicCase::ExecutorTask;
            to is_answered_with_500_and_reported_once_by_the_task {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
            }
        }

        when it_begins_in_a_task_spawned_through_the_executor_by_a_server_function {
            when the_function_waits_for_something_else {
                let case = PanicCase::ServerFnExecutorTask;
                to is_answered_with_500_and_reported_once_by_the_task {
                    equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
                }
            }

            when the_function_streams_its_body_and_the_task_panics_while_the_body_is_sent {
                let case = PanicCase::ServerFnStreamExecutorTask;
                to ends_the_body_after_the_headers_and_is_reported_once_by_the_task {
                    equal(Outcome { own: Answer::Truncated, bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
                }
            }
        }

        when it_begins_in_a_task_spawned_through_the_executor_by_the_context_callback_of_a_file_that_the_fallback_serves {
            let case = PanicCase::FileHitExecutorTask;
            to keeps_the_answer_and_is_reported_once_by_the_task {
                equal(Outcome { own: Answer::Status(200), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
            }
        }

        when it_begins_in_a_task_spawned_through_the_server_function_backend_by_a_server_function {
            when the_function_waits_for_something_else {
                let case = PanicCase::ServerFnServerSpawnTask;
                to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                    equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
                }
            }

            when the_function_streams_its_body_and_the_task_panics_while_the_body_is_sent {
                let case = PanicCase::ServerFnStreamServerSpawnTask;
                to ends_the_body_after_the_headers_and_is_reported_once_by_the_life_of_the_request {
                    equal(Outcome { own: Answer::Truncated, bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
                }
            }
        }

        when it_begins_in_a_task_spawned_through_the_server_function_backend_by_the_context_callback_of_a_file_that_the_fallback_serves {
            let case = PanicCase::FileHitServerSpawnTask;
            to keeps_the_answer_and_is_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(200), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_a_blocking_resource_loader_after_its_first_await {
            let case = PanicCase::BlockingResourceAfterAwait;
            to is_answered_with_500_and_reported_once_by_the_task {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
            }
        }

        when it_begins_in_a_chunk_of_the_body_after_the_headers {
            let case = PanicCase::BodyChunkAfterHeaders;
            to ends_the_body_and_is_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Truncated, bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_a_cleanup_hook_of_the_request {
            let case = PanicCase::CleanupHook;
            to keeps_the_answer_and_is_reported_once_as_a_destructor {
                equal(Outcome { own: Answer::Status(200), bystander: Answer::Status(200), reports: vec![Boundary::Destructor], cleanups: 1 })
            }
        }

        when it_begins_in_a_server_function {
            let case = PanicCase::ServerFnBody;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }

            when it_begins_in_the_body_of_its_response_after_the_headers {
                let case = PanicCase::ServerFnStreamBody;
                to ends_the_body_after_the_headers_and_is_reported_once_by_the_life_of_the_request {
                    equal(Outcome { own: Answer::Truncated, bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
                }
            }
        }

        when it_begins_in_the_run_of_a_server_function_middleware {
            let case = PanicCase::MiddlewareRun;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_the_size_of_a_body_that_a_server_function_middleware_answers_with {
            let case = PanicCase::BodySize(Verb::Post);
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }

            when the_function_is_called_with_get {
                let case = PanicCase::BodySize(Verb::Get);
                to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                    equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
                }
            }

            when the_function_is_called_with_head {
                let case = PanicCase::BodySize(Verb::Head);
                to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                    equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
                }
            }
        }

        when it_begins_while_a_server_function_middleware_wraps_the_function {
            let case = PanicCase::MiddlewareLayer;
            to is_answered_with_500_and_reported_once_by_the_handler {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Handler], cleanups: 0 })
            }
        }

        when it_begins_in_the_shell_of_the_file_fallback {
            let case = PanicCase::FallbackShell;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_the_context_callback_of_a_file_that_the_fallback_serves {
            let case = PanicCase::FileHitContext;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }

        when it_begins_in_a_task_spawned_through_the_server_function_backend {
            let case = PanicCase::ServerSpawnTask;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
            }
        }
    }

    expect(detached_panic(place)) as a_panic_of_a_task_that_no_answer_waits_for {
        let place = Detached::Outside;
        to is_reported_once_by_the_task_and_the_run_goes_on { equal((vec![Boundary::Task], None, Ok(7))) }
        when the_task_was_spawned_by_a_page_whose_response_ended {
            let place = Detached::AfterTheResponse;
            to is_reported_once_by_the_task_and_the_run_goes_on { equal((vec![Boundary::Task], None, Ok(7))) }
            when a_task_of_the_server_function_backend_still_keeps_the_scope_of_the_page {
                let place = Detached::KeptAfterTheResponse;
                to is_reported_once_by_the_task_and_cancels_the_task_that_keeps_the_scope { equal((vec![Boundary::Task], Some(false), Ok(7))) }
            }
        }
        when the_task_was_spawned_through_the_server_function_backend {
            let place = Detached::ServerSpawnOutside;
            to is_reported_once_by_the_task_and_the_run_goes_on { equal((vec![Boundary::Task], None, Ok(7))) }
        }
        when the_future_of_the_task_panics_when_it_is_destroyed_after_it_ended {
            let place = Detached::DestroyedAfterItEnds;
            to is_reported_once_as_a_destructor_and_the_run_goes_on { equal((vec![Boundary::Destructor], None, Ok(7))) }
        }
    }

    expect(inner_panic(place)) as a_panic_of_a_page_that_handle_response_inner_renders {
        let place = InnerPanic::AppFn;
        to is_answered_with_500_and_reported_once_by_the_life_of_the_request { equal((500, vec![Boundary::Life])) }
        when it_begins_in_the_context_callback {
            let place = InnerPanic::AdditionalContext;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request { equal((500, vec![Boundary::Life])) }
        }
    }

    expect(answered(case, answering)) as the_answer_to_a_panic_of_application_code {
        let case = PanicCase::AppFn;
        let answering = Answering::Default;

        to is_an_empty_500_without_a_panic_response {
            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 0, response_reports: vec![] })
        }

        when the_application_registers_a_panic_response {
            let answering = Answering::Teapot;
            to is_that_response_and_the_panic_is_reported_once {
                equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![] })
            }

            when the_panic_response_panics {
                let answering = Answering::Panics;
                to is_an_empty_500_and_each_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                }
            }

            when the_body_of_the_panic_response_panics_in_its_size {
                let answering = Answering::BodySizePanics;
                to is_an_empty_500_and_each_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                }
            }

            when the_body_of_the_panic_response_panics_after_the_headers {
                let answering = Answering::BodyPanicsAfterHeaders;
                to ends_that_body_and_each_panic_is_reported_once {
                    equal(Answered { own: Answer::Truncated, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                }
            }

            when the_panic_begins_after_the_headers {
                let case = PanicCase::BodyChunkAfterHeaders;
                to ends_the_body_without_calling_the_panic_response {
                    equal(Answered { own: Answer::Truncated, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 0, response_reports: vec![] })
                }
            }
        }

        when it_begins_in_a_server_function_that_a_route_of_the_adapter_dispatches {
            let case = PanicCase::ServerFnBody;
            to is_an_empty_500_without_a_panic_response {
                equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 0, response_reports: vec![] })
            }

            when the_application_registers_a_panic_response {
                let answering = Answering::Teapot;
                to is_that_response_and_the_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![] })
                }

                when the_panic_response_panics {
                    let answering = Answering::Panics;
                    to is_an_empty_500_and_each_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                    }
                }
            }
        }

        when it_begins_in_the_function_of_a_service_that_a_handler_of_the_application_runs {
            let case = PanicCase::OwnService(OwnService::Function(Options::Untouched));
            to is_an_empty_500_without_a_panic_response {
                equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
            }

            when the_application_registers_a_panic_response {
                let answering = Answering::Teapot;
                to is_that_response_and_the_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                }

                when the_panic_response_panics {
                    let answering = Answering::Panics;
                    to is_an_empty_500_and_each_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                    }
                }
            }

            when the_function_set_a_status_in_its_response_options_before_the_panic {
                let case = PanicCase::OwnService(OwnService::Function(Options::Status));
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to is_that_response_and_the_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                    }

                    when the_panic_response_panics {
                        let answering = Answering::Panics;
                        to is_an_empty_500_and_each_panic_is_reported_once {
                            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                        }
                    }
                }
            }

            when the_function_set_a_header_field_in_its_response_options_before_the_panic {
                let case = PanicCase::OwnService(OwnService::Function(Options::Header));
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to is_that_response_and_the_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                    }

                    when the_panic_response_panics {
                        let answering = Answering::Panics;
                        to is_an_empty_500_and_each_panic_is_reported_once {
                            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                        }
                    }
                }
            }

            when it_begins_in_the_layer_of_a_middleware_of_the_function {
                let case = PanicCase::OwnService(OwnService::MiddlewareLayer);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }
            }

            when it_begins_in_the_run_of_a_middleware_of_the_function {
                let case = PanicCase::OwnService(OwnService::MiddlewareRun);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }
            }

            when it_begins_in_the_size_of_the_body_of_its_response {
                let case = PanicCase::OwnService(OwnService::BodySize);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }
            }

            when it_begins_in_a_poll_of_the_body_of_its_response_after_the_headers {
                let case = PanicCase::OwnService(OwnService::BodyAfterHeaders);
                to ends_the_body_and_is_reported_once {
                    equal(Answered { own: Answer::Truncated, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to ends_the_body_without_calling_the_panic_response {
                        equal(Answered { own: Answer::Truncated, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                    }
                }
            }

            when it_begins_in_a_poll_of_the_body_of_its_response_that_the_handler_reads_before_it_answers {
                let case = PanicCase::OwnService(OwnService::BodyReadByTheHandler);
                let answering = Answering::Teapot;
                to ends_the_connection_without_an_answer_and_without_calling_the_panic_response_and_is_reported_once {
                    equal(Answered { own: Answer::Disconnected, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }
            }

            when no_code_panics_and_the_body_of_its_response_yields_an_error_after_the_headers {
                let case = PanicCase::OwnService(OwnService::BodyErrorAfterHeaders);
                let answering = Answering::Teapot;
                to ends_the_connection_after_the_bytes_of_the_body_without_calling_the_panic_response {
                    equal(Answered { own: Answer::Truncated, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![], calls: 0, response_reports: vec![] })
                }
            }

            when no_code_panics_and_the_body_of_its_response_yields_an_error_that_the_handler_reads_before_it_answers {
                let case = PanicCase::OwnService(OwnService::BodyErrorReadByTheHandler);
                let answering = Answering::Teapot;
                to ends_the_connection_without_an_answer_and_without_calling_the_panic_response {
                    equal(Answered { own: Answer::Disconnected, body: None, function_header: false, bystander: Answer::Status(200), reports: vec![], calls: 0, response_reports: vec![] })
                }
            }
        }

        when it_begins_in_the_function_of_a_service_that_the_middleware_of_a_function_dispatched_by_a_route_of_the_adapter_runs {
            let case = PanicCase::NestedService(Options::Untouched);
            to is_an_empty_500_without_a_panic_response {
                equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
            }

            when the_application_registers_a_panic_response {
                let answering = Answering::Teapot;
                to is_that_response_and_the_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                }

                when the_panic_response_panics {
                    let answering = Answering::Panics;
                    to is_an_empty_500_and_each_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                    }
                }
            }

            when the_function_set_a_status_in_its_response_options_before_the_panic {
                let case = PanicCase::NestedService(Options::Status);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to is_that_response_and_the_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                    }

                    when the_panic_response_panics {
                        let answering = Answering::Panics;
                        to is_an_empty_500_and_each_panic_is_reported_once {
                            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                        }
                    }
                }
            }

            when the_function_set_a_header_field_in_its_response_options_before_the_panic {
                let case = PanicCase::NestedService(Options::Header);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to is_that_response_and_the_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![] })
                    }

                    when the_panic_response_panics {
                        let answering = Answering::Panics;
                        to is_an_empty_500_and_each_panic_is_reported_once {
                            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Service], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                        }
                    }
                }
            }
        }

        when it_begins_in_the_view_of_a_page_of_a_static_route_rendered_for_a_cache_miss {
            let case = PanicCase::StaticMiss(StaticMiss::View);
            to is_an_empty_500_without_a_panic_response {
                equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 0, response_reports: vec![] })
            }

            when the_application_registers_a_panic_response {
                let answering = Answering::Teapot;
                to is_that_response_and_the_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![] })
                }

                when the_panic_response_panics {
                    let answering = Answering::Panics;
                    to is_an_empty_500_and_each_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                    }
                }
            }

            when it_begins_in_a_task_that_the_view_spawned_and_stops_the_render {
                let case = PanicCase::StaticMiss(StaticMiss::Task);
                to is_an_empty_500_without_a_panic_response {
                    equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 0, response_reports: vec![] })
                }

                when the_application_registers_a_panic_response {
                    let answering = Answering::Teapot;
                    to is_that_response_and_the_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 1, response_reports: vec![] })
                    }

                    when the_panic_response_panics {
                        let answering = Answering::Panics;
                        to is_an_empty_500_and_each_panic_is_reported_once {
                            equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                        }
                    }
                }
            }
        }

        when it_begins_in_the_context_callback_of_a_file_that_the_fallback_serves {
            let case = PanicCase::FileHitContext;
            to is_an_empty_500_without_a_panic_response {
                equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 0, response_reports: vec![] })
            }

            when the_application_registers_a_panic_response {
                let answering = Answering::Teapot;
                to is_that_response_and_the_panic_is_reported_once {
                    equal(Answered { own: Answer::Status(418), body: Some(b"teapot".to_vec()), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![] })
                }

                when the_panic_response_panics {
                    let answering = Answering::Panics;
                    to is_an_empty_500_and_each_panic_is_reported_once {
                        equal(Answered { own: Answer::Status(500), body: Some(vec![]), function_header: false, bystander: Answer::Status(200), reports: vec![Boundary::Life], calls: 1, response_reports: vec![Boundary::PanicResponse] })
                    }
                }
            }
        }
    }

    expect(two_misses(answering)) as the_answers_to_two_cache_misses_that_wait_for_one_static_generation_whose_task_panics {
        let answering = Answering::Default;
        to are_empty_500s_and_the_panic_is_reported_once {
            equal(TwoMisses { answers: vec![(Answer::Status(500), Some(vec![])); 2], bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 0, response_reports: vec![] })
        }

        when the_application_registers_a_panic_response {
            let answering = Answering::Teapot;
            to are_that_response_from_one_call_for_each_and_the_panic_is_reported_once {
                equal(TwoMisses { answers: vec![(Answer::Status(418), Some(b"teapot".to_vec())); 2], bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 2, response_reports: vec![] })
            }

            when the_panic_response_panics {
                let answering = Answering::Panics;
                to are_empty_500s_and_each_panic_is_reported_once {
                    equal(TwoMisses { answers: vec![(Answer::Status(500), Some(vec![])); 2], bystander: Answer::Status(200), reports: vec![Boundary::Task], calls: 2, response_reports: vec![Boundary::PanicResponse, Boundary::PanicResponse] })
                }
            }
        }
    }

    expect(kept_scope(app, scope, runner)) as a_task_of_the_server_function_backend_that_keeps_the_scope_of_a_page {
        let app = PageApp::Returns;
        let scope = ScopeOfThePage::StaysOpen;
        let runner = super::SystemRuns::WithARequestRuntime;
        to runs_to_its_end_after_the_response { equal((200, TaskRun { polled: true, ran_to_its_end: true }, Vec::<Boundary>::new())) }
        when a_panic_of_the_page_stops_the_scope_before_the_first_poll_of_the_task {
            let app = PageApp::Panics;
            to is_cancelled_without_being_polled { equal((500, TaskRun { polled: false, ran_to_its_end: false }, vec![Boundary::Life])) }
        }
        when the_request_scope_of_the_page_closes_while_the_task_waits {
            let scope = ScopeOfThePage::ClosesWhileTheTaskWaits;
            to is_cancelled_at_its_next_poll { equal((200, TaskRun { polled: true, ran_to_its_end: false }, Vec::<Boundary>::new())) }
            when the_system_runs_without_a_request_runtime {
                let runner = super::SystemRuns::WithoutARequestRuntime;
                to is_cancelled_at_its_next_poll { equal((200, TaskRun { polled: true, ran_to_its_end: false }, Vec::<Boundary>::new())) }
            }
        }
    }
}
