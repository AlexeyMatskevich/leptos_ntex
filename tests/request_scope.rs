//! Request context across asynchronous rendering and streamed output lifetimes.

mod support;

use futures::{FutureExt, Stream, future::poll_fn};
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_ntex_unofficial as adapter;
use leptos_ntex_unofficial::{handle_response_inner, handle_server_fns_with_context};
use lets_expect::*;
use ntex::{
    http::body::{Body, MessageBody, ResponseBody},
    web::{App, test},
};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

#[derive(Clone, Copy)]
struct Marker(u8);
fn marker() -> Option<u8> {
    use_context::<Marker>().map(|v| v.0)
}
/// A context that every fixture gives each request, with or without a value.
#[derive(Clone, Copy)]
struct InRequest;
/// What a part of the work of a request finds where it runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    /// The contexts of the request, with the value of its marker.
    Request(Option<u8>),
    /// No context of the request.
    NoRequest,
}
fn seen() -> Seen {
    match use_context::<InRequest>() {
        Some(InRequest) => Seen::Request(marker()),
        None => Seen::NoRequest,
    }
}
/// The contexts that the application of a fixture gives a request.
fn provide_request(value: Option<u8>) {
    provide_context(InRequest);
    if let Some(value) = value {
        provide_context(Marker(value));
    }
}

/// The part of the work of a page that reads the context, and how it ends,
/// as [`Stage::script`] says.
#[derive(Clone, Copy)]
enum Stage {
    Setup,
    Body,
    CancelSetup,
    CancelBody,
    Deferred,
    CancelDeferred,
}

/// What the application registers as deferred work of the page.
#[derive(Clone, Copy)]
enum Deferring {
    Nothing,
    /// Work that yields once and then records the marker in `resumed`.
    WorkThatResumes,
    /// Work that records the marker in `resumed` and then waits forever,
    /// holding a [`DropProbe`].
    WorkThatWaitsHoldingAProbe,
}

/// What the stream builder of the page returns.
#[derive(Clone, Copy)]
enum Building {
    /// A future that waits forever, holding a [`DropProbe`].
    WaitsHoldingAProbe,
    /// A future that yields once, records the marker in `resumed`, drops its
    /// [`DropProbe`] and gives a page with that marker.
    ThePageAfterASuspension,
    /// A future that gives the page `deferred` at once.
    ThePageAtOnce,
    /// A future that gives a [`LazyBody`] at once.
    ALazyBody,
}

/// How the request of the page is driven before the future of its response
/// is dropped.
#[derive(Clone, Copy)]
enum Driving {
    /// The future of the response is polled once, and waits.
    OnePoll,
    /// The future of the response is polled until the deferred work records
    /// `resumed`.
    UntilTheDeferredWorkResumes,
    /// The response is awaited and its body read.
    ReadsTheBody,
    /// The response is awaited and dropped unread.
    DropsTheResponse,
}

#[derive(Clone, Copy)]
struct Script {
    deferring: Deferring,
    building: Building,
    driving: Driving,
}

