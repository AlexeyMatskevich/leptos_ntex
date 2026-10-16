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
//! of `handle_response_inner`, `render_app_async_with_context` and
//! `render_app_to_stream_with_context` get their life in one place,
//! `crate::response::render_page`, and `build_response` of
//! `leptos_integration_utils` 0.8.8 calls the `additional_context` callback
//! and `app_fn` before the stream builder of the route. So the rows of a
//! page go through `render_app_async_with_context`, whose headers wait for
//! everything that the page renders, and the rows of a panic after the
//! headers through the out-of-order stream of
//! `render_app_to_stream_with_context`; [`InnerPanic`] adds the future that
//! `handle_response_inner` returns. A server function gets its life in
//! `crate::server_fn::handlers::dispatch_server_fn`, and its response keeps
//! that life in its body, so the rows of a task that panics while that body
//! is sent go through a server function whose response streams its body.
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
//!   spawned in its render, panics.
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

use super::*;
use crate::owner::{Boundary, journal::reports_of};
use leptos_router::Method;
use lets_expect::*;
use ntex::web::{self, App, DefaultError, HttpResponse, Route};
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
    /// The `run` of a server-function middleware.
    MiddlewareRun,
    /// The `layer` of a server-function middleware, which wraps the
    /// function before it runs.
    MiddlewareLayer,
    /// The `size` of the body of the response that a server-function
    /// middleware answers with in place of a function that requests with
    /// this method call.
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
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// A whole response with this status.
    Status(u16),
    /// Bytes that are not a whole response, then the end of the
    /// connection: a response whose body ended early.
    Truncated,
    /// The end of the connection without a byte.
    Disconnected,
    /// Nothing within the wait of the leaf.
    Timeout,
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
    cleanups: Arc<AtomicUsize>,
    /// Told when the bystander has reached its handler.
    started: Arc<Mutex<mpsc::Sender<()>>>,
    /// Lets the bystander finish.
    release: Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
    /// Ready when the client has read the first bytes of the answer to the
    /// request of the case.
    read: ReadSignal,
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
    std::panic::resume_unwind(Box::new(case.payload()))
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
            match case {
                PanicCase::AdditionalContext | PanicCase::FileHitContext => fail::<()>(case),
                PanicCase::ServerFnStreamExecutorTask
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

/// A body whose `size` panics with the payload of its case, and which has
/// no chunks.
struct SizePanics(PanicCase);

impl ntex::http::body::MessageBody for SizePanics {
    fn size(&self) -> ntex::http::body::BodySize {
        fail(self.0)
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
            case @ PanicCase::BodySize(_) => Box::pin(async move {
                crate::NtexServerResponse::from(
                    HttpResponse::Ok().body(ntex::http::body::Body::from_message(SizePanics(case))),
                )
            }),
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
            PanicCase::MiddlewareLayer => fail(self.0),
            case => server_fn::middleware::BoxedService::new(inner.ser, PanicsInRun(case)),
        }
    }
}

