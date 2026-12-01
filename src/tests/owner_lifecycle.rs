use super::{SystemRuns, support};
use crate::{ResponseOptions, handle_response_inner};
use futures::{FutureExt, Stream};
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use lets_expect::lets_expect;
use ntex::{http::header, web::test};
use std::{
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

fn pending_builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(futures::future::pending())
}
fn pending_chunk(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    let entered = expect_context::<StepEntered>();
    Box::pin(async move {
        Box::pin(futures::stream::poll_fn(move |_| {
            entered.0.store(true, Ordering::SeqCst);
            Poll::Pending
        })) as PinnedStream<String>
    })
}
fn ready_body(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async {
        Box::pin(futures::stream::iter([
            "<!DOCTYPE html><html><head></head><body>ready</body></html>".to_owned(),
        ])) as PinnedStream<String>
    })
}

#[derive(Clone)]
struct StepEntered(Arc<AtomicBool>);

#[derive(Clone, Copy)]
enum EndStage {
    Complete,
    EarlyBody,
    BuilderPending,
    DeferredPending,
    MetadataPending,
    FirstChunkPending,
    AppPanic,
    ContextPanic,
}

/// The runs of the cleanup hook of a page that ends at `stage`, and whether
/// a panic left the future of `handle_response_inner`.
fn cleanup_at(stage: EndStage) -> (usize, bool) {
    let panics = usize::from(matches!(stage, EndStage::AppPanic | EndStage::ContextPanic));
    support::runtime::run_expecting_panics(panics, move || async move {
        let cleaned = Arc::new(AtomicUsize::new(0));
        let retained = Arc::new(Mutex::new(None));
        let retain_context = retained.clone();
        let counter = cleaned.clone();
        let step_entered = StepEntered(Arc::new(AtomicBool::new(false)));
        let entered_context = step_entered.clone();
        let mut response = handle_response_inner(
            move || {
                *retain_context.lock().unwrap() = Owner::current();
                provide_context(entered_context.clone());
                on_cleanup(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                });
                if matches!(stage, EndStage::DeferredPending) {
                    Owner::current_shared_context()
                        .unwrap()
                        .defer_stream(Box::pin(futures::future::poll_fn(move |_| {
                            entered_context.0.store(true, Ordering::SeqCst);
                            Poll::Pending
                        })));
                }
                if matches!(stage, EndStage::ContextPanic) {
                    panic!("context probe");
                }
            },
            move || {
                if matches!(stage, EndStage::AppPanic) {
                    panic!("app probe");
                }
                "shell"
            },
            test::TestRequest::get().uri("/").to_http_request(),
            ntex::http::Payload::None,
            match stage {
                EndStage::BuilderPending => pending_builder,
                EndStage::FirstChunkPending => pending_chunk,
                _ => ready_body,
            },
        );
        let panicked = if matches!(stage, EndStage::AppPanic | EndStage::ContextPanic) {
            std::panic::AssertUnwindSafe(response.as_mut())
                .catch_unwind()
                .await
                .is_err()
        } else if matches!(stage, EndStage::Complete | EndStage::EarlyBody) {
            let mut response = response.as_mut().await;
            if matches!(stage, EndStage::Complete) {
                let bytes = test::load_stream(response.take_body()).await.unwrap();
                assert!(
                    !bytes.is_empty(),
                    "complete-body fixture must produce content"
                );
            } else {
                drop(response);
            }
            false
        } else {
            assert!(
                futures::poll!(response.as_mut()).is_pending(),
                "fixture must stop before a response exists"
            );
            if matches!(stage, EndStage::FirstChunkPending) {
                // Explicitly progress the metadata scheduler tick before
                // cancelling at the first pending body chunk.
                leptos::task::tick().await;
                assert!(futures::poll!(response.as_mut()).is_pending());
            }
            false
        };
        if matches!(
            stage,
            EndStage::FirstChunkPending | EndStage::DeferredPending
        ) {
            assert!(
                step_entered.0.load(Ordering::SeqCst),
                "the selected pending operation must actually be polled"
            );
        }
        assert!(
            retained.lock().unwrap().is_some(),
            "the owned scope must have been entered"
        );
        drop(response);
        let observed = cleaned.load(Ordering::SeqCst);
        retained
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .unset_with_forced_cleanup();
        (observed, panicked)
    })
}

lets_expect! {
    expect(cleanup_at(stage)) as ssr_owner_lifetime {
        let stage = EndStage::Complete;
        to cleans_once_after_body_completion { equal((1_usize, false)) }
        when the_body_is_dropped_early {
            let stage = EndStage::EarlyBody;
            to cleans_once_on_cancellation { equal((1_usize, false)) }
        }
        when the_stream_builder_is_pending {
            let stage = EndStage::BuilderPending;
            to cleans_once_on_cancellation { equal((1_usize, false)) }
        }
        when deferred_work_is_pending {
            let stage = EndStage::DeferredPending;
            to cleans_once_on_cancellation { equal((1_usize, false)) }
        }
        when the_metadata_tick_is_pending {
            let stage = EndStage::MetadataPending;
            to cleans_once_on_cancellation { equal((1_usize, false)) }
        }
        when the_first_body_chunk_is_pending {
            let stage = EndStage::FirstChunkPending;
            to cleans_once_on_cancellation { equal((1_usize, false)) }
        }
        when the_application_panics {
            let stage = EndStage::AppPanic;
            to cleans_once_and_keeps_the_panic_inside_the_adapter { equal((1_usize, false)) }
        }
        when additional_context_panics {
            let stage = EndStage::ContextPanic;
            to cleans_once_and_keeps_the_panic_inside_the_adapter { equal((1_usize, false)) }
        }
    }
}

