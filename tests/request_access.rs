//! Adapter context consumers when the context holds no managed request, the
//! request becomes unavailable, or an extractor refuses it.

mod support;

use leptos::prelude::*;
use leptos_ntex_unofficial as adapter;

use adapter::{Request, RequestScope, ResponseOptions, extract, extract_with_state, redirect};
use lets_expect::*;
use ntex::{
    http::{Payload, StatusCode, header},
    web::{FromRequest, HttpRequest, test},
};
use server_fn::error::ServerFnErrorErr;
use std::{
    convert::Infallible,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Copy)]
enum Access {
    Active,
    Closed,
    Foreign,
}

/// What the context of the call holds.
#[derive(Clone, Copy)]
enum Context {
    /// The managed request and the response options, as a handler of the
    /// adapter provides them.
    TheRequest,
    /// Nothing: code under a reactive owner outside a handler of the adapter.
    NoRequest,
}

/// The extractor that the server function runs.
#[derive(Clone, Copy)]
enum Extractor {
    /// [`ExtractedPath`], which accepts the request of the fixture.
    OfThePath,
    /// [`Session`], which refuses the request of the fixture.
    OfASession,
}

#[derive(Clone, Copy)]
enum Form {
    /// `extract()`.
    WithoutAState,
    /// `extract_with_state(&state)` with a state of the application.
    WithItsState,
}

/// An application state.
#[derive(Clone, Debug)]
struct AppState(u32);

struct ExtractedPath(String);

impl<St> FromRequest<St> for ExtractedPath {
    type Error = Infallible;

    async fn from_request(_: &St, req: &HttpRequest, _: &mut Payload) -> Result<Self, Self::Error> {
        req.extensions()
            .get::<Arc<AtomicUsize>>()
            .expect("fixture supplies an extraction counter")
            .fetch_add(1, Ordering::SeqCst);
        Ok(Self(req.path().to_owned()))
    }
}

/// The header of the session that [`Session`] reads; the request of the
/// fixture does not carry it.
const SESSION: &str = "x-session";

/// The session of a request, refused when the request carries no
/// [`SESSION`] header.
struct Session(String);

/// The refusal of [`Session`], whose `Display` differs from its `Debug` and
/// changes when its edges are trimmed, its case changed or its spaces collapsed.
#[derive(Debug)]
struct NoSession;

impl fmt::Display for NoSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(" No session:  the request carries no x-session header\n")
    }
}

impl<St> FromRequest<St> for Session {
    type Error = NoSession;

    async fn from_request(_: &St, req: &HttpRequest, _: &mut Payload) -> Result<Self, Self::Error> {
        req.extensions()
            .get::<Arc<AtomicUsize>>()
            .expect("fixture supplies an extraction counter")
            .fetch_add(1, Ordering::SeqCst);
        req.headers()
            .get(SESSION)
            .and_then(|value| value.to_str().ok())
            .map(|value| Self(value.to_owned()))
            .ok_or(NoSession)
    }
}

/// An extractor that only an application with the state [`AppState`] has:
/// the value of that state.
struct StateValue(u32);

impl FromRequest<AppState> for StateValue {
    type Error = Infallible;

    async fn from_request(
        state: &AppState,
        _: &HttpRequest,
        _: &mut Payload,
    ) -> Result<Self, Self::Error> {
        Ok(Self(state.0))
    }
}

struct ContextFixture {
    owner: Owner,
    scope: Option<RequestScope>,
    response: ResponseOptions,
    extractions: Arc<AtomicUsize>,
}

impl ContextFixture {
    fn new(access: Access, context: Context) -> Self {
        let scope = RequestScope::new();
        let native = test::TestRequest::with_uri("/context")
            .header(header::ACCEPT, "text/html")
            .to_http_request();
        let extractions = Arc::new(AtomicUsize::new(0));
        native.extensions_mut().insert(extractions.clone());
        let response = ResponseOptions::default();
        response.set_status(StatusCode::ACCEPTED);
        response.insert_header(
            header::LOCATION,
            header::HeaderValue::from_static("/initial"),
        );
        let owner = Owner::new();
        owner.with(|| {
            if matches!(context, Context::TheRequest) {
                provide_context(Request::new(&native));
                provide_context(response.clone());
            }
        });
        let mut fixture = Self {
            owner,
            scope: Some(scope),
            response,
            extractions,
        };
        if matches!(access, Access::Closed) {
            drop(fixture.scope.take());
        }
        fixture
    }

    fn run<T: Send + 'static>(
        &self,
        access: Access,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        if matches!(access, Access::Foreign) {
            let owner = self.owner.clone();
            support::blocking::bounded("the work on a foreign thread returns", move || {
                owner.with(work)
            })
        } else {
            self.owner.with(work)
        }
    }
}

impl Drop for ContextFixture {
    fn drop(&mut self) {
        self.owner.clone().unset_with_forced_cleanup();
    }
}

/// What the response options hold after a call of `redirect`.
#[derive(Debug, PartialEq)]
struct Redirect {
    /// The status of the response.
    status: Option<StatusCode>,
    /// The `location` header of the response.
    location: Option<String>,
    /// Whether the response carries the `serverfnredirect` header.
    serverfnredirect: bool,
}