/// The path of the route of `case`, the route, and the target of its
/// request.
fn route_of(probe: &Probe) -> (&'static str, Route<DefaultError>, String) {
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
        | PanicCase::ServerFnExecutorTask
        | PanicCase::ServerFnServerSpawnTask
        | PanicCase::ServerFnStreamExecutorTask
        | PanicCase::ServerFnStreamServerSpawnTask
        | PanicCase::MiddlewareRun
        | PanicCase::MiddlewareLayer
        | PanicCase::BodySize(_) => {
            let path = match case {
                PanicCase::ServerFnBody => PanicBoundaryBody::PATH,
                PanicCase::ServerFnExecutorTask => PanicBoundaryTask::PATH,
                PanicCase::ServerFnServerSpawnTask => PanicBoundaryKept::PATH,
                PanicCase::ServerFnStreamExecutorTask => PanicBoundaryStreamTask::PATH,
                PanicCase::ServerFnStreamServerSpawnTask => PanicBoundaryStreamKept::PATH,
                PanicCase::MiddlewareRun => PanicBoundaryRun::PATH,
                PanicCase::BodySize(Verb::Post) => PanicBoundarySizePost::PATH,
                PanicCase::BodySize(Verb::Get) => PanicBoundarySizeGet::PATH,
                PanicCase::BodySize(Verb::Head) => PanicBoundarySizeHead::PATH,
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
    }
}

/// The wait for one answer: a quarter of the step deadline, so that two
/// waits that end without an answer stay within the limit of the run.
fn wait() -> Duration {
    let limits = support::runtime::limits_from(
        std::env::var_os(support::runtime::DEADLINE_VARIABLE).as_deref(),
    );
    Duration::from_millis(limits.step_ms / 4)
}

/// Sends `call` with `connection: close` on a new connection to `address`
/// and returns the connection.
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
fn answer(mut socket: TcpStream, call: &Call, first: impl FnOnce()) -> Answer {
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
    match wire::framed(&bytes, call) {
        Some((response, _)) => Answer::Status(response.head.status),
        None if !bytes.is_empty() => Answer::Truncated,
        None if timed_out => Answer::Timeout,
        None => Answer::Disconnected,
    }
}

/// The request of `case` for `target`, or the bystander without a case.
fn call(target: &str, case: Option<PanicCase>) -> Call {
    let call = match case {
        Some(
            PanicCase::ServerFnBody
            | PanicCase::ServerFnExecutorTask
            | PanicCase::ServerFnServerSpawnTask
            | PanicCase::ServerFnStreamExecutorTask
            | PanicCase::ServerFnStreamServerSpawnTask
            | PanicCase::MiddlewareRun
            | PanicCase::MiddlewareLayer
            | PanicCase::BodySize(Verb::Post),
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

fn panic_outcome(case: PanicCase) -> Outcome {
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
            cleanups: Arc::new(AtomicUsize::new(0)),
            started: Arc::new(Mutex::new(started)),
            release: Arc::new(Mutex::new(Some(released))),
            read: futures::FutureExt::shared(read),
            reported: Arc::new(Mutex::new(Some(reported))),
        };
        let served = probe.clone();
        let server = ntex::web::test::server(move || {
            let probe = served.clone();
            let options = options.clone();
            async move {
                let (path, route, _) = route_of(&probe);
                let slow = probe.clone();
                App::new()
                    .state(options)
                    .route(
                        "/slow",
                        web::get().to(move || {
                            let slow = slow.clone();
                            async move {
                                let _ = slow.started.lock().unwrap().send(());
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
        })
        .await;
        let address = server.addr();
        let slow = call("/slow", None);
        let bystander = send(address, &slow);
        bystander_started
            .recv_timeout(wait())
            .expect("the bystander must reach its handler");
        let (_, _, target) = route_of(&probe);
        let own = call(&target, Some(case));
        let own = answer(send(address, &own), &own, move || {
            let _ = first_bytes.send(());
        });
        let _ = release.send(());
        let bystander = answer(bystander, &slow, || {});
        if matches!(
            case,
            PanicCase::FileHitExecutorTask | PanicCase::FileHitServerSpawnTask
        ) {
            let _ = after_report.await;
        }
        Outcome {
            own,
            bystander,
            reports: reports_of(&case.payload()),
            cleanups: probe.cleanups.load(Ordering::SeqCst),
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
        run_ntex(async move {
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
    let status = run_ntex(async move {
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
/// and whose `app_fn` does what `app` says; what that task did; and the
/// boundaries that reported the panic of the page.
fn kept_scope(app: PageApp) -> (u16, TaskRun, Vec<Boundary>) {
    let payload = format!("kept scope: {app:?}");
    let in_app = payload.clone();
    let (status, run) = run_ntex(async move {
        let (finish, finishing) = futures::channel::oneshot::channel::<()>();
        let (kept, destroyed) = futures::channel::oneshot::channel::<()>();
        let polled = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let keeping = {
            let (polled, finished) = (polled.clone(), finished.clone());
            async move {
                polled.store(true, Ordering::SeqCst);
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
            crate::render::async_stream_builder,
        )
        .await;
        let status = response.status().as_u16();
        drop(response);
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

        when it_begins_in_a_task_spawned_through_the_executor_by_a_server_function_while_the_function_waits {
            let case = PanicCase::ServerFnExecutorTask;
            to is_answered_with_500_and_reported_once_by_the_task {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Task], cleanups: 1 })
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

        when it_begins_in_a_task_spawned_through_the_server_function_backend_by_a_server_function_while_the_function_waits {
            let case = PanicCase::ServerFnServerSpawnTask;
            to is_answered_with_500_and_reported_once_by_the_life_of_the_request {
                equal(Outcome { own: Answer::Status(500), bystander: Answer::Status(200), reports: vec![Boundary::Life], cleanups: 1 })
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

    expect(kept_scope(app)) as a_task_of_the_server_function_backend_that_keeps_the_scope_of_a_page {
        let app = PageApp::Returns;
        to runs_to_its_end_after_the_response { equal((200, TaskRun { polled: true, ran_to_its_end: true }, Vec::<Boundary>::new())) }
        when a_panic_of_the_page_stops_the_scope_before_the_first_poll_of_the_task {
            let app = PageApp::Panics;
            to is_cancelled_without_being_polled { equal((500, TaskRun { polled: false, ran_to_its_end: false }, vec![Boundary::Life])) }
        }
    }
}