struct DestructorProbe {
    value: StoredValue<i32>,
    seen: Arc<Mutex<Option<i32>>>,
    emitted: bool,
}
impl Drop for DestructorProbe {
    fn drop(&mut self) {
        *self.seen.lock().unwrap() = Some(self.value.get_value());
    }
}
impl Stream for DestructorProbe {
    type Item = String;
    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<String>> {
        if self.emitted {
            Poll::Pending
        } else {
            self.emitted = true;
            Poll::Ready(Some(
                "<!DOCTYPE html><html><head></head><body>ready</body></html>".to_owned(),
            ))
        }
    }
}
impl std::future::Future for DestructorProbe {
    type Output = PinnedStream<String>;
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}
fn destructible_builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    let probe = DestructorProbe {
        value: StoredValue::new(42),
        seen: expect_context(),
        emitted: false,
    };
    if expect_context::<bool>() {
        Box::pin(probe)
    } else {
        Box::pin(async { Box::pin(probe) as PinnedStream<String> })
    }
}
fn destructor_observation(pending_builder: bool) -> (bool, Option<i32>) {
    support::runtime::run(move || async move {
        let seen = Arc::new(Mutex::new(None));
        let seen_context = seen.clone();
        let mut response = handle_response_inner(
            move || {
                provide_context(seen_context);
                provide_context(pending_builder);
            },
            || "shell",
            test::TestRequest::get().uri("/").to_http_request(),
            ntex::http::Payload::None,
            destructible_builder,
        );
        let dropped_without_panic = if pending_builder {
            assert!(futures::poll!(response.as_mut()).is_pending());
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(response))).is_ok()
        } else {
            let body = response.as_mut().await;
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(body))).is_ok()
        };
        let value = *seen.lock().unwrap();
        (dropped_without_panic, value)
    })
}
lets_expect! {
    expect(destructor_observation(pending_builder)) as reactive_destructor_lifetime {
        let pending_builder = false;
        to keeps_values_live_until_the_stream_destructor_finishes { equal((true, Some(42))) }
        when the_stream_builder_is_still_pending {
            let pending_builder = true;
            to keeps_values_live_until_the_future_destructor_finishes { equal((true, Some(42))) }
        }
    }
}

fn cache_control_directives() -> Vec<String> {
    support::runtime::run(|| async {
        let response = handle_response_inner(
            || {},
            || {
                let options = expect_context::<ResponseOptions>();
                options.append_header(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
                options.append_header(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("max-age=60"),
                );
                "private response"
            },
            test::TestRequest::get().uri("/").to_http_request(),
            ntex::http::Payload::None,
            ready_body,
        )
        .await;
        support::http::field_lines(response.headers(), header::CACHE_CONTROL)
    })
}
lets_expect! {
    expect(cache_control_directives()) as rendered_cache_control {
        to preserves_every_appended_directive { equal(vec!["no-store".to_string(), "max-age=60".to_string()]) }
    }
}

#[derive(Clone)]
struct CallerMarker(u8);
#[derive(Clone, Copy)]
enum FirstPoll {
    Pending,
    AppPanic,
    ContextPanic,
}

/// The entry point of the adapter that the caller polls.
#[derive(Clone, Copy)]
enum CallerEntry {
    /// `handle_response_inner`, whose stream builder is pending.
    HandleResponseInner,
    /// The route that `LeptosRoutes` registers for a listing of
    /// `SsrMode::OutOfOrder` at `/page`, for a `GET` request to `/page`.
    ListedRoute,
    /// The shell of `file_and_error_handler_with_context` for a `GET`
    /// request to `/missing`.
    Shell,
    /// `file_and_error_handler_with_context` for a `GET` request to
    /// `/file.txt`, a file under its site root.
    FoundFile,
    /// The route that `LeptosRoutes` registers at the path of
    /// [`caller_scope_probe`], for its request.
    ServerFn,
}

#[server(name = CallerScopeProbe, prefix = "/caller_scope", endpoint = "probe", server = crate::NtexServerFnBackend)]
async fn caller_scope_probe() -> Result<(), ServerFnError> {
    Ok(())
}

type ContextObservation = (Option<u8>, Option<u8>, Option<u8>, bool, bool, bool, usize);
fn caller_context(entry: CallerEntry, caller_present: bool, end: FirstPoll) -> ContextObservation {
    if !matches!(entry, CallerEntry::HandleResponseInner) {
        return support::runtime::run(move || served_caller_context(entry, caller_present));
    }
    let panics = usize::from(matches!(end, FirstPoll::AppPanic | FirstPoll::ContextPanic));
    support::runtime::run_expecting_panics(panics, move || async move {
        let observe = || {
            let before = use_context::<CallerMarker>().map(|marker| marker.0);
            let cleaned = Arc::new(AtomicUsize::new(0));
            let counter = cleaned.clone();
            let mut response = handle_response_inner(
                move || {
                    provide_context(CallerMarker(9));
                    on_cleanup(move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                    });
                    if matches!(end, FirstPoll::ContextPanic) {
                        panic!("nested context probe");
                    }
                },
                move || {
                    if matches!(end, FirstPoll::AppPanic) {
                        panic!("nested app probe");
                    }
                    "shell"
                },
                test::TestRequest::get().to_http_request(),
                ntex::http::Payload::None,
                pending_builder,
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                response
                    .as_mut()
                    .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
            }));
            let panicked = result.is_err();
            let after_poll = use_context::<CallerMarker>().map(|marker| marker.0);
            let owner_after_poll = Owner::current().is_some();
            drop(result);
            drop(response);
            let after_drop = use_context::<CallerMarker>().map(|marker| marker.0);
            (
                before,
                after_poll,
                after_drop,
                owner_after_poll,
                Owner::current().is_some(),
                panicked,
                cleaned.load(Ordering::SeqCst),
            )
        };
        if caller_present {
            Owner::new().with(|| {
                provide_context(CallerMarker(7));
                observe()
            })
        } else {
            observe()
        }
    })
}

/// [`caller_context`] of the entry of a service, which the caller polls
/// until the context callback has run, or until it answers or panics.
async fn served_caller_context(entry: CallerEntry, caller_present: bool) -> ContextObservation {
    use crate::LeptosRoutes;
    let ran = Arc::new(AtomicBool::new(false));
    let cleaned = Arc::new(AtomicUsize::new(0));
    let callback = {
        let ran = ran.clone();
        let cleaned = cleaned.clone();
        move || {
            provide_context(CallerMarker(9));
            let cleaned = cleaned.clone();
            on_cleanup(move || {
                cleaned.fetch_add(1, Ordering::SeqCst);
            });
            ran.store(true, Ordering::SeqCst);
        }
    };
    let root = super::support::root::TempRoot::new("caller_scope");
    std::fs::write(root.path().join("file.txt"), "file").unwrap();
    let options = LeptosOptions::builder()
        .output_name("caller_scope")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let listing = crate::NtexRouteListing::new(
        "/page".to_owned(),
        leptos_router::SsrMode::OutOfOrder,
        [leptos_router::Method::Get],
        vec![],
    );
    let app = test::init_service(
        ntex::web::App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .leptos_routes_with_context(vec![listing], callback.clone(), || "page")
            .route(
                "/{tail}*",
                crate::file_and_error_handler_with_context::<_, (), ()>(callback, |_| "shell"),
            ),
    )
    .await;
    let request = match entry {
        CallerEntry::ListedRoute => test::TestRequest::get().uri("/page"),
        CallerEntry::Shell => test::TestRequest::get().uri("/missing"),
        CallerEntry::FoundFile => test::TestRequest::get().uri("/file.txt"),
        _ => test::TestRequest::post().uri("/caller_scope/probe"),
    }
    .to_request();
    let caller = caller_present.then(|| {
        let owner = Owner::new();
        owner.with(|| provide_context(CallerMarker(7)));
        owner
    });
    let under = |work: &mut dyn FnMut()| match &caller {
        Some(owner) => owner.with(work),
        None => work(),
    };
    let marker = || use_context::<CallerMarker>().map(|marker| marker.0);
    let mut before = None;
    under(&mut || before = marker());
    let mut call = Some(Box::pin(test::call_service(&app, request)));
    let mut answer = None;
    let mut after_poll = (None, false, false);
    futures::future::poll_fn(|cx| {
        let mut polled = Poll::Pending;
        under(&mut || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                call.as_mut()
                    .expect("the call is kept until it is dropped")
                    .as_mut()
                    .poll(cx)
            }));
            let panicked = result.is_err();
            let ready = !matches!(result, Ok(Poll::Pending));
            if ready || ran.load(Ordering::SeqCst) {
                after_poll = (marker(), Owner::current().is_some(), panicked);
                answer = result.ok();
                polled = Poll::Ready(());
            }
        });
        polled
    })
    .await;
    let mut after_drop = None;
    let mut owner_after_drop = false;
    under(&mut || {
        drop(answer.take());
        drop(call.take());
        after_drop = marker();
        owner_after_drop = Owner::current().is_some();
    });
    (
        before,
        after_poll.0,
        after_drop,
        after_poll.1,
        owner_after_drop,
        after_poll.2,
        cleaned.load(Ordering::SeqCst),
    )
}