fn contextual_redirect(access: Access) -> Redirect {
    let fixture = ContextFixture::new(access, Context::TheRequest);
    fixture.run(access, || redirect("/target"));
    let parts = fixture
        .response
        .snapshot()
        .expect("redirect leaves the options open");
    Redirect {
        status: parts.status,
        location: support::http::field(&parts.headers, header::LOCATION),
        serverfnredirect: parts.headers.contains_key("serverfnredirect"),
    }
}

/// What `extract`, or `extract_with_state` for [`Form::WithItsState`],
/// returns for the extractor `T`.
fn extracted<T>(form: Form) -> Result<T, ServerFnErrorErr>
where
    T: FromRequest<()> + FromRequest<AppState> + 'static,
    <T as FromRequest<()>>::Error: fmt::Display,
    <T as FromRequest<AppState>>::Error: fmt::Display,
{
    futures::executor::block_on(async {
        match form {
            Form::WithoutAState => extract::<T>().await,
            Form::WithItsState => extract_with_state::<T, AppState>(&AppState(1)).await,
        }
    })
}

/// Runs an extraction, with its fixture, on a thread of its own that the leaf
/// waits for with the step deadline.
fn within_the_step<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    support::blocking::bounded("the extraction returns", work)
}

fn contextual_extraction(
    access: Access,
    context: Context,
    extractor: Extractor,
    form: Form,
) -> (Result<String, ServerFnErrorErr>, usize) {
    within_the_step(move || {
        let fixture = ContextFixture::new(access, context);
        let result = fixture.run(access, move || match extractor {
            Extractor::OfThePath => extracted::<ExtractedPath>(form).map(|path| path.0),
            Extractor::OfASession => extracted::<Session>(form).map(|session| session.0),
        });
        (result, fixture.extractions.load(Ordering::SeqCst))
    })
}

/// What an extractor of the state of the application receives when the
/// application passes `state`.
fn extracted_state(state: AppState) -> Result<u32, String> {
    within_the_step(move || {
        let fixture = ContextFixture::new(Access::Active, Context::TheRequest);
        fixture.run(Access::Active, move || {
            futures::executor::block_on(extract_with_state::<StateValue, _>(&state))
                .map(|value| value.0)
                .map_err(|error| error.to_string())
        })
    })
}

fn rejects_before_extraction(
    reason: &'static str,
) -> impl Fn(&(Result<String, ServerFnErrorErr>, usize)) -> AssertionResult {
    move |actual| match &actual.0 {
        Err(ServerFnErrorErr::ServerError(text)) if text.contains(reason) && actual.1 == 0 => {
            Ok(())
        }
        _ => Err(AssertionError::new(vec![format!(
            "Expected request access error containing {reason:?} before any extraction; received {actual:?}"
        )])),
    }
}

lets_expect! {
    expect(contextual_redirect(access)) as managed_request_redirect {
        let access = Access::Active;
        to preserves_the_html_redirect_contract {
            equal(Redirect { status: Some(StatusCode::FOUND), location: Some("/target".to_owned()), serverfnredirect: false })
        }
        when the_request_scope_is_closed {
            let access = Access::Closed;
            to leaves_the_response_unchanged {
                equal(Redirect { status: Some(StatusCode::ACCEPTED), location: Some("/initial".to_owned()), serverfnredirect: false })
            }
        }
        when called_on_a_foreign_thread {
            let access = Access::Foreign;
            to leaves_the_response_unchanged {
                equal(Redirect { status: Some(StatusCode::ACCEPTED), location: Some("/initial".to_owned()), serverfnredirect: false })
            }
        }
    }
    // `extract` runs an ntex extractor over the request head of the current
    // server function and returns its value, or a `ServerError` that says why
    // there is none.
    expect(contextual_extraction(access, context, extractor, form)) as managed_request_extraction {
        let access = Access::Active;
        let context = Context::TheRequest;
        let extractor = Extractor::OfThePath;
        let form = Form::WithoutAState;
        to passes_the_request_head_to_the_extractor {
            equal((Ok("/context".to_owned()), 1_usize))
        }
        when the_application_passes_its_state {
            let form = Form::WithItsState;
            to passes_the_request_head_to_the_extractor {
                equal((Ok("/context".to_owned()), 1_usize))
            }
        }
        when the_extractor_refuses_the_request {
            let extractor = Extractor::OfASession;
            to reports_the_refusal_of_the_extractor {
                equal((
                    Err(ServerFnErrorErr::ServerError(
                        " No session:  the request carries no x-session header\n".to_owned(),
                    )),
                    1_usize,
                ))
            }
        }
        when the_context_holds_no_request {
            // Without a request there is no access to refuse and no extractor runs.
            let context = Context::NoRequest;
            to reports_the_missing_request_before_extraction {
                equal((
                    Err(ServerFnErrorErr::ServerError(
                        "HttpRequest should have been provided via context".to_owned(),
                    )),
                    0_usize,
                ))
            }
        }
        when the_request_scope_is_closed {
            let access = Access::Closed;
            to reports_scope_closure_before_extraction { rejects_before_extraction("closed") }
        }
        when called_on_a_foreign_thread {
            let access = Access::Foreign;
            to reports_the_thread_error_before_extraction { rejects_before_extraction("thread") }
        }
    }
    expect(extracted_state(state)) as an_extractor_of_the_application_state {
        let state = AppState(7);
        to receives_the_state_that_the_application_passes { equal(Ok(7)) }
        when the_application_passes_another_state {
            let state = AppState(11);
            to receives_that_state { equal(Ok(11)) }
        }
    }
}
