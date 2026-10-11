//! Which reactive scope a task that application code spawns runs in, and how
//! long that scope lives.
//!
//! The rows are places where the adapter runs application code inside the
//! reactive scope of a request: the render of a page by
//! `handle_response_inner`, the render of the shell of
//! `file_and_error_handler_with_context` on a miss, the context of a file
//! that it serves, and the dispatch of a server function. In each of them the
//! `additional_context` callback spawns the task, so every row spawns it from
//! the same call site.
//!
//! How the rest of the scope ends is a second characteristic. Pruned
//! combinations:
//! - A served file has no body that holds its scope: the scope of its
//!   context ends when the handler returns, so one row covers it.
//! - The shell is rendered by the same function as a page, and the fixture
//!   has no point after the shell's application code ran and before its
//!   headers exist, since that code does not wait. The cancellation before
//!   the headers is a row of the page, whose stream builder waits, and of the
//!   server function, which waits.
//! - The scope can end inside the poll that spawned the task only through a
//!   future that the fixture polls itself, which `handle_response_inner`
//!   returns; the other rows go through an ntex service.
//! - A `HEAD` request ends a body without polling it, as the row of a body
//!   dropped before its end does.

use super::run_ntex;
use crate::handle_response_inner;
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use lets_expect::lets_expect;
use ntex::time::{Millis, timeout};
use ntex::web::test;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

/// How long the fixture waits for one event of the task or of the scope.
const WAIT: Millis = Millis(5_000);

#[derive(Clone, Copy)]
struct Marker(u8);

fn marker() -> Option<u8> {
    use_context::<Marker>().map(|marker| marker.0)
}

/// Where application code spawns the task.
#[derive(Clone, Copy)]
enum LifeKind {
    /// The render of a page by `handle_response_inner`.
    Page,
    /// The render of the shell of `file_and_error_handler_with_context` for
    /// a path without a file.
    FallbackShell,
    /// The context of a file that `file_and_error_handler_with_context`
    /// serves.
    FileHit,
    /// The dispatch of a server function by `handle_server_fns_with_context`.
    ServerFn,
}

/// How the work of the request, other than the task, ends.
#[derive(Clone, Copy)]
enum End {
    /// The response body is read to its end.
    BodyCompleted,
    /// The response is dropped before its body was read.
    BodyDroppedEarly,
    /// The future of the response is dropped before the response exists.
    CancelledBeforeHeaders,
    /// The future of the response is dropped in the poll in which the
    /// task was spawned, before the task was first polled.
    EndedBeforeFirstPoll,
}

/// What the task saw and when the scope of the request was cleaned up.
#[derive(Debug, PartialEq)]
struct TaskFate {
    /// The marker of the request that the first poll of the task read.
    first_poll: Option<u8>,
    /// The marker that the task read when it ran again after the work of
    /// the request ended.
    resumed_after_end: Option<u8>,
    /// The marker that a value the task owns read in its destructor.
    destroyed_in_context: Option<u8>,
    /// Runs of the `on_cleanup` hook of the request after its work ended
    /// and before the task was let finish.
    cleanups_while_task_runs: usize,
    /// Runs of that hook once the task finished.
    cleanups_after_task_ends: usize,
}

/// Records the marker that is visible where it is dropped.
struct DropProbe(Arc<Mutex<Option<u8>>>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = marker();
    }
}

type Slot<T> = Arc<Mutex<Option<T>>>;

fn slot<T>(value: T) -> Slot<T> {
    Arc::new(Mutex::new(Some(value)))
}

/// The receivers that the fixture awaits.
struct Events {
    started: futures::channel::oneshot::Receiver<()>,
    release: futures::channel::oneshot::Sender<()>,
    done: futures::channel::oneshot::Receiver<Option<u8>>,
    cleaned: futures::channel::oneshot::Receiver<()>,
}

/// The `additional_context` side of the fixture.
#[derive(Clone)]
struct TaskProbe {
    started: Slot<futures::channel::oneshot::Sender<()>>,
    release: Slot<futures::channel::oneshot::Receiver<()>>,
    done: Slot<futures::channel::oneshot::Sender<Option<u8>>>,
    cleaned_signal: Slot<futures::channel::oneshot::Sender<()>>,
    cleanups: Arc<AtomicUsize>,
    first_poll: Arc<Mutex<Option<u8>>>,
    destroyed: Arc<Mutex<Option<u8>>>,
    hold_response: bool,
}