lets_expect! {
    expect(caller_context(entry, caller_present, end)) as caller_scope_restoration {
        let entry = CallerEntry::HandleResponseInner;
        let caller_present = true;
        let end = FirstPoll::Pending;
        to preserves_the_caller_during_cancellation { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
        when the_application_panics {
            let end = FirstPoll::AppPanic;
            to preserves_the_caller_while_cleaning_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
        }
        when additional_context_panics {
            let end = FirstPoll::ContextPanic;
            to preserves_the_caller_while_cleaning_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
        }
        when there_is_no_caller_owner {
            let caller_present = false;
            to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            when the_application_panics {
                let end = FirstPoll::AppPanic;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
            when additional_context_panics {
                let end = FirstPoll::ContextPanic;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
        }
        when the_entry_is_a_route_of_leptos_routes {
            let entry = CallerEntry::ListedRoute;
            to preserves_the_caller_while_serving_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
            when there_is_no_caller_owner {
                let caller_present = false;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
        }
        when the_entry_is_the_shell_of_the_file_fallback {
            let entry = CallerEntry::Shell;
            to preserves_the_caller_while_serving_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
            when there_is_no_caller_owner {
                let caller_present = false;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
        }
        when the_entry_serves_a_found_file {
            let entry = CallerEntry::FoundFile;
            to preserves_the_caller_while_serving_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
            when there_is_no_caller_owner {
                let caller_present = false;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
        }
        when the_entry_dispatches_a_server_function {
            let entry = CallerEntry::ServerFn;
            to preserves_the_caller_while_serving_the_request { equal((Some(7), Some(7), Some(7), true, true, false, 1_usize)) }
            when there_is_no_caller_owner {
                let caller_present = false;
                to leaves_no_request_owner_current { equal((None, None, None, false, false, false, 1_usize)) }
            }
        }
    }
}
#[derive(Clone, Copy)]
enum BodyFailure {
    Poll,
    Drop,
    Cleanup,
}
struct BodyContextProbe {
    failure: BodyFailure,
    armed: Arc<AtomicBool>,
    emitted: bool,
}
fn nested_owner_panic() {
    Owner::new().with(|| panic!("body context probe"));
}
impl Stream for BodyContextProbe {
    type Item = String;
    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<String>> {
        if !self.emitted {
            self.emitted = true;
            Poll::Ready(Some(
                "<!DOCTYPE html><html><head></head><body>ready</body></html>".to_owned(),
            ))
        } else if self.armed.load(Ordering::SeqCst) && matches!(self.failure, BodyFailure::Poll) {
            nested_owner_panic();
            unreachable!()
        } else {
            Poll::Pending
        }
    }
}
impl Drop for BodyContextProbe {
    fn drop(&mut self) {
        if self.armed.load(Ordering::SeqCst) && matches!(self.failure, BodyFailure::Drop) {
            nested_owner_panic();
        }
    }
}
fn body_context_builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    let (failure, armed) = expect_context::<(BodyFailure, Arc<AtomicBool>)>();
    Box::pin(async move {
        Box::pin(BodyContextProbe {
            failure,
            armed,
            emitted: false,
        }) as PinnedStream<String>
    })
}
fn body_caller_context(failure: BodyFailure) -> (bool, Option<u8>, usize) {
    support::runtime::run_expecting_panics(1, move || async move {
        let armed = Arc::new(AtomicBool::new(false));
        let arm_context = armed.clone();
        let cleaned = Arc::new(AtomicUsize::new(0));
        let counter = cleaned.clone();
        let mut response = handle_response_inner(
            move || {
                provide_context((failure, arm_context));
                on_cleanup(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if matches!(failure, BodyFailure::Cleanup) {
                        nested_owner_panic();
                    }
                });
            },
            || "shell",
            test::TestRequest::get().to_http_request(),
            ntex::http::Payload::None,
            body_context_builder,
        )
        .await;
        armed.store(true, Ordering::SeqCst);
        Owner::new().with(|| {
            provide_context(CallerMarker(7));
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if matches!(failure, BodyFailure::Poll) {
                    use ntex::http::body::MessageBody;
                    let mut body = response.take_body();
                    // The prefetched first chunk is followed by the armed stream.
                    let mut cx = Context::from_waker(futures::task::noop_waker_ref());
                    assert!(matches!(
                        body.poll_next_chunk(&mut cx),
                        Poll::Ready(Some(Ok(_)))
                    ));
                    let _ = body.poll_next_chunk(&mut cx);
                }
                drop(response);
            }));
            (
                result.is_err(),
                use_context::<CallerMarker>().map(|v| v.0),
                cleaned.load(Ordering::SeqCst),
            )
        })
    })
}
lets_expect! {
    expect(body_caller_context(failure)) as response_body_caller_scope {
        let failure = BodyFailure::Poll;
        to contains_the_body_poll_panic_and_restores_the_caller { equal((false, Some(7), 1_usize)) }
        when the_stream_destructor_panics {
            let failure = BodyFailure::Drop;
            to contains_the_destructor_panic_and_restores_the_caller { equal((false, Some(7), 1_usize)) }
        }
        when the_cleanup_hook_panics {
            let failure = BodyFailure::Cleanup;
            to contains_the_hook_panic_and_restores_the_caller { equal((false, Some(7), 1_usize)) }
        }
    }
}

/// The Owner that is current where `end_request` runs.
#[derive(Clone, Copy)]
enum Caller {
    /// An Owner that provides `CallerMarker(7)`.
    Marked,
    /// No Owner.
    Absent,
}

/// How the reactive scope in which the context callback registers the
/// probed hook ends.
#[derive(Clone, Copy)]
enum Stage {
    /// `handle_response_inner` is dropped while its stream builder is pending.
    CancelledBeforeHeaders,
    /// The body of a page from `handle_response_inner` is dropped before its end.
    BodyDroppedEarly,
    /// The body of a page from `handle_response_inner` is read to its end.
    BodyCompleted,
    /// The future of the file fallback is dropped while the shell that it
    /// renders on a miss waits for a resource, before a response exists.
    ShellCancelledBeforeHeaders,
    /// The body of the shell that the file fallback renders on a miss is
    /// dropped before its end.
    ShellBodyDroppedEarly,
    /// The body of the shell that the file fallback renders on a miss is read
    /// to its end.
    ShellBodyCompleted,
    /// The file fallback serves a file.
    FileHit,
    /// The response of a server function that `handle_server_fns_with_context`
    /// dispatched is dropped before its body was read.
    ServerFnResponseDropped,
    /// A static route renders a page that declares no regeneration for a
    /// cache miss, and the page is published.
    StaticRenderEnded,
    /// The regeneration stream that the first render of a static page
    /// installed ends.
    RegenerationEnded,
    /// `generate_route_list_with_exclusions_and_ssg_and_context` returns
    /// from the walk of an app; the generator that it returns is kept until
    /// the runs of the hook are counted.
    RouteWalkEnded,
    /// A `RequestScope` opened before the request closes while a task polls
    /// the future of `handle_response_inner`, whose stream builder is
    /// pending.
    ScopeClosedWhileATaskHoldsThePage,
    /// A `RequestScope` opened before the request closes while the response
    /// of a route that `render_app_async_with_context` builds is kept
    /// unread.
    ScopeClosedWhileTheResponseOfARouteIsKept,
    /// A `RequestScope` opened before the request closes while the response
    /// of the shell that the file fallback renders on a miss is kept unread.
    ScopeClosedWhileTheShellIsKept,
    /// A `RequestScope` opened before the request closes while the response
    /// of a server function that `handle_server_fns_with_context` dispatched
    /// is kept unread.
    ScopeClosedWhileTheServerFnResponseIsKept,
}

#[server(name = CleanupHookProbe, prefix = "/cleanup_hook_scope", endpoint = "probe", server = crate::NtexServerFnBackend)]
async fn cleanup_hook_probe() -> Result<(), ServerFnError> {
    Ok(())
}

/// What the `on_cleanup` hook that the context callback registers saw, and
/// what the caller sees after the scope ended.
#[derive(Debug, PartialEq)]
struct HookScope {
    /// How often the hook ran.
    runs: usize,
    /// Whether an Owner was current in a run of the hook.
    current_owner: bool,
    /// The `CallerMarker` that the first run of the hook could read.
    caller_marker: Option<u8>,
    /// The `CallerMarker` that the context callback could read.
    context_marker: Option<u8>,
    /// Whether the Owner current after the end is the caller's.
    caller_restored_after: bool,
}

/// One run of the hook: whether an Owner was current and the
/// `CallerMarker` it could read.
struct HookRun {
    current_owner: bool,
    caller_marker: Option<u8>,
}

#[derive(Clone, Default)]
struct HookProbe {
    runs: Arc<Mutex<Vec<HookRun>>>,
    context_marker: Arc<Mutex<Option<u8>>>,
    /// Told when the hook runs.
    ran: Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>,
}

impl HookProbe {
    /// The context callback: records what it reads and registers the hook.
    fn context(&self) {
        *self.context_marker.lock().unwrap() = use_context::<CallerMarker>().map(|marker| marker.0);
        let runs = self.runs.clone();
        let ran = self.ran.clone();
        on_cleanup(move || {
            runs.lock().unwrap().push(HookRun {
                current_owner: Owner::current().is_some(),
                caller_marker: use_context::<CallerMarker>().map(|marker| marker.0),
            });
            if let Some(ran) = ran.lock().unwrap().take() {
                let _ = ran.send(());
            }
        });
    }
}

/// An app with two static pages: `/static` declares no regeneration, and
/// `/subscribed` declares a regeneration stream that ends, without an event,
/// when `subscription_end` is told.
fn static_hook_app(
    subscription_end: Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
) -> impl IntoView {
    use leptos_router::{
        SsrMode,
        components::{Route, Router, Routes},
        path,
        static_routes::StaticRoute,
    };
    let subscribed = StaticRoute::new().regenerate(move |_| {
        let end = subscription_end
            .lock()
            .unwrap()
            .take()
            .expect("one regeneration stream per run");
        futures::StreamExt::filter_map(futures::stream::once(end), |_| {
            futures::future::ready(None::<()>)
        })
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/static") ssr=SsrMode::Static(StaticRoute::new()) view=|| "static page"/>
                <Route path=path!("/subscribed") ssr=SsrMode::Static(subscribed) view=|| "subscribed page"/>
            </Routes>
        </Router>
    }
}

/// Drives `stage` until the reactive scope of the probed hook ended, and
/// returns whether the Owner current afterwards is `caller`, with what the
/// stage keeps until the runs of the hook are counted: the generator of
/// [`Stage::RouteWalkEnded`] and the responses that the stages of a closing
/// scope keep.
async fn end_request(
    stage: Stage,
    probe: HookProbe,
    caller: Option<Owner>,
) -> (bool, Option<Box<dyn std::any::Any>>) {
    let mut kept = None;
    match stage {
        Stage::CancelledBeforeHeaders | Stage::BodyDroppedEarly | Stage::BodyCompleted => {
            let context = probe.clone();
            let mut response = handle_response_inner(
                move || context.context(),
                || "page",
                test::TestRequest::get().uri("/").to_http_request(),
                ntex::http::Payload::None,
                match stage {
                    Stage::CancelledBeforeHeaders => pending_builder,
                    _ => ready_body,
                },
            );
            match stage {
                Stage::CancelledBeforeHeaders => {
                    assert!(
                        futures::poll!(response.as_mut()).is_pending(),
                        "the fixture must stop before a response exists"
                    );
                    drop(response);
                }
                Stage::BodyDroppedEarly => drop(response.await),
                _ => {
                    let mut response = response.await;
                    let body = test::load_stream(response.take_body()).await.unwrap();
                    assert!(!body.is_empty(), "the page must have a body");
                    drop(response);
                }
            }
        }
        Stage::ShellCancelledBeforeHeaders
        | Stage::ShellBodyDroppedEarly
        | Stage::ShellBodyCompleted
        | Stage::FileHit
        | Stage::ScopeClosedWhileTheShellIsKept => {
            let root = super::support::root::TempRoot::new("cleanup_hook_scope");
            std::fs::write(root.path().join("hello.txt"), "world").unwrap();
            let options = LeptosOptions::builder()
                .output_name("cleanup_hook_scope")
                .site_root(root.path().to_string_lossy().into_owned())
                .site_pkg_dir("")
                .build();
            let context = probe.clone();
            let (waits, shell_waits) = futures::channel::oneshot::channel::<()>();
            let waits = Arc::new(Mutex::new(Some(waits)));
            let app = test::init_service(ntex::web::App::new().with_config(ntex::web::WebAppConfig::new().set_value(options)).route(
                "/{tail}*",
                crate::file_and_error_handler_with_context::<_, (), ()>(
                    move || context.context(),
                    move |_| match stage {
                        Stage::ShellCancelledBeforeHeaders => {
                            let waits = waits.clone();
                            let loaded = Resource::new(
                                || (),
                                move |_| {
                                    let waits = waits.lock().unwrap().take();
                                    async move {
                                        if let Some(waits) = waits {
                                            let _ = waits.send(());
                                        }
                                        futures::future::pending::<u8>().await
                                    }
                                },
                            );
                            view! { <Suspense fallback=|| "loading">{move || Suspend::new(async move { loaded.await })}</Suspense> }.into_any()
                        }
                        _ => view! { <p>"missing"</p> }.into_any(),
                    },
                ),
            ))
            .await;
            let uri = match stage {
                Stage::FileHit => "/hello.txt",
                _ => "/missing.txt",
            };
            let request = test::TestRequest::with_uri(uri).to_request();
            if let Stage::ScopeClosedWhileTheShellIsKept = stage {
                let scope = crate::RequestScope::new();
                let response = test::call_service(&app, request).await;
                assert_eq!(response.status(), 404, "the shell answers the miss");
                drop(scope);
                kept = Some(Box::new(response) as Box<dyn std::any::Any>);
            } else if let Stage::ShellCancelledBeforeHeaders = stage {
                let call = std::pin::pin!(test::call_service(&app, request));
                let first = futures::future::select(call, shell_waits);
                match super::support::runtime::within("the shell waits for its resource", first)
                    .await
                {
                    futures::future::Either::Left(_) => {
                        panic!("the fixture must stop before a response exists")
                    }
                    futures::future::Either::Right((waits, _)) => {
                        waits.expect("the shell reports its wait");
                    }
                }
            } else {
                let response = test::call_service(&app, request).await;
                match stage {
                    Stage::ShellBodyDroppedEarly => drop(response),
                    _ => {
                        let body = test::read_body(response).await;
                        assert!(!body.is_empty(), "the response must have a body");
                    }
                }
            }
        }
        Stage::ServerFnResponseDropped | Stage::ScopeClosedWhileTheServerFnResponseIsKept => {
            let context = probe.clone();
            let app = test::init_service(ntex::web::App::new().service(
                ntex::web::resource("/cleanup_hook_scope/probe").route(
                    crate::handle_server_fns_with_context(move || context.context()),
                ),
            ))
            .await;
            let scope = matches!(stage, Stage::ScopeClosedWhileTheServerFnResponseIsKept)
                .then(crate::RequestScope::new);
            let response = test::call_service(
                &app,
                test::TestRequest::post()
                    .uri("/cleanup_hook_scope/probe")
                    .to_request(),
            )
            .await;
            assert!(
                response.status().is_success(),
                "the server function must answer"
            );
            match scope {
                Some(scope) => {
                    drop(scope);
                    kept = Some(Box::new(response) as Box<dyn std::any::Any>);
                }
                None => drop(response),
            }
        }
        Stage::StaticRenderEnded | Stage::RegenerationEnded => {
            use crate::LeptosRoutes;
            let root = super::support::root::TempRoot::new("cleanup_hook_scope_static");
            let options = LeptosOptions::builder()
                .output_name("cleanup_hook_scope_static")
                .site_root(root.path().to_string_lossy().into_owned())
                .site_pkg_dir("")
                .build();
            let (end_subscription, subscription_end) = futures::channel::oneshot::channel();
            let subscription_end = Arc::new(Mutex::new(Some(subscription_end)));
            let app_fn = move || static_hook_app(subscription_end.clone());
            let (routes, generator) =
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    app_fn.clone(),
                    None,
                    || {},
                );
            drop(generator);
            let context = probe.clone();
            let app = test::init_service(
                ntex::web::App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
                    .leptos_routes_with_context(routes, move || context.context(), app_fn),
            )
            .await;
            let uri = match stage {
                Stage::StaticRenderEnded => "/static",
                _ => "/subscribed",
            };
            let response =
                test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
            assert!(
                response.status().is_success(),
                "the static route must answer"
            );
            let body = test::read_body(response).await;
            assert!(!body.is_empty(), "the static page must have a body");
            if matches!(stage, Stage::RegenerationEnded) {
                let (ran, hook_ran) = futures::channel::oneshot::channel();
                *probe.ran.lock().unwrap() = Some(ran);
                end_subscription
                    .send(())
                    .expect("the regeneration stream waits for its end");
                super::support::runtime::within(
                    "the hook runs once the regeneration stream ends",
                    hook_ran,
                )
                .await
                .expect("the hook reports its run");
            }
        }
        Stage::ScopeClosedWhileTheResponseOfARouteIsKept => {
            let context = probe.clone();
            let app = test::init_service(
                ntex::web::App::new()
                    .with_config(
                        ntex::web::WebAppConfig::new().set_value(
                            LeptosOptions::builder()
                                .output_name("cleanup_hook_scope")
                                .build(),
                        ),
                    )
                    .route(
                        "/page",
                        crate::render_app_async_with_context(
                            move || context.context(),
                            || "page",
                            leptos_router::Method::Get,
                        ),
                    ),
            )
            .await;
            let scope = crate::RequestScope::new();
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/page").to_request()).await;
            assert!(response.status().is_success(), "the route answers");
            drop(scope);
            kept = Some(Box::new(response) as Box<dyn std::any::Any>);
        }
        Stage::ScopeClosedWhileATaskHoldsThePage => {
            let scope = crate::RequestScope::new();
            let context = probe.clone();
            let mut response = handle_response_inner(
                move || context.context(),
                || "page",
                test::TestRequest::get().uri("/").to_http_request(),
                ntex::http::Payload::None,
                pending_builder,
            );
            let (polled, first_poll) = futures::channel::oneshot::channel::<()>();
            let mut polled = Some(polled);
            drop(ntex::rt::spawn(std::future::poll_fn(move |cx| {
                let poll = response.as_mut().poll(cx);
                if let Some(polled) = polled.take() {
                    let _ = polled.send(());
                }
                poll.map(drop)
            })));
            super::support::runtime::within("the task polls the page", first_poll)
                .await
                .expect("the task reports its poll");
            drop(scope);
        }
        Stage::RouteWalkEnded => {
            let context = probe.clone();
            let (_routes, generator) =
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    || view! { <p>"walked"</p> },
                    None,
                    move || context.context(),
                );
            kept = Some(Box::new(generator) as Box<dyn std::any::Any>);
        }
    }
    (Owner::current() == caller, kept)
}

