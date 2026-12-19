//! What the caller of an answer of the adapter sees when it destroys that
//! answer while the answer holds a value of the application whose destructor
//! panics or sets another reactive Owner.
//!
//! The rows are the answers, [`Held`]: the future of `crate::entry::serve`,
//! which the handler of each route of the adapter and `handle_response_inner`
//! answer with, for a handler that holds the value; the future that
//! `handle_response_inner` returns, whose `app_fn` or `additional_context`
//! callback holds the value; the future of the service that
//! `get_server_fn_service` returns; the body of the response of that
//! service; and the body of the response that a `PanicResponse` of the
//! application gives. The caller destroys the answer
//! before its first poll, after a poll that returned `Pending`, or after the
//! poll that returned its output, [`Destroyed`]. An answer that is a future
//! destroys the future of the application that it polls in the poll in which
//! that future completes, so the panic of its destructor is a panic of that
//! poll, and the answer is the answer to a panic. What the caller destroys
//! before or between polls, and a body that ended, is destroyed as a
//! destructor step.
//!
//! Pruned: the futures of `handle_response_inner` after their first poll. In
//! that poll the `additional_context` callback and `app_fn` either pass to the
//! reactive scope of the page, and `crate::owner::specs` `the_value_of_a_life`
//! holds where such a scope destroys what it holds, or are dropped within that
//! poll, inside the boundary of the handler, as in the row of the future of
//! `crate::entry::serve` destroyed after its output.

use super::support;
use crate::owner::{Boundary, journal::reports_on};
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use lets_expect::*;
use ntex::{
    http::body::{Body, BodySize, MessageBody},
    util::Bytes,
    web::{HttpResponse, test::TestRequest},
};
use server_fn::ServerFn;
use std::{
    future::Future,
    panic::AssertUnwindSafe,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};

/// The answer that holds the value of the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
    /// The future of `crate::entry::serve`: the future that its handler
    /// makes holds the value, and the handler holds it until it is called.
    HandlerFuture,
    /// The future that `handle_response_inner` returns: its `app_fn` holds
    /// the value.
    PageFuture,
    /// The future that `handle_response_inner` returns: its
    /// `additional_context` callback holds the value.
    PageContext,
    /// The future of the service of [`DestroyedService`]: the future that
    /// its server-function middleware returns holds the value.
    ServiceFuture,
    /// The body of the response of that service.
    ServiceBody,
    /// The body of the response of a `PanicResponse`.
    PanicResponseBody,
}

/// When the caller destroys the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destroyed {
    /// Before its first poll.
    BeforeTheFirstPoll,
    /// After a poll that returned `Pending`.
    AfterPending,
    /// After the poll that returned its output, or the end of the body.
    AfterReady,
}

/// What the destructor of the value of the application does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// It panics with the payload of the leaf, through
    /// `std::panic::resume_unwind`, which prints nothing.
    Panics,
    /// It makes a new root Owner the current Owner.
    SetsAnotherOwner,
}

/// What the caller saw.
#[derive(Debug, PartialEq)]
struct Seen {
    /// Whether a panic left the destruction of the answer into the caller.
    unwound: bool,
    /// The boundaries that reported the panic of the destructor.
    reports: Vec<Boundary>,
    /// The marker in the context of the current Owner after the destruction:
    /// the caller provided `7`.
    caller_marker: Option<u8>,
    /// The response that the answer returned, for an answer that is a future
    /// and is destroyed after its output.
    answer: Option<Answer>,
}

/// A response that the caller read.
#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    /// Whether `PanicResponse::is_answer` takes it for the answer to a panic.
    answers_a_panic: bool,
    /// The text of the body.
    body: String,
}

impl Answer {
    async fn of(mut response: HttpResponse) -> Self {
        let status = response.status().as_u16();
        let answers_a_panic = crate::PanicResponse::is_answer(&response);
        let body = ntex::web::test::load_stream(response.take_body())
            .await
            .expect("the body of the answer ends");
        Self {
            status,
            answers_a_panic,
            body: String::from_utf8(body.to_vec()).expect("the body of the answer is text"),
        }
    }
}