impl TaskProbe {
    fn new(hold_response: bool) -> (Self, Events) {
        let (started_tx, started) = futures::channel::oneshot::channel();
        let (release, release_rx) = futures::channel::oneshot::channel();
        let (done_tx, done) = futures::channel::oneshot::channel();
        let (cleaned_tx, cleaned) = futures::channel::oneshot::channel();
        let probe = Self {
            started: slot(started_tx),
            release: slot(release_rx),
            done: slot(done_tx),
            cleaned_signal: slot(cleaned_tx),
            cleanups: Arc::new(AtomicUsize::new(0)),
            first_poll: Arc::new(Mutex::new(None)),
            destroyed: Arc::new(Mutex::new(None)),
            hold_response,
        };
        let events = Events {
            started,
            release,
            done,
            cleaned,
        };
        (probe, events)
    }

    /// The `additional_context` callback: provides the marker, registers the
    /// cleanup hook and spawns the task through `Server::spawn`.
    fn context(&self) {
        use server_fn::server::Server;
        provide_context(Marker(42));
        if self.hold_response {
            provide_context(HoldResponse);
        }
        let cleanups = self.cleanups.clone();
        let cleaned = self.cleaned_signal.clone();
        on_cleanup(move || {
            cleanups.fetch_add(1, Ordering::SeqCst);
            if let Some(signal) = cleaned.lock().unwrap().take() {
                let _ = signal.send(());
            }
        });
        let started = self
            .started
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let release = self
            .release
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let done = self
            .done
            .lock()
            .unwrap()
            .take()
            .expect("one spawn per request");
        let first_poll = self.first_poll.clone();
        let owned = DropProbe(self.destroyed.clone());
        <crate::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
            let _owned = owned;
            *first_poll.lock().unwrap() = marker();
            let _ = started.send(());
            let _ = release.await;
            let _ = done.send(marker());
        })
        .expect("the backend spawns the task");
    }
}

/// Makes `task_ownership_probe` wait forever, so that its dispatch can be
/// dropped before its response exists.
#[derive(Clone, Copy)]
struct HoldResponse;

#[server(name = TaskOwnershipProbe, prefix = "/task_ownership", endpoint = "probe", server = crate::NtexServerFnBackend)]
async fn task_ownership_probe() -> Result<(), ServerFnError> {
    if use_context::<HoldResponse>().is_some() {
        futures::future::pending::<()>().await;
    }
    Ok(())
}

fn pending_builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(futures::future::pending())
}

fn ready_body(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async {
        Box::pin(futures::stream::iter([
            "<!DOCTYPE html><html><head></head><body>page</body></html>".to_owned(),
        ])) as PinnedStream<String>
    })
}

async fn started(events: &mut Events) {
    timeout(WAIT, &mut events.started)
        .await
        .expect("the task must be polled while the request runs")
        .expect("the task reports its first poll");
}

/// Ends a response of `end` that `response` produces.
async fn end_response(
    end: End,
    events: &mut Events,
    response: impl std::future::Future<Output = ntex::web::HttpResponse>,
) {
    let mut response = std::pin::pin!(response);
    match end {
        End::BodyCompleted => {
            let mut response = response.await;
            started(events).await;
            let body = test::load_stream(response.take_body()).await.unwrap();
            assert!(!body.is_empty(), "the response must have a body");
        }
        End::BodyDroppedEarly => {
            let response = response.await;
            started(events).await;
            drop(response);
        }
        End::CancelledBeforeHeaders => {
            let first = futures::future::select(response.as_mut(), &mut events.started);
            match timeout(WAIT, first)
                .await
                .expect("the task must be polled while the request runs")
            {
                futures::future::Either::Left(_) => {
                    panic!("the fixture must stop before a response exists")
                }
                futures::future::Either::Right((started, _)) => {
                    started.expect("the task reports its first poll");
                }
            }
        }
        End::EndedBeforeFirstPoll => {
            assert!(
                futures::poll!(response.as_mut()).is_pending(),
                "the fixture must stop before a response exists"
            );
        }
    }
}