fn hook_scope(caller: Caller, stage: Stage) -> HookScope {
    support::runtime::run(move || async move {
        let probe = HookProbe::default();
        let (restored, kept) = match caller {
            Caller::Marked => {
                let owner = Owner::new();
                owner.with(|| provide_context(CallerMarker(7)));
                leptos::reactive::computed::ScopedFuture {
                    owner: owner.clone(),
                    observer: None,
                    fut: end_request(stage, probe.clone(), Some(owner)),
                }
                .await
            }
            Caller::Absent => end_request(stage, probe.clone(), None).await,
        };
        let runs = probe.runs.lock().unwrap();
        let scope = HookScope {
            runs: runs.len(),
            current_owner: runs.iter().any(|run| run.current_owner),
            caller_marker: runs.first().and_then(|run| run.caller_marker),
            context_marker: *probe.context_marker.lock().unwrap(),
            caller_restored_after: restored,
        };
        drop(runs);
        drop(kept);
        scope
    })
}

lets_expect! {
    expect(hook_scope(caller, stage)) as cleanup_hook_scope {
        let caller = Caller::Marked;
        let stage = Stage::BodyCompleted;

        to runs_the_hook_once_without_an_owner_and_restores_the_caller {
            equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
        }
        when the_page_body_is_dropped_before_its_end {
            let stage = Stage::BodyDroppedEarly;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_page_is_cancelled_before_its_headers {
            let stage = Stage::CancelledBeforeHeaders;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_fallback_shell_body_is_read_to_its_end {
            let stage = Stage::ShellBodyCompleted;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_fallback_shell_body_is_dropped_before_its_end {
            let stage = Stage::ShellBodyDroppedEarly;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_fallback_is_cancelled_before_the_headers_of_its_shell {
            let stage = Stage::ShellCancelledBeforeHeaders;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_fallback_serves_a_file {
            let stage = Stage::FileHit;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_response_of_a_server_function_is_dropped {
            let stage = Stage::ServerFnResponseDropped;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_static_render_of_a_page_ends {
            let stage = Stage::StaticRenderEnded;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_regeneration_stream_of_a_static_page_ends {
            let stage = Stage::RegenerationEnded;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_route_walk_of_an_app_ends {
            let stage = Stage::RouteWalkEnded;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_request_scope_closes_while_a_task_holds_the_page {
            let stage = Stage::ScopeClosedWhileATaskHoldsThePage;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_request_scope_closes_while_the_response_of_a_route_of_render_app_async_is_kept {
            let stage = Stage::ScopeClosedWhileTheResponseOfARouteIsKept;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_request_scope_closes_while_the_response_of_the_fallback_shell_is_kept {
            let stage = Stage::ScopeClosedWhileTheShellIsKept;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }
        when the_request_scope_closes_while_the_response_of_a_server_function_is_kept {
            let stage = Stage::ScopeClosedWhileTheServerFnResponseIsKept;
            to runs_the_hook_once_without_an_owner_and_restores_the_caller {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
        }

        when there_is_no_caller_owner {
            let caller = Caller::Absent;

            to runs_the_hook_once_without_an_owner_and_leaves_none {
                equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
            }
            when the_page_body_is_dropped_before_its_end {
                let stage = Stage::BodyDroppedEarly;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_page_is_cancelled_before_its_headers {
                let stage = Stage::CancelledBeforeHeaders;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_fallback_shell_body_is_read_to_its_end {
                let stage = Stage::ShellBodyCompleted;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_fallback_shell_body_is_dropped_before_its_end {
                let stage = Stage::ShellBodyDroppedEarly;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_fallback_is_cancelled_before_the_headers_of_its_shell {
                let stage = Stage::ShellCancelledBeforeHeaders;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_fallback_serves_a_file {
                let stage = Stage::FileHit;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_response_of_a_server_function_is_dropped {
                let stage = Stage::ServerFnResponseDropped;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_static_render_of_a_page_ends {
                let stage = Stage::StaticRenderEnded;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_regeneration_stream_of_a_static_page_ends {
                let stage = Stage::RegenerationEnded;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_route_walk_of_an_app_ends {
                let stage = Stage::RouteWalkEnded;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_request_scope_closes_while_a_task_holds_the_page {
                let stage = Stage::ScopeClosedWhileATaskHoldsThePage;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_request_scope_closes_while_the_response_of_a_route_of_render_app_async_is_kept {
                let stage = Stage::ScopeClosedWhileTheResponseOfARouteIsKept;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_request_scope_closes_while_the_response_of_the_fallback_shell_is_kept {
                let stage = Stage::ScopeClosedWhileTheShellIsKept;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
            when the_request_scope_closes_while_the_response_of_a_server_function_is_kept {
                let stage = Stage::ScopeClosedWhileTheServerFnResponseIsKept;
                to runs_the_hook_once_without_an_owner_and_leaves_none {
                    equal(HookScope { runs: 1, current_owner: false, caller_marker: None, context_marker: None, caller_restored_after: true })
                }
            }
        }
    }
}

/// A page whose stream yields its first chunk and then waits.
fn first_chunk_then_waits(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(async {
        Box::pin(futures::StreamExt::chain(
            futures::stream::iter(["<!DOCTYPE html><html><head></head><body>ready".to_owned()]),
            futures::stream::pending(),
        )) as PinnedStream<String>
    })
}

/// What the page that `handle_response_inner` renders waits for when the
/// request scope of its request closes.
#[derive(Clone, Copy)]
enum PageWaits {
    /// The page waits for its stream, before its response exists.
    ForItsResponse,
    /// The body of its response waits for its next chunk.
    InItsBody,
}

/// What the task that polls the future of `handle_response_inner`, or the
/// body of its response, next gets.
#[derive(Debug, PartialEq)]
enum Next {
    /// It waits.
    Pending,
    /// The response, with its status and whether its body is empty.
    Response(u16, bool),
    /// An error of the body.
    BodyError,
}

/// Counts the wakes of a task.
struct Wakes(AtomicUsize);

impl std::task::Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Whether the close of a `RequestScope` opened before the request, in the
/// future that a System of `runner` polls, wakes the task that polls the
/// page of `handle_response_inner`, which waits as `waits` says, and what
/// that task gets at its next poll. The application registers a
/// `PanicResponse` that answers `418`.
fn after_the_request_scope_closes(waits: PageWaits, runner: SystemRuns) -> (bool, Next) {
    use ntex::http::body::MessageBody as _;
    runner.run(move || async move {
        let scope = crate::RequestScope::new();
        let wakes = Arc::new(Wakes(AtomicUsize::new(0)));
        let waker = std::task::Waker::from(wakes.clone());
        let mut cx = Context::from_waker(&waker);
        let woken;
        let mut response = handle_response_inner(
            || {},
            || "page",
            test::TestRequest::get()
                .uri("/")
                .app_value(crate::PanicResponse::new(|_| {
                    ntex::web::HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT).build()
                }))
                .to_http_request(),
            ntex::http::Payload::None,
            match waits {
                PageWaits::ForItsResponse => pending_builder,
                PageWaits::InItsBody => first_chunk_then_waits,
            },
        );
        let next = match waits {
            PageWaits::ForItsResponse => {
                assert!(
                    response.as_mut().poll(&mut cx).is_pending(),
                    "the page waits for its stream"
                );
                let before = wakes.0.load(Ordering::SeqCst);
                drop(scope);
                woken = wakes.0.load(Ordering::SeqCst) > before;
                match response.as_mut().poll(&mut cx) {
                    Poll::Ready(mut response) => {
                        let body = test::load_stream(response.take_body()).await.unwrap();
                        Next::Response(response.status().as_u16(), body.is_empty())
                    }
                    Poll::Pending => Next::Pending,
                }
            }
            PageWaits::InItsBody => {
                let mut response = response.await;
                let mut body = response.take_body();
                assert!(
                    matches!(body.poll_next_chunk(&mut cx), Poll::Ready(Some(Ok(_)))),
                    "the body yields its first chunk"
                );
                assert!(
                    body.poll_next_chunk(&mut cx).is_pending(),
                    "the body waits for its next chunk"
                );
                let before = wakes.0.load(Ordering::SeqCst);
                drop(scope);
                woken = wakes.0.load(Ordering::SeqCst) > before;
                match body.poll_next_chunk(&mut cx) {
                    Poll::Ready(Some(Err(_))) => Next::BodyError,
                    Poll::Ready(other) => panic!(
                        "the body of the fixture waits, so it gives no {}",
                        if other.is_some() { "chunk" } else { "end" }
                    ),
                    Poll::Pending => Next::Pending,
                }
            }
        };
        (woken, next)
    })
}

lets_expect! {
    expect(after_the_request_scope_closes(waits, runner)) as the_page_of_a_request_whose_scope_closes {
        let waits = PageWaits::ForItsResponse;
        let runner = SystemRuns::WithARequestRuntime;
        to wakes_its_task_and_answers_500_with_an_empty_body { equal((true, Next::Response(500, true))) }
        when its_body_waits_for_its_next_chunk {
            let waits = PageWaits::InItsBody;
            to wakes_its_task_and_ends_its_body_with_an_error { equal((true, Next::BodyError)) }
        }
        when the_system_runs_without_a_request_runtime {
            let runner = SystemRuns::WithoutARequestRuntime;
            to wakes_its_task_and_answers_500_with_an_empty_body { equal((true, Next::Response(500, true))) }
            when its_body_waits_for_its_next_chunk {
                let waits = PageWaits::InItsBody;
                to wakes_its_task_and_ends_its_body_with_an_error { equal((true, Next::BodyError)) }
            }
        }
    }
}

/// Tells the fixture that the dispatch of `waiting_probe` waits.
#[derive(Clone)]
struct DispatchWaits(Arc<Mutex<Option<futures::channel::oneshot::Sender<()>>>>);

#[server(name = WaitingProbe, prefix = "/scope_close", endpoint = "waits", server = crate::NtexServerFnBackend)]
async fn waiting_probe() -> Result<(), ServerFnError> {
    if let Some(DispatchWaits(waits)) = use_context::<DispatchWaits>()
        && let Some(waits) = waits.lock().unwrap().take()
    {
        let _ = waits.send(());
    }
    futures::future::pending::<()>().await;
    Ok(())
}

/// The status of the response to a request of a server function that
/// `handle_server_fns_with_context` dispatches, and whether its body is
/// empty, when a `RequestScope` opened before the request closes, in the
/// future that a System of `runner` polls, while the function waits. The
/// application registers a `PanicResponse` that answers `418`.
fn dispatch_after_the_request_scope_closes(runner: SystemRuns) -> (u16, bool) {
    runner.run(move || async move {
        let scope = crate::RequestScope::new();
        let (waits, dispatch_waits) = futures::channel::oneshot::channel();
        let waits = DispatchWaits(Arc::new(Mutex::new(Some(waits))));
        let app = test::init_service(
            ntex::web::App::new()
                .with_config(
                    ntex::web::WebAppConfig::new().set_value(crate::PanicResponse::new(|_| {
                        ntex::web::HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT)
                            .build()
                    })),
                )
                .service(ntex::web::resource("/scope_close/waits").route(
                    crate::handle_server_fns_with_context(move || provide_context(waits.clone())),
                )),
        )
        .await;
        let mut call = std::pin::pin!(test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/scope_close/waits")
                .to_request(),
        ));
        let first = futures::future::select(call.as_mut(), dispatch_waits);
        match super::support::runtime::within("the server function waits", first).await {
            futures::future::Either::Left(_) => {
                panic!("the fixture must stop before a response exists")
            }
            futures::future::Either::Right((waits, _)) => {
                waits.expect("the server function reports its wait");
            }
        }
        drop(scope);
        let response =
            super::support::runtime::within("the dispatch answers once its scope closed", call)
                .await;
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        (status, body.is_empty())
    })
}

lets_expect! {
    expect(dispatch_after_the_request_scope_closes(runner)) as the_dispatch_of_a_server_function_whose_request_scope_closes {
        let runner = SystemRuns::WithARequestRuntime;
        to answers_500_with_an_empty_body { equal((500, true)) }
        when the_system_runs_without_a_request_runtime {
            let runner = SystemRuns::WithoutARequestRuntime;
            to answers_500_with_an_empty_body { equal((500, true)) }
        }
    }
}

/// Counts the runs of the application code that a fixture gives.
#[derive(Clone, Default)]
struct Runs(Arc<AtomicUsize>);

/// What the future of `handle_response_inner` gave at its first poll, which
/// an `on_cleanup` hook of a page made while a `RequestScope` opened by hand
/// in the future that a System of `runner` polls was dropped, for a second
/// page of the native request of that page, and how many times the `app_fn`
/// of that second page ran. The application registers a `PanicResponse`
/// that answers `418`; the first poll gives the status of the response and
/// whether its body is empty, or `None` while it waits.
fn answered_by_a_cleanup_hook_of_a_page(runner: SystemRuns) -> (Option<(u16, bool)>, usize) {
    use ntex::http::body::{BodySize, MessageBody as _};
    runner.run(move || async move {
        let scope = crate::RequestScope::new();
        let answered = Arc::new(Mutex::new(None));
        let runs = Runs::default();
        let page = {
            let answered = answered.clone();
            let runs = runs.clone();
            move || {
                let request = expect_context::<crate::Request>();
                on_cleanup(move || {
                    let second = {
                        let runs = runs.clone();
                        move || {
                            runs.0.fetch_add(1, Ordering::SeqCst);
                            "second"
                        }
                    };
                    let mut response = handle_response_inner(
                        || {},
                        second,
                        request.into_inner(),
                        ntex::http::Payload::None,
                        ready_body,
                    );
                    let mut cx = Context::from_waker(std::task::Waker::noop());
                    let first_poll = match response.as_mut().poll(&mut cx) {
                        Poll::Ready(response) => Some((
                            response.status().as_u16(),
                            matches!(
                                response.body().size(),
                                BodySize::None | BodySize::Empty | BodySize::Sized(0)
                            ),
                        )),
                        Poll::Pending => None,
                    };
                    *answered.lock().unwrap() = Some(first_poll);
                });
                "first"
            }
        };
        let kept = handle_response_inner(
            || {},
            page,
            test::TestRequest::get()
                .uri("/")
                .app_value(crate::PanicResponse::new(|_| {
                    ntex::web::HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT).build()
                }))
                .to_http_request(),
            ntex::http::Payload::None,
            ready_body,
        )
        .await;
        drop(scope);
        drop(kept);
        let answered = answered
            .lock()
            .unwrap()
            .take()
            .expect("the hook of the page ran when its request scope closed");
        (answered, runs.0.load(Ordering::SeqCst))
    })
}

thread_local! {
    /// The `RequestScope` that the middleware of
    /// `closed_by_its_middleware` drops.
    static CLOSED_BY_THE_MIDDLEWARE: std::cell::RefCell<Option<crate::RequestScope>> =
        const { std::cell::RefCell::new(None) };
}

#[server(name = ClosedByItsMiddleware, prefix = "/scope_close", endpoint = "closed_by_its_middleware", server = crate::NtexServerFnBackend)]
#[middleware(DropsTheRequestScope)]
async fn closed_by_its_middleware() -> Result<(), ServerFnError> {
    if let Some(Runs(runs)) = use_context::<Runs>() {
        runs.fetch_add(1, Ordering::SeqCst);
    }
    Ok(())
}

/// A middleware whose `layer` drops the `RequestScope` that
/// `CLOSED_BY_THE_MIDDLEWARE` keeps on its thread.
struct DropsTheRequestScope;

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse>
    for DropsTheRequestScope
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        drop(CLOSED_BY_THE_MIDDLEWARE.with(|scope| scope.borrow_mut().take()));
        inner
    }
}

/// The status of the response to a request of `closed_by_its_middleware`
/// that `handle_server_fns_with_context` dispatches in a `RequestScope`
/// opened by hand in the future that a System of `runner` polls, which the
/// middleware of the function drops, whether its body is empty, how many
/// times the context callback of the handler ran, and how many times the
/// body of the function ran. The application registers a `PanicResponse`
/// that answers `418`.
fn dispatched_after_its_middleware_closed_its_scope(
    runner: SystemRuns,
) -> (u16, bool, usize, usize) {
    runner.run(move || async move {
        CLOSED_BY_THE_MIDDLEWARE
            .with(|scope| *scope.borrow_mut() = Some(crate::RequestScope::new()));
        let context_runs = Runs::default();
        let runs = Runs::default();
        let app = test::init_service(
            ntex::web::App::new()
                .with_config(
                    ntex::web::WebAppConfig::new().set_value(crate::PanicResponse::new(|_| {
                        ntex::web::HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT)
                            .build()
                    })),
                )
                .service(
                    ntex::web::resource("/scope_close/closed_by_its_middleware").route(
                        crate::handle_server_fns_with_context({
                            let context_runs = context_runs.clone();
                            let runs = runs.clone();
                            move || {
                                context_runs.0.fetch_add(1, Ordering::SeqCst);
                                provide_context(runs.clone());
                            }
                        }),
                    ),
                ),
        )
        .await;
        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/scope_close/closed_by_its_middleware")
                .to_request(),
        )
        .await;
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        drop(CLOSED_BY_THE_MIDDLEWARE.with(|scope| scope.borrow_mut().take()));
        (
            status,
            body.is_empty(),
            context_runs.0.load(Ordering::SeqCst),
            runs.0.load(Ordering::SeqCst),
        )
    })
}

lets_expect! {
    expect(answered_by_a_cleanup_hook_of_a_page(runner)) as a_page_that_a_cleanup_hook_renders_while_its_request_scope_closes {
        let runner = SystemRuns::WithARequestRuntime;
        to answers_500_with_an_empty_body_without_running_its_app { equal((Some((500, true)), 0)) }
        when the_system_runs_without_a_request_runtime {
            let runner = SystemRuns::WithoutARequestRuntime;
            to answers_500_with_an_empty_body_without_running_its_app { equal((Some((500, true)), 0)) }
        }
    }

    expect(dispatched_after_its_middleware_closed_its_scope(runner)) as a_server_function_whose_middleware_closes_its_request_scope {
        let runner = SystemRuns::WithARequestRuntime;
        to answers_500_with_an_empty_body_without_running_its_context_callback_or_its_body {
            equal((500, true, 0, 0))
        }
        when the_system_runs_without_a_request_runtime {
            let runner = SystemRuns::WithoutARequestRuntime;
            to answers_500_with_an_empty_body_without_running_its_context_callback_or_its_body {
                equal((500, true, 0, 0))
            }
        }
    }
}