impl Stage {
    /// What each place of the page fixture does for this stage.
    fn script(self) -> Script {
        let (deferring, building, driving) = match self {
            Self::Setup => (
                Deferring::Nothing,
                Building::ThePageAfterASuspension,
                Driving::ReadsTheBody,
            ),
            Self::Body => (
                Deferring::Nothing,
                Building::ALazyBody,
                Driving::ReadsTheBody,
            ),
            Self::CancelSetup => (
                Deferring::Nothing,
                Building::WaitsHoldingAProbe,
                Driving::OnePoll,
            ),
            Self::CancelBody => (
                Deferring::Nothing,
                Building::ALazyBody,
                Driving::DropsTheResponse,
            ),
            Self::Deferred => (
                Deferring::WorkThatResumes,
                Building::ThePageAtOnce,
                Driving::ReadsTheBody,
            ),
            Self::CancelDeferred => (
                Deferring::WorkThatWaitsHoldingAProbe,
                Building::ThePageAtOnce,
                Driving::UntilTheDeferredWorkResumes,
            ),
        };
        Script {
            deferring,
            building,
            driving,
        }
    }
}
#[derive(Default)]
struct Observations {
    initial: Mutex<Option<Seen>>,
    resumed: Mutex<Option<Seen>>,
    dropped: Mutex<Option<Seen>>,
    stored_on_drop: Mutex<Option<i32>>,
    cleaned: AtomicUsize,
    release_body: AtomicBool,
    body_waker: futures::task::AtomicWaker,
}
#[derive(Clone)]
struct ProbeState(Arc<Observations>, Building);
struct DropProbe {
    state: Arc<Observations>,
    stored: StoredValue<i32>,
}
impl DropProbe {
    fn new(state: Arc<Observations>) -> Self {
        Self {
            state,
            stored: StoredValue::new(314),
        }
    }
}
impl Drop for DropProbe {
    fn drop(&mut self) {
        *self.state.dropped.lock().unwrap() = Some(seen());
        *self.state.stored_on_drop.lock().unwrap() = self.stored.try_get_value();
    }
}
struct LazyBody {
    probe: DropProbe,
    emitted_shell: bool,
    emitted_tail: bool,
}
impl Stream for LazyBody {
    type Item = String;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<String>> {
        if !self.emitted_shell {
            self.emitted_shell = true;
            return Poll::Ready(Some(
                "<!DOCTYPE html><html><head></head><body>shell".to_owned(),
            ));
        }
        self.probe.state.body_waker.register(cx.waker());
        if !self.probe.state.release_body.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        if self.emitted_tail {
            return Poll::Ready(None);
        }
        self.emitted_tail = true;
        let value = marker();
        *self.probe.state.resumed.lock().unwrap() = Some(seen());
        Poll::Ready(Some(format!("context:{value:?}</body></html>")))
    }
}
async fn yield_once() {
    let mut yielded = false;
    poll_fn(move |cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}
fn builder(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    let ProbeState(state, building) = expect_context();
    *state.initial.lock().unwrap() = Some(seen());
    match building {
        Building::WaitsHoldingAProbe => {
            let probe = DropProbe::new(state);
            Box::pin(async move {
                let _probe = probe;
                futures::future::pending().await
            })
        }
        Building::ThePageAfterASuspension => {
            let probe = DropProbe::new(state.clone());
            Box::pin(async move {
                yield_once().await;
                let value = marker();
                *state.resumed.lock().unwrap() = Some(seen());
                // Keep the destructor after the suspension, including cancellation.
                drop(probe);
                Box::pin(futures::stream::once(async move {
                    format!(
                        "<!DOCTYPE html><html><head></head><body>context:{value:?}</body></html>"
                    )
                })) as PinnedStream<String>
            })
        }
        Building::ThePageAtOnce => Box::pin(async {
            Box::pin(futures::stream::once(async {
                "<!DOCTYPE html><html><head></head><body>deferred</body></html>".to_owned()
            })) as PinnedStream<String>
        }),
        Building::ALazyBody => {
            let probe = DropProbe::new(state);
            Box::pin(async move {
                Box::pin(LazyBody {
                    probe,
                    emitted_shell: false,
                    emitted_tail: false,
                }) as PinnedStream<String>
            })
        }
    }
}

#[derive(Debug)]
struct ResultState {
    initial: Option<Seen>,
    resumed: Option<Seen>,
    dropped: Option<Seen>,
    stored_on_drop: Option<i32>,
    /// The markers of the caller in [`Returns`], without repeats in a row.
    caller_after_poll: Vec<Option<u8>>,
    /// The marker of the caller after the fixture dropped what the adapter
    /// gave.
    caller_after_drop: Option<u8>,
    /// Whether an Owner was current on the thread of the caller at any point
    /// of [`Returns`] or after the fixture dropped what the adapter gave.
    owner_left_current: bool,
    cleaned: usize,
    body: String,
}
/// What the thread of the caller holds at one point after the call.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Caller {
    marker: Option<u8>,
    has_an_owner: bool,
}
fn caller_now() -> Caller {
    Caller {
        marker: marker(),
        has_an_owner: Owner::current().is_some(),
    }
}
/// The thread of the caller after each return of the adapter to it: after
/// each poll of a future or of a body that the adapter gave, and where a
/// fixture notes it after a drop.
#[derive(Default)]
struct Returns(Vec<Caller>);
impl Returns {
    fn note(&mut self) {
        self.0.push(caller_now());
    }
    /// Polls `future` once.
    fn poll<F: Future + ?Sized>(
        &mut self,
        future: Pin<&mut F>,
        cx: &mut Context<'_>,
    ) -> Poll<F::Output> {
        let polled = future.poll(cx);
        self.note();
        polled
    }
    /// Polls `future` until it is ready.
    async fn drive<F: Future + ?Sized>(&mut self, mut future: Pin<&mut F>) -> F::Output {
        poll_fn(|cx| self.poll(future.as_mut(), cx)).await
    }
    /// Reads `body` to its end, chunk by chunk. A body that waits is released
    /// here, after the caller is noted: the tail of a [`LazyBody`] and the
    /// output of `context_output` come only after such a poll. The other
    /// fixtures give the adapter no stream that could wait.
    async fn read(&mut self, body: &mut ResponseBody<Body>, state: &Observations) -> String {
        let mut bytes = Vec::new();
        loop {
            let chunk = poll_fn(|cx| {
                let polled = body.poll_next_chunk(cx);
                self.note();
                if polled.is_pending() {
                    state.release_body.store(true, Ordering::SeqCst);
                    state.body_waker.wake();
                }
                polled
            })
            .await;
            match chunk {
                Some(chunk) => bytes.extend_from_slice(&chunk.expect("a chunk of the body")),
                None => break String::from_utf8(bytes).expect("a body in UTF-8"),
            }
        }
    }
}
fn collect(state: &Observations, returns: &Returns, end: Caller, body: String) -> ResultState {
    let mut caller_after_poll: Vec<Option<u8>> =
        returns.0.iter().map(|caller| caller.marker).collect();
    caller_after_poll.dedup();
    ResultState {
        initial: *state.initial.lock().unwrap(),
        resumed: *state.resumed.lock().unwrap(),
        dropped: *state.dropped.lock().unwrap(),
        stored_on_drop: *state.stored_on_drop.lock().unwrap(),
        caller_after_poll,
        caller_after_drop: end.marker,
        owner_left_current: returns
            .0
            .iter()
            .chain([&end])
            .any(|caller| caller.has_an_owner),
        cleaned: state.cleaned.load(Ordering::SeqCst),
        body,
    }
}
fn caller_scope(present: bool) -> Option<Owner> {
    present.then(|| {
        let owner = Owner::new_root(None);
        provide_context(Marker(7));
        owner
    })
}
fn ssr(stage: Stage, caller_present: bool, request_value: Option<u8>) -> ResultState {
    let script = stage.script();
    support::runtime::run(move || async move {
        let caller = caller_scope(caller_present);
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let mut future = handle_response_inner(
            move || {
                provide_request(request_value);
                provide_context(ProbeState(context_state.clone(), script.building));
                let clean = context_state.clone();
                on_cleanup(move || {
                    clean.cleaned.fetch_add(1, Ordering::SeqCst);
                });
                match script.deferring {
                    Deferring::Nothing => {}
                    Deferring::WorkThatResumes => Owner::current_shared_context()
                        .unwrap()
                        .defer_stream(Box::pin(async move {
                            yield_once().await;
                            *context_state.resumed.lock().unwrap() = Some(seen());
                        })),
                    Deferring::WorkThatWaitsHoldingAProbe => {
                        let probe = DropProbe::new(context_state);
                        Owner::current_shared_context()
                            .unwrap()
                            .defer_stream(Box::pin(async move {
                                *probe.state.resumed.lock().unwrap() = Some(seen());
                                futures::future::pending::<()>().await;
                                drop(probe);
                            }));
                    }
                }
            },
            || "shell",
            test::TestRequest::get().to_http_request(),
            ntex::http::Payload::None,
            builder,
        );
        let mut returns = Returns::default();
        let body = match script.driving {
            Driving::OnePoll => {
                let polled = poll_fn(|cx| Poll::Ready(returns.poll(future.as_mut(), cx))).await;
                assert!(polled.is_pending(), "the response must wait");
                String::new()
            }
            Driving::UntilTheDeferredWorkResumes => {
                poll_fn(|cx| {
                    assert!(
                        returns.poll(future.as_mut(), cx).is_pending(),
                        "the page must wait for its deferred work"
                    );
                    if state.resumed.lock().unwrap().is_some() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                String::new()
            }
            Driving::ReadsTheBody => {
                let mut response = returns.drive(future.as_mut()).await;
                let mut body = response.take_body();
                let text = returns.read(&mut body, &state).await;
                drop(body);
                drop(response);
                returns.note();
                text
            }
            Driving::DropsTheResponse => {
                let response = returns.drive(future.as_mut()).await;
                drop(response);
                returns.note();
                String::new()
            }
        };
        drop(future);
        let result = collect(&state, &returns, caller_now(), body);
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
/// The body contains `expected`.
fn contain(expected: &'static str) -> impl Fn(&String) -> AssertionResult {
    move |body| {
        if body.contains(expected) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected the body to contain {expected:?}, got {body:?}"
            )]))
        }
    }
}
lets_expect! {
    // For the code of an application: each part of the work that the adapter
    // runs for a request, including the destructor of work cancelled after
    // its first poll, runs in the scope of that request.
    expect(ssr(stage, caller_present, request_value)) as ssr_request_scope {
        let stage = Stage::Setup;
        let caller_present = true;
        let request_value = Some(42);
        to keeps_request_context_after_pending_setup {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(resumed) equal(Some(Seen::Request(Some(42)))),
            have(body) contain("context:Some(42)"),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when lazy_body_is_polled {
            let stage = Stage::Body;
            to keeps_request_context_after_headers {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(body) contain("context:Some(42)"),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when pending_setup_is_cancelled {
            let stage = Stage::CancelSetup;
            to keeps_request_scope_in_destructor {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when body_is_cancelled {
            let stage = Stage::CancelBody;
            to keeps_request_scope_in_destructor {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when deferred_work_resumes {
            let stage = Stage::Deferred;
            to keeps_request_context_in_deferred_poll {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when deferred_work_is_cancelled {
            let stage = Stage::CancelDeferred;
            to keeps_request_scope_in_destructor {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when caller_has_no_owner {
            let caller_present = false;
            to keeps_request_context_after_pending_setup {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(body) contain("context:Some(42)"),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
            when lazy_body_is_polled {
                let stage = Stage::Body;
                to keeps_request_context_after_headers {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(resumed) equal(Some(Seen::Request(Some(42)))),
                    have(body) contain("context:Some(42)"),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when pending_setup_is_cancelled {
                let stage = Stage::CancelSetup;
                to keeps_request_scope_in_destructor {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(dropped) equal(Some(Seen::Request(Some(42)))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when body_is_cancelled {
                let stage = Stage::CancelBody;
                to keeps_request_scope_in_destructor {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(dropped) equal(Some(Seen::Request(Some(42)))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when deferred_work_resumes {
                let stage = Stage::Deferred;
                to keeps_request_context_in_deferred_poll {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(resumed) equal(Some(Seen::Request(Some(42)))),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when deferred_work_is_cancelled {
                let stage = Stage::CancelDeferred;
                to keeps_request_scope_in_destructor {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(resumed) equal(Some(Seen::Request(Some(42)))),
                    have(dropped) equal(Some(Seen::Request(Some(42)))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            // Without a value of the request, the marker does not tell an
            // Owner of the request left current from no Owner; the leaves of
            // this context also observe whether an Owner is current.
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_after_pending_setup {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(body) contain("context:None"),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(owner_left_current) equal(false),
                    have(cleaned) equal(1)
                }
                when lazy_body_is_polled {
                    let stage = Stage::Body;
                    to finds_no_value_after_headers {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(resumed) equal(Some(Seen::Request(None))),
                        have(body) contain("context:None"),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
                when pending_setup_is_cancelled {
                    let stage = Stage::CancelSetup;
                    to finds_no_value_in_destructor {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(dropped) equal(Some(Seen::Request(None))),
                        have(stored_on_drop) equal(Some(314)),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
                when body_is_cancelled {
                    let stage = Stage::CancelBody;
                    to finds_no_value_in_destructor {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(dropped) equal(Some(Seen::Request(None))),
                        have(stored_on_drop) equal(Some(314)),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
                when deferred_work_resumes {
                    let stage = Stage::Deferred;
                    to finds_no_value_in_deferred_poll {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(resumed) equal(Some(Seen::Request(None))),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
                when deferred_work_is_cancelled {
                    let stage = Stage::CancelDeferred;
                    to finds_no_value_in_destructor {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(resumed) equal(Some(Seen::Request(None))),
                        have(dropped) equal(Some(Seen::Request(None))),
                        have(stored_on_drop) equal(Some(314)),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_after_pending_setup {
                have(initial) equal(Some(Seen::Request(None))),
                have(resumed) equal(Some(Seen::Request(None))),
                have(body) contain("context:None"),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
            when lazy_body_is_polled {
                let stage = Stage::Body;
                to does_not_inherit_caller_context_after_headers {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(body) contain("context:None"),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
            when pending_setup_is_cancelled {
                let stage = Stage::CancelSetup;
                to does_not_inherit_caller_context_in_destructor {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
            when body_is_cancelled {
                let stage = Stage::CancelBody;
                to does_not_inherit_caller_context_in_destructor {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
            when deferred_work_resumes {
                let stage = Stage::Deferred;
                to does_not_inherit_caller_context_in_deferred_poll {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
            when deferred_work_is_cancelled {
                let stage = Stage::CancelDeferred;
                to does_not_inherit_caller_context_in_destructor {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
        }
    }
}

#[server(name = ContextOutput, prefix = "/scope", endpoint = "output", output = server_fn::codec::StreamingText, server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn context_output() -> Result<server_fn::codec::TextStream, ServerFnError> {
    let state = expect_context::<Arc<Observations>>();
    *state.initial.lock().unwrap() = Some(seen());
    let probe = DropProbe::new(state.clone());
    Ok(server_fn::codec::TextStream::new(futures::stream::once(
        async move {
            poll_fn(|cx| {
                state.body_waker.register(cx.waker());
                if state.release_body.load(Ordering::SeqCst) {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await;
            let value = marker();
            *state.resumed.lock().unwrap() = Some(seen());
            drop(probe);
            Ok(format!("context:{value:?}"))
        },
    )))
}
/// What the client does with the output stream of a server function.
#[derive(Clone, Copy)]
enum Reading {
    Read,
    DroppedUnread,
}
fn server_output(reading: Reading, caller_present: bool, request_value: Option<u8>) -> ResultState {
    support::runtime::run(move || async move {
        let caller = caller_scope(caller_present);
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let app = test::init_service(App::new().service(
            ntex::web::resource("/scope/output").route(handle_server_fns_with_context(move || {
                provide_request(request_value);
                provide_context(context_state.clone());
                let clean = context_state.clone();
                on_cleanup(move || {
                    clean.cleaned.fetch_add(1, Ordering::SeqCst);
                });
            })),
        ))
        .await;
        let mut returns = Returns::default();
        let mut response = returns
            .drive(std::pin::pin!(test::call_service(
                &app,
                test::TestRequest::post().uri("/scope/output").to_request(),
            )))
            .await;
        assert_eq!(response.status(), ntex::http::StatusCode::OK);
        let body = match reading {
            Reading::DroppedUnread => String::new(),
            Reading::Read => returns.read(&mut response.take_body(), &state).await,
        };
        drop(response);
        returns.note();
        let result = collect(&state, &returns, caller_now(), body);
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
lets_expect! {
    expect(server_output(reading, caller_present, request_value)) as server_output_scope {
        let caller_present = true;
        let reading = Reading::Read;
        let request_value = Some(42);
        to keeps_request_scope_in_stream_poll {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(resumed) equal(Some(Seen::Request(Some(42)))),
            have(body) contain("context:Some(42)"),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when output_is_cancelled {
            let reading = Reading::DroppedUnread;
            to keeps_request_scope_in_stream_destructor {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when caller_has_no_owner {
            let caller_present = false;
            to keeps_request_scope_in_stream_poll {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(body) contain("context:Some(42)"),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
            when output_is_cancelled {
                let reading = Reading::DroppedUnread;
                to keeps_request_scope_in_stream_destructor {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(dropped) equal(Some(Seen::Request(Some(42)))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_in_stream_poll {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(body) contain("context:None"),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(owner_left_current) equal(false),
                    have(cleaned) equal(1)
                }
                when output_is_cancelled {
                    let reading = Reading::DroppedUnread;
                    to finds_no_value_in_stream_destructor {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(dropped) equal(Some(Seen::Request(None))),
                        have(stored_on_drop) equal(Some(314)),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_in_stream_poll {
                have(initial) equal(Some(Seen::Request(None))),
                have(resumed) equal(Some(Seen::Request(None))),
                have(body) contain("context:None"),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
            when output_is_cancelled {
                let reading = Reading::DroppedUnread;
                to does_not_inherit_caller_context_in_stream_destructor {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
        }
    }
}

#[server(name = ContextTask, prefix = "/scope", endpoint = "task", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn context_task() -> Result<String, ServerFnError> {
    use server_fn::server::Server;
    let state = expect_context::<Arc<Observations>>();
    *state.initial.lock().unwrap() = Some(seen());
    let probe = DropProbe::new(state.clone());
    let (sender, receiver) = futures::channel::oneshot::channel();
    <leptos_ntex_unofficial::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
        yield_once().await;
        let value = marker();
        *state.resumed.lock().unwrap() = Some(seen());
        drop(probe);
        let _ = sender.send(format!("context:{value:?}"));
    })?;
    receiver
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))
}
fn server_task(caller_present: bool, request_value: Option<u8>) -> ResultState {
    support::runtime::run(move || async move {
        let caller = caller_scope(caller_present);
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let app = test::init_service(App::new().service(ntex::web::resource("/scope/task").route(
            handle_server_fns_with_context(move || {
                provide_request(request_value);
                provide_context(context_state.clone());
                let clean = context_state.clone();
                on_cleanup(move || {
                    clean.cleaned.fetch_add(1, Ordering::SeqCst);
                });
            }),
        )))
        .await;
        let mut returns = Returns::default();
        let mut response = returns
            .drive(std::pin::pin!(test::call_service(
                &app,
                test::TestRequest::post().uri("/scope/task").to_request(),
            )))
            .await;
        assert_eq!(response.status(), ntex::http::StatusCode::OK);
        let body = returns.read(&mut response.take_body(), &state).await;
        drop(response);
        returns.note();
        let result = collect(&state, &returns, caller_now(), body);
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
lets_expect! {
    expect(server_task(caller_present, request_value)) as spawned_server_work {
        let caller_present = true;
        let request_value = Some(42);
        to preserves_request_context_in_task {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(resumed) equal(Some(Seen::Request(Some(42)))),
            have(body) contain("context:Some(42)"),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when caller_has_no_owner {
            let caller_present = false;
            to preserves_request_context_in_task {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(body) contain("context:Some(42)"),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_in_task {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(body) contain("context:None"),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(owner_left_current) equal(false),
                    have(cleaned) equal(1)
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_in_task {
                have(initial) equal(Some(Seen::Request(None))),
                have(resumed) equal(Some(Seen::Request(None))),
                have(body) contain("context:None"),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
    }
}

fn unscoped_task(change_caller: bool) -> (bool, Option<u8>) {
    support::runtime::run(move || async move {
        use server_fn::server::Server;
        let original = caller_scope(change_caller);
        let (sender, receiver) = futures::channel::oneshot::channel();
        <leptos_ntex_unofficial::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
            let _ = sender.send((Owner::current().is_some(), marker()));
        })
        .unwrap();
        let caller = change_caller.then(|| {
            let owner = Owner::new_root(None);
            provide_context(Marker(9));
            owner
        });
        let observation = receiver.await.unwrap();
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        if let Some(original) = original {
            original.unset_with_forced_cleanup();
        }
        observation
    })
}
lets_expect! {
    expect(unscoped_task(change_caller)) as unscoped_backend_task {
        let change_caller = false;
        to does_not_manufacture_an_owner { equal((false, None)) }
        when the_caller_owner_changes_before_poll {
            let change_caller = true;
            to does_not_see_the_owner_current_on_the_thread { equal((false, None)) }
        }
    }
}

struct TaskChannels {
    release: Mutex<Option<futures::channel::oneshot::Receiver<()>>>,
    completed: Mutex<Option<futures::channel::oneshot::Sender<String>>>,
}
#[server(name = DetachedContextTask, prefix = "/scope", endpoint = "detached", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn detached_context_task() -> Result<(), ServerFnError> {
    use server_fn::server::Server;
    let state = expect_context::<Arc<Observations>>();
    *state.initial.lock().unwrap() = Some(seen());
    let channels = expect_context::<Arc<TaskChannels>>();
    let release = channels.release.lock().unwrap().take().unwrap();
    let completed = channels.completed.lock().unwrap().take().unwrap();
    let probe = DropProbe::new(state.clone());
    <leptos_ntex_unofficial::NtexServerFnBackend as Server<ServerFnError>>::spawn(async move {
        release.await.unwrap();
        let value = marker();
        *state.resumed.lock().unwrap() = Some(seen());
        drop(probe);
        let _ = completed.send(format!("context:{value:?}"));
    })
}
#[derive(Debug)]
struct DetachedResult {
    task: ResultState,
    cleanup_before_release: usize,
}
fn detached_task(caller_present: bool, request_value: Option<u8>) -> DetachedResult {
    support::runtime::run(move || async move {
        let caller = caller_scope(caller_present);
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let (release, released) = futures::channel::oneshot::channel();
        let (complete, mut completed) = futures::channel::oneshot::channel();
        let channels = Arc::new(TaskChannels {
            release: Mutex::new(Some(released)),
            completed: Mutex::new(Some(complete)),
        });
        let app = test::init_service(App::new().service(
            ntex::web::resource("/scope/detached").route(handle_server_fns_with_context(
                move || {
                    provide_request(request_value);
                    provide_context(context_state.clone());
                    provide_context(channels.clone());
                    let clean = context_state.clone();
                    on_cleanup(move || {
                        clean.cleaned.fetch_add(1, Ordering::SeqCst);
                    });
                },
            )),
        ))
        .await;
        let mut returns = Returns::default();
        let mut response = returns
            .drive(std::pin::pin!(test::call_service(
                &app,
                test::TestRequest::post()
                    .uri("/scope/detached")
                    .to_request(),
            )))
            .await;
        assert_eq!(response.status(), ntex::http::StatusCode::OK);
        assert_eq!(
            returns.read(&mut response.take_body(), &state).await,
            "null"
        );
        drop(response);
        returns.note();
        let before = state.cleaned.load(Ordering::SeqCst);
        release.send(()).unwrap();
        let output = returns.drive(Pin::new(&mut completed)).await.unwrap();
        let task = collect(&state, &returns, caller_now(), output);
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        DetachedResult {
            task,
            cleanup_before_release: before,
        }
    })
}
lets_expect! {
    expect(detached_task(caller_present, request_value)) as detached_server_work {
        let caller_present = true;
        let request_value = Some(42);
        to retains_request_scope_after_response_completion {
            have(cleanup_before_release) equal(0),
            have(task) {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(body) contain("context:Some(42)"),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
        when caller_has_no_owner {
            let caller_present = false;
            to retains_request_scope_after_response_completion {
                have(cleanup_before_release) equal(0),
                have(task) {
                    have(initial) equal(Some(Seen::Request(Some(42)))),
                    have(resumed) equal(Some(Seen::Request(Some(42)))),
                    have(dropped) equal(Some(Seen::Request(Some(42)))),
                    have(stored_on_drop) equal(Some(314)),
                    have(body) contain("context:Some(42)"),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(cleaned) equal(1)
                }
            }
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_after_response_completion {
                    have(cleanup_before_release) equal(0),
                    have(task) {
                        have(initial) equal(Some(Seen::Request(None))),
                        have(resumed) equal(Some(Seen::Request(None))),
                        have(dropped) equal(Some(Seen::Request(None))),
                        have(stored_on_drop) equal(Some(314)),
                        have(body) contain("context:None"),
                        have(caller_after_poll) equal(vec![None]),
                        have(caller_after_drop) equal(None),
                        have(owner_left_current) equal(false),
                        have(cleaned) equal(1)
                    }
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_after_response_completion {
                have(cleanup_before_release) equal(0),
                have(task) {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(body) contain("context:None"),
                    have(caller_after_poll) equal(vec![Some(7)]),
                    have(caller_after_drop) equal(Some(7)),
                    have(cleaned) equal(1)
                }
            }
        }
    }
}

#[server(name = PendingContext, prefix = "/scope", endpoint = "pending", server = leptos_ntex_unofficial::NtexServerFnBackend)]
async fn pending_context() -> Result<(), ServerFnError> {
    let state = expect_context::<Arc<Observations>>();
    *state.initial.lock().unwrap() = Some(seen());
    let _probe = DropProbe::new(state);
    futures::future::pending().await
}
fn pending_dispatch(caller_present: bool, request_value: Option<u8>) -> ResultState {
    support::runtime::run(move || async move {
        let caller = caller_scope(caller_present);
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let app = test::init_service(App::new().service(
            ntex::web::resource("/scope/pending").route(handle_server_fns_with_context(
                move || {
                    provide_request(request_value);
                    provide_context(context_state.clone());
                    let clean = context_state.clone();
                    on_cleanup(move || {
                        clean.cleaned.fetch_add(1, Ordering::SeqCst);
                    });
                },
            )),
        ))
        .await;
        let mut request = Box::pin(test::call_service(
            &app,
            test::TestRequest::post().uri("/scope/pending").to_request(),
        ));
        let mut returns = Returns::default();
        let polled = poll_fn(|cx| Poll::Ready(returns.poll(request.as_mut(), cx))).await;
        assert!(polled.is_pending());
        assert!(
            state.initial.lock().unwrap().is_some(),
            "fixture must reach the pending server function"
        );
        drop(request);
        let result = collect(&state, &returns, caller_now(), String::new());
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
lets_expect! {
    expect(pending_dispatch(caller_present, request_value)) as pending_server_dispatch {
        let caller_present = true;
        let request_value = Some(42);
        to destroys_pending_work_in_request_scope {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(dropped) equal(Some(Seen::Request(Some(42)))),
            have(stored_on_drop) equal(Some(314)),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when caller_has_no_owner {
            let caller_present = false;
            to destroys_pending_work_in_request_scope {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_in_destructor {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(dropped) equal(Some(Seen::Request(None))),
                    have(stored_on_drop) equal(Some(314)),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(owner_left_current) equal(false),
                    have(cleaned) equal(1)
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_in_destructor {
                have(initial) equal(Some(Seen::Request(None))),
                have(dropped) equal(Some(Seen::Request(None))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
    }
}

/// The channels between the deferred work of the static page and its fixture:
/// the work reports that it waits, and waits for the release.
struct Pause {
    paused: Mutex<Option<futures::channel::oneshot::Sender<()>>>,
    release: Mutex<Option<futures::channel::oneshot::Receiver<()>>>,
}
fn static_generation(caller_present: bool, request_value: Option<u8>) -> ResultState {
    support::runtime::run(move || async move {
        use leptos_ntex_unofficial::{LeptosRoutes, NtexRouteListing, ResponseOptions};
        use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
        use ntex::http::header::{HeaderName, HeaderValue};
        let caller = caller_scope(caller_present);
        let site = support::root::TempRoot::new("request_scope");
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let (paused, mut waits) = futures::channel::oneshot::channel();
        let (release, released) = futures::channel::oneshot::channel();
        let pause = Arc::new(Pause {
            paused: Mutex::new(Some(paused)),
            release: Mutex::new(Some(released)),
        });
        let options = LeptosOptions::builder()
            .output_name("static_scope")
            .site_root(site.to_string_lossy().into_owned())
            .build();
        let routes = vec![NtexRouteListing::new(
            "/scope-static".into(),
            SsrMode::Static(StaticRoute::new()),
            [Method::Get],
            vec![],
        )];
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .leptos_routes_with_context(
                    routes,
                    move || {
                        provide_request(request_value);
                        *context_state.initial.lock().unwrap() = Some(seen());
                        let clean = context_state.clone();
                        on_cleanup(move || {
                            clean.cleaned.fetch_add(1, Ordering::SeqCst);
                        });
                        let state = context_state.clone();
                        let probe = DropProbe::new(state.clone());
                        let response = expect_context::<ResponseOptions>();
                        let paused = pause.paused.lock().unwrap().take().expect("one render");
                        let release = pause.release.lock().unwrap().take().expect("one render");
                        Owner::current_shared_context()
                            .unwrap()
                            .defer_stream(Box::pin(async move {
                                paused.send(()).unwrap();
                                release.await.unwrap();
                                let value = marker();
                                *state.resumed.lock().unwrap() = Some(seen());
                                response.insert_header(
                                    HeaderName::from_static("x-context"),
                                    HeaderValue::from_str(&format!("context:{value:?}")).unwrap(),
                                );
                                drop(probe);
                            }));
                    },
                    || view! { <html><head></head><body>"static scope"</body></html> },
                ),
        )
        .await;
        let mut returns = Returns::default();
        let mut call = std::pin::pin!(test::call_service(
            &app,
            test::TestRequest::get().uri("/scope-static").to_request(),
        ));
        poll_fn(|cx| {
            assert!(
                returns.poll(call.as_mut(), cx).is_pending(),
                "the response must wait for the deferred work"
            );
            waits.poll_unpin(cx).map(|waits| waits.unwrap())
        })
        .await;
        assert_eq!(
            state.cleaned.load(Ordering::SeqCst),
            0,
            "the fixture must observe the caller while the render waits"
        );
        release.send(()).unwrap();
        let mut response = returns.drive(call).await;
        assert_eq!(response.status(), ntex::http::StatusCode::OK);
        let context_header = format!(
            "{:?}",
            support::http::field(response.headers(), "x-context")
        );
        let html = returns.read(&mut response.take_body(), &state).await;
        drop(response);
        returns.note();
        assert!(html.contains("static scope"));
        let result = collect(&state, &returns, caller_now(), context_header);
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
lets_expect! {
    expect(static_generation(caller_present, request_value)) as static_generation_scope {
        let caller_present = true;
        let request_value = Some(42);
        to keeps_generation_scope_after_deferred_pending {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(resumed) equal(Some(Seen::Request(Some(42)))),
            have(body) equal("Some(\"context:Some(42)\")".to_owned()),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when caller_has_no_owner {
            let caller_present = false;
            to keeps_generation_scope_after_deferred_pending {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(resumed) equal(Some(Seen::Request(Some(42)))),
                have(body) equal("Some(\"context:Some(42)\")".to_owned()),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
            when request_context_is_absent {
                let request_value = None;
                to finds_no_value_after_deferred_pending {
                    have(initial) equal(Some(Seen::Request(None))),
                    have(resumed) equal(Some(Seen::Request(None))),
                    have(body) equal("Some(\"context:None\")".to_owned()),
                    have(caller_after_poll) equal(vec![None]),
                    have(caller_after_drop) equal(None),
                    have(owner_left_current) equal(false),
                    have(cleaned) equal(1)
                }
            }
        }
        when request_context_is_absent {
            let request_value = None;
            to does_not_inherit_caller_context_after_deferred_pending {
                have(initial) equal(Some(Seen::Request(None))),
                have(resumed) equal(Some(Seen::Request(None))),
                have(body) equal("Some(\"context:None\")".to_owned()),
                have(caller_after_poll) equal(vec![Some(7)]),
                have(caller_after_drop) equal(Some(7)),
                have(cleaned) equal(1)
            }
        }
    }
}

fn pending_static_parameters(caller_present: bool) -> ResultState {
    support::runtime::run(move || async move {
        use leptos_ntex_unofficial::StaticRouteGenerator;
        use leptos_router::{
            Method, RouteList, RouteListing, SsrMode,
            static_routes::{StaticParamsMap, StaticRoute},
        };
        let caller = caller_scope(caller_present);
        let site = support::root::TempRoot::new("request_scope");
        let state = Arc::new(Observations::default());
        let context_state = state.clone();
        let route = StaticRoute::new().prerender_params(|| {
            let state = expect_context::<Arc<Observations>>();
            *state.initial.lock().unwrap() = Some(seen());
            let probe = DropProbe::new(state);
            async move {
                let _probe = probe;
                futures::future::pending::<StaticParamsMap>().await
            }
        });
        let routes = RouteList::from(vec![RouteListing::new(
            [],
            SsrMode::Static(route),
            [Method::Get],
            [],
        )]);
        let generator = StaticRouteGenerator::new(
            &routes,
            || "unused static shell",
            move || {
                provide_request(Some(42));
                provide_context(context_state.clone());
                let clean = context_state.clone();
                on_cleanup(move || {
                    clean.cleaned.fetch_add(1, Ordering::SeqCst);
                });
            },
        );
        let options = LeptosOptions::builder()
            .output_name("pending_static_parameters")
            .site_root(site.to_string_lossy().into_owned())
            .build();
        let mut future = Box::pin(generator.try_generate(&options));
        let mut returns = Returns::default();
        let polled = poll_fn(|cx| Poll::Ready(returns.poll(future.as_mut(), cx))).await;
        assert!(polled.is_pending());
        assert_eq!(
            *state.initial.lock().unwrap(),
            Some(Seen::Request(Some(42))),
            "fixture must reach parameter generator"
        );
        drop(future);
        let result = collect(&state, &returns, caller_now(), String::new());
        if let Some(caller) = caller {
            caller.unset_with_forced_cleanup();
        }
        result
    })
}
lets_expect! {
    expect(pending_static_parameters(caller_present)) as pending_static_parameters {
        let caller_present = true;
        to destroys_parameter_work_in_generation_scope {
            have(initial) equal(Some(Seen::Request(Some(42)))),
            have(dropped) equal(Some(Seen::Request(Some(42)))),
            have(stored_on_drop) equal(Some(314)),
            have(caller_after_poll) equal(vec![Some(7)]),
            have(caller_after_drop) equal(Some(7)),
            have(cleaned) equal(1)
        }
        when caller_has_no_owner {
            let caller_present = false;
            to destroys_parameter_work_in_generation_scope {
                have(initial) equal(Some(Seen::Request(Some(42)))),
                have(dropped) equal(Some(Seen::Request(Some(42)))),
                have(stored_on_drop) equal(Some(314)),
                have(caller_after_poll) equal(vec![None]),
                have(caller_after_drop) equal(None),
                have(cleaned) equal(1)
            }
        }
        // The parameter work runs under a child of the Owner that is current
        // where the generator is created; whether it inherits the contexts
        // of that Owner is not stated.
    }
}