/// Drives a request of `kind` to `end` while the task it spawned waits,
/// then lets the task finish.
fn task_fate(kind: LifeKind, end: End) -> TaskFate {
    run_ntex(async move {
        let (probe, mut events) = TaskProbe::new(matches!(end, End::CancelledBeforeHeaders));
        let context = probe.clone();
        match kind {
            LifeKind::Page => {
                let response = handle_response_inner(
                    move || context.context(),
                    || "page",
                    test::TestRequest::get().uri("/").to_http_request(),
                    match end {
                        End::CancelledBeforeHeaders | End::EndedBeforeFirstPoll => pending_builder,
                        End::BodyCompleted | End::BodyDroppedEarly => ready_body,
                    },
                );
                end_response(end, &mut events, response).await;
            }
            LifeKind::FallbackShell | LifeKind::FileHit => {
                let root = super::support::root::TempRoot::new("task_ownership");
                std::fs::write(root.path().join("hello.txt"), "world").unwrap();
                let options = LeptosOptions::builder()
                    .output_name("task_ownership")
                    .site_root(root.path().to_string_lossy().into_owned())
                    .site_pkg_dir("")
                    .build();
                let app = test::init_service(ntex::web::App::new().state(options).route(
                    "/{tail}*",
                    crate::file_and_error_handler_with_context::<_, ntex::web::DefaultError>(
                        move || context.context(),
                        |_| view! { <p>"missing"</p> },
                    ),
                ))
                .await;
                let uri = match kind {
                    LifeKind::FileHit => "/hello.txt",
                    _ => "/missing.txt",
                };
                let request = test::TestRequest::with_uri(uri).to_request();
                let response = async { test::call_service(&app, request).await.into_parts().0 };
                end_response(end, &mut events, response).await;
            }
            LifeKind::ServerFn => {
                let app = test::init_service(ntex::web::App::new().service(
                    ntex::web::resource("/task_ownership/probe").route(
                        crate::handle_server_fns_with_context(move || context.context()),
                    ),
                ))
                .await;
                let request = test::TestRequest::post()
                    .uri("/task_ownership/probe")
                    .to_request();
                let response = async { test::call_service(&app, request).await.into_parts().0 };
                end_response(end, &mut events, response).await;
            }
        }
        if matches!(end, End::EndedBeforeFirstPoll) {
            started(&mut events).await;
        }
        let cleanups_while_task_runs = probe.cleanups.load(Ordering::SeqCst);
        let _ = events.release.send(());
        let resumed_after_end = timeout(WAIT, events.done)
            .await
            .expect("the task must finish once it is released")
            .expect("the task reports its end");
        let _ = timeout(WAIT, events.cleaned).await;
        TaskFate {
            first_poll: *probe.first_poll.lock().unwrap(),
            resumed_after_end,
            destroyed_in_context: *probe.destroyed.lock().unwrap(),
            cleanups_while_task_runs,
            cleanups_after_task_ends: probe.cleanups.load(Ordering::SeqCst),
        }
    })
}

lets_expect! {
    expect(task_fate(kind, end)) as a_task_spawned_through_the_server_function_backend {
        let kind = LifeKind::Page;
        let end = End::BodyCompleted;

        to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
            equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
        }
        when the_page_body_is_dropped_before_its_end {
            let end = End::BodyDroppedEarly;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }
        when the_page_is_cancelled_before_its_headers {
            let end = End::CancelledBeforeHeaders;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }
        when the_page_is_cancelled_before_the_task_is_first_polled {
            let end = End::EndedBeforeFirstPoll;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_while_the_fallback_renders_its_shell {
            let kind = LifeKind::FallbackShell;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
            when the_shell_body_is_dropped_before_its_end {
                let end = End::BodyDroppedEarly;
                to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
        }

        when it_is_spawned_by_the_context_of_a_file_that_the_fallback_serves {
            let kind = LifeKind::FileHit;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
        }

        when it_is_spawned_while_a_server_function_is_dispatched {
            let kind = LifeKind::ServerFn;
            to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
            }
            when the_response_body_is_dropped_before_its_end {
                let end = End::BodyDroppedEarly;
                to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
            when the_dispatch_is_cancelled_before_its_headers {
                let end = End::CancelledBeforeHeaders;
                to runs_in_the_scope_of_the_request_and_keeps_it_until_it_ends {
                    equal(TaskFate { first_poll: Some(42), resumed_after_end: Some(42), destroyed_in_context: Some(42), cleanups_while_task_runs: 0, cleanups_after_task_ends: 1 })
                }
            }
        }
    }
}