/// The context of the Owner of the caller.
#[derive(Clone, Copy)]
struct CallerMarker(u8);

/// What the middleware of [`DestroyedService`] answers with, from the
/// context of the caller of the service.
#[derive(Clone)]
struct Probe {
    held: Held,
    destroyed: Destroyed,
    effect: Effect,
    payload: String,
}

/// The value of the application.
struct Destructor {
    effect: Effect,
    payload: String,
}

impl Drop for Destructor {
    fn drop(&mut self) {
        match self.effect {
            Effect::Panics => std::panic::resume_unwind(Box::new(self.payload.clone())),
            Effect::SetsAnotherOwner => Owner::new_root(None).set(),
        }
    }
}

/// A future that holds a [`Destructor`] and returns `output` at its first
/// poll, or waits when there is none.
struct Holding<T> {
    _destructor: Destructor,
    output: Option<T>,
}

impl<T: Unpin> Future for Holding<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<T> {
        match self.get_mut().output.take() {
            Some(output) => Poll::Ready(output),
            None => Poll::Pending,
        }
    }
}

/// A body that holds a [`Destructor`] and ends at its first poll when
/// `ends`, or waits.
struct HoldingBody {
    _destructor: Destructor,
    ends: bool,
}

impl MessageBody for HoldingBody {
    fn size(&self) -> BodySize {
        BodySize::Stream
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, Rc<dyn std::error::Error>>>> {
        if self.ends {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

impl Probe {
    fn destructor(&self) -> Destructor {
        Destructor {
            effect: self.effect,
            payload: self.payload.clone(),
        }
    }

    /// A future that holds the value and completes with `output` when the
    /// answer is destroyed after its output.
    fn holding<T>(&self, output: impl FnOnce() -> T) -> Holding<T> {
        Holding {
            _destructor: self.destructor(),
            output: (self.destroyed == Destroyed::AfterReady).then(output),
        }
    }

    /// A response whose body holds the value and ends when the answer is
    /// destroyed after its end.
    fn holding_response(&self) -> HttpResponse {
        HttpResponse::Ok()
            .build()
            .set_body(Body::from_message(HoldingBody {
                _destructor: self.destructor(),
                ends: self.destroyed == Destroyed::AfterReady,
            }))
    }
}

/// A server function whose middleware answers in its place, as the
/// [`Probe`] in the context of the caller says.
#[server(name = DestroyedService, prefix = "/answer_destruction", endpoint = "service", server = crate::NtexServerFnBackend)]
#[middleware(AnswersWithTheProbe)]
async fn destroyed_service() -> Result<(), ServerFnError> {
    Ok(())
}

struct AnswersWithTheProbe;

/// The body of the answer that the future of [`AnswersWithTheProbe`] returns.
const OUTPUT: &str = "the output of the middleware";

impl server_fn::middleware::Layer<crate::NtexRequest, crate::NtexServerResponse>
    for AnswersWithTheProbe
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse>,
    ) -> server_fn::middleware::BoxedService<crate::NtexRequest, crate::NtexServerResponse> {
        server_fn::middleware::BoxedService::new(inner.ser, AnswersWithTheProbe)
    }
}

impl server_fn::middleware::Service<crate::NtexRequest, crate::NtexServerResponse>
    for AnswersWithTheProbe
{
    fn run(
        &mut self,
        _: crate::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> Pin<Box<dyn Future<Output = crate::NtexServerResponse> + Send>> {
        let probe = expect_context::<Probe>();
        match probe.held {
            Held::ServiceFuture => Box::pin(
                probe.holding(|| crate::NtexServerResponse::from(HttpResponse::Ok().body(OUTPUT))),
            ),
            _ => {
                let response = crate::NtexServerResponse::from(probe.holding_response());
                Box::pin(async move { response })
            }
        }
    }
}

/// Polls `future` as `destroyed` says and then destroys it; whether a panic
/// left the destruction, and the output of the future, when it returned one.
fn destroy_future<F: Future + Unpin>(
    mut future: F,
    destroyed: Destroyed,
) -> (bool, Option<F::Output>) {
    let mut cx = Context::from_waker(Waker::noop());
    let output = match destroyed {
        Destroyed::BeforeTheFirstPoll => None,
        Destroyed::AfterPending => {
            assert!(
                Pin::new(&mut future).poll(&mut cx).is_pending(),
                "the fixture holds the answer while it waits"
            );
            None
        }
        Destroyed::AfterReady => match Pin::new(&mut future).poll(&mut cx) {
            Poll::Ready(output) => Some(output),
            Poll::Pending => panic!("the fixture completes the answer at its first poll"),
        },
    };
    let unwound = std::panic::catch_unwind(AssertUnwindSafe(move || drop(future))).is_err();
    (unwound, output)
}

/// Polls the body of `response` as `destroyed` says and then destroys it;
/// whether a panic left the destruction.
fn destroy_body(mut response: HttpResponse, destroyed: Destroyed) -> bool {
    let mut body = response.take_body();
    drop(response);
    let mut cx = Context::from_waker(Waker::noop());
    match destroyed {
        Destroyed::BeforeTheFirstPoll => {}
        Destroyed::AfterPending => assert!(
            body.poll_next_chunk(&mut cx).is_pending(),
            "the fixture holds the body while it waits"
        ),
        Destroyed::AfterReady => assert!(
            matches!(body.poll_next_chunk(&mut cx), Poll::Ready(None)),
            "the fixture ends the body at its first poll"
        ),
    }
    std::panic::catch_unwind(AssertUnwindSafe(move || drop(body))).is_err()
}

/// A stream builder of a page whose stream is never built.
fn never_built(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(std::future::pending())
}

/// The response of the service of [`DestroyedService`] under the Owner of
/// the caller.
fn service_response() -> HttpResponse {
    let future = service_future();
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(response) => response.take(),
        Poll::Pending => panic!("the middleware answers at once"),
    }
}

/// The future of the service of [`DestroyedService`] for a request that
/// carries no connection.
fn service_future() -> Pin<Box<dyn Future<Output = crate::NtexServerResponse> + Send>> {
    let req = TestRequest::post()
        .uri(DestroyedService::PATH)
        .to_http_request();
    crate::get_server_fn_service(DestroyedService::PATH, &ntex::http::Method::POST)
        .expect("the function is registered")
        .run(crate::NtexRequest::from((req, ntex::http::Payload::None)))
}

/// What the caller sees when it destroys the answer of `held` as
/// `destroyed` says, while the answer holds a value whose destructor does
/// what `effect` says.
fn seen(held: Held, destroyed: Destroyed, effect: Effect) -> Seen {
    let payload = format!("answer destruction: {held:?} {destroyed:?}");
    support::runtime::run(move || async move {
        let caller = Owner::new_root(None);
        caller.with(|| provide_context(CallerMarker(7)));
        caller.set();
        let probe = Probe {
            held,
            destroyed,
            effect,
            payload: payload.clone(),
        };
        provide_context(probe.clone());
        let request = TestRequest::get().uri("/").to_http_request();
        let (unwound, response) = match held {
            Held::HandlerFuture => {
                let holding = probe.holding(crate::entry::Reply::detached);
                destroy_future(
                    Box::pin(crate::entry::serve(
                        request.clone(),
                        crate::entry::RequestBody::of_route(&request, ntex::http::Payload::None),
                        move |_, ()| holding,
                    )),
                    destroyed,
                )
            }
            Held::PageFuture => {
                let destructor = probe.destructor();
                destroy_future(
                    crate::handle_response_inner(
                        || (),
                        move || {
                            drop(destructor);
                            "page"
                        },
                        request,
                        ntex::http::Payload::None,
                        never_built,
                    ),
                    destroyed,
                )
            }
            Held::PageContext => {
                let destructor = probe.destructor();
                destroy_future(
                    crate::handle_response_inner(
                        move || drop(destructor),
                        || "page",
                        request,
                        ntex::http::Payload::None,
                        never_built,
                    ),
                    destroyed,
                )
            }
            Held::ServiceFuture => {
                let (unwound, response) = destroy_future(service_future(), destroyed);
                (unwound, response.map(crate::NtexServerResponse::take))
            }
            Held::ServiceBody => (destroy_body(service_response(), destroyed), None),
            Held::PanicResponseBody => {
                let answer = probe.clone();
                let response = crate::PanicResponse::new(move |_| answer.holding_response())
                    .respond(&request)
                    .expect("the response of the fixture does not panic");
                (destroy_body(response, destroyed), None)
            }
        };
        let reports = reports_on(std::thread::current().id(), &payload);
        let caller_marker = use_context::<CallerMarker>().map(|marker| marker.0);
        let answer = match response {
            Some(response) => Some(Answer::of(response).await),
            None => None,
        };
        Seen {
            unwound,
            reports,
            caller_marker,
            answer,
        }
    })
}

lets_expect! {
    expect(seen(held, destroyed, effect)) as an_answer_destroyed_with_a_value_of_the_application {
        let effect = Effect::Panics;

        when it_is_the_future_of_serve_with_a_handler_that_holds_it {
            let held = Held::HandlerFuture;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_a_pending_poll {
                let destroyed = Destroyed::AfterPending;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_its_output {
                let destroyed = Destroyed::AfterReady;
                to answers_the_panic_and_reports_it_once_at_the_handler {
                    equal(Seen { unwound: false, reports: vec![Boundary::Handler], caller_marker: Some(7), answer: Some(Answer { status: 500, answers_a_panic: true, body: String::new() }) })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to answers_with_its_output_and_leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: Some(Answer { status: 200, answers_a_panic: false, body: String::new() }) })
                    }
                }
            }
        }

        when it_is_the_future_of_handle_response_inner_through_its_app_fn {
            let held = Held::PageFuture;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
        }

        when it_is_the_future_of_handle_response_inner_through_its_additional_context {
            let held = Held::PageContext;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
        }

        when it_is_the_future_of_the_service_of_get_server_fn_service {
            let held = Held::ServiceFuture;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_a_pending_poll {
                let destroyed = Destroyed::AfterPending;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_its_output {
                let destroyed = Destroyed::AfterReady;
                to answers_the_panic_and_reports_it_once_at_the_service {
                    equal(Seen { unwound: false, reports: vec![Boundary::Service], caller_marker: Some(7), answer: Some(Answer { status: 500, answers_a_panic: true, body: String::new() }) })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to answers_with_its_output_and_leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: Some(Answer { status: 200, answers_a_panic: false, body: OUTPUT.to_owned() }) })
                    }
                }
            }
        }

        when it_is_the_body_of_the_response_of_that_service {
            let held = Held::ServiceBody;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_a_pending_poll {
                let destroyed = Destroyed::AfterPending;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_its_end {
                let destroyed = Destroyed::AfterReady;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
        }

        when it_is_the_body_of_the_response_of_a_panic_response {
            let held = Held::PanicResponseBody;

            when it_is_destroyed_before_its_first_poll {
                let destroyed = Destroyed::BeforeTheFirstPoll;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_a_pending_poll {
                let destroyed = Destroyed::AfterPending;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
            when it_is_destroyed_after_its_end {
                let destroyed = Destroyed::AfterReady;
                to reports_the_panic_once_inside_the_destruction {
                    equal(Seen { unwound: false, reports: vec![Boundary::Destructor], caller_marker: Some(7), answer: None })
                }
                when the_destructor_sets_another_owner {
                    let effect = Effect::SetsAnotherOwner;
                    to leaves_the_owner_of_the_caller_current {
                        equal(Seen { unwound: false, reports: vec![], caller_marker: Some(7), answer: None })
                    }
                }
            }
        }
    }
}
