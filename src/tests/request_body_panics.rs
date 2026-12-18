//! What a client reads, and what the next request to the same server reads,
//! when the payload that a middleware of the application puts in place of
//! the body of a request, [`Panics`], panics where its [`Panic`] says, at
//! each [`Entry`], a route of the adapter that holds the body of its
//! request or the service of a server function that a handler of the
//! application runs, for a request of each [`Length`]; and at which
//! boundaries the adapter reports that panic.
//!
//! Each leaf starts a server with `support::wire::server`, which runs one
//! worker on a thread of its own, with the route of its entry behind the
//! middleware [`Substitutes`]. The request of the leaf carries the header
//! field [`PANICS`], for which the middleware puts a [`Panics`] in place of
//! its body; once its answer was read, the same request without that field
//! is sent on a new connection to the same server. Both are sent with
//! `connection: close` and read until the server ends the connection or
//! sends no byte for the [`wait`].
//!
//! The application of each leaf registers the [`teapot`] as its
//! `PanicResponse`, so that the answer to the request whose payload panics
//! tells the response that `crate::entry::Refusal::response` gives for
//! `Refusal::ApplicationPanic` apart from the answer of the route and from
//! the responses of the other variants of `Refusal`, whose statuses differ
//! from that of the [`teapot`]. The leaves hold the step from the place of
//! the panic to that variant. The step from that variant to its response
//! without a registered `PanicResponse`, an empty `500`, is the one function
//! `Refusal::response`, which `the_answer_to_a_panic_of_application_code` of
//! `crate::tests::panic_boundary` holds.
//!
//! The moment at which a route reads or drops the body is the one that its
//! handler and `crate::entry::serve` give; `crate::entry::reply`
//! `request_body_specs` specifies what each moment does with such a payload.
//! Pruned:
//! - The read after the response: the task of
//!   `RequestBody::read_once_released` of `crate::entry::reply` makes it by
//!   `RequestBody::poll_unread` once a reader that the body of the response
//!   held was dropped, and `request_body_specs` holds that poll after the
//!   reader let go.
//! - A body that the route drops unread, such as when ntex drops the future
//!   of the handler: the last handle of the body, a `RequestBody` or its
//!   reader, holds nothing of the route, and `request_body_specs` holds the
//!   drop of that handle.
//! - For [`Length::DeclaredBeyond`], the panics other than
//!   [`Panic::InItsDrop`]: the route never polls such a body (the check of
//!   `BodyState::Oversized` at the top of `Finite::poll_drain` of
//!   `crate::entry::reply`), which `request_body_specs` holds, and the
//!   service of `get_server_fn_service` destroys such a body unpolled.

use super::*;
use crate::owner::{Boundary, journal::reports_on};
use crate::tests::Answered as Shown;
use leptos_router::Method;
use lets_expect::*;
use ntex::{
    http::{Payload, error::PayloadError},
    util::{Bytes, Stream},
    web::{self, App, HttpRequest, HttpResponse, ServiceConfig},
};
use server_fn::ServerFn;
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::ThreadId,
    time::Duration,
};
use support::{
    http::Call,
    wire::{self, Framing, Version},
};

/// The text of the panics of a [`Panics`] payload.
const PANIC: &str = "the payload that a middleware made panicked";

/// The header field for which [`Substitutes`] puts a [`Panics`] in place of
/// the body of a request, with the name of its [`Panic`] as its value.
const PANICS: &str = "x-payload-panics";

/// Where a [`Panics`] payload panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panic {
    /// At its first poll.
    AtTheFirstPoll,
    /// At its second poll, after it yielded a piece at its first.
    AfterAPiece,
    /// In its destructor, after it yielded a piece and its end.
    InItsDrop,
}

impl Panic {
    fn name(self) -> &'static str {
        match self {
            Self::AtTheFirstPoll => "at-the-first-poll",
            Self::AfterAPiece => "after-a-piece",
            Self::InItsDrop => "in-its-drop",
        }
    }

    fn named(name: &[u8]) -> Option<Self> {
        [Self::AtTheFirstPoll, Self::AfterAPiece, Self::InItsDrop]
            .into_iter()
            .find(|panic| panic.name().as_bytes() == name)
    }
}

/// Panics with the text [`PANIC`], through `std::panic::resume_unwind`,
/// which runs no panic hook, so the panic prints nothing.
fn panics() -> ! {
    std::panic::resume_unwind(Box::new(PANIC))
}

/// A payload that panics where its [`Panic`] says, with the text [`PANIC`].
struct Panics {
    panic: Panic,
    polls: usize,
}

impl Stream for Panics {
    type Item = Result<Bytes, PayloadError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.polls += 1;
        match (self.panic, self.polls) {
            (Panic::AtTheFirstPoll, _) | (Panic::AfterAPiece, 2..) => panics(),
            (Panic::AfterAPiece | Panic::InItsDrop, 1) => {
                Poll::Ready(Some(Ok(Bytes::from_static(b"piece"))))
            }
            (Panic::InItsDrop, _) => Poll::Ready(None),
            (Panic::AfterAPiece, 0) => unreachable!("the count of polls starts at one"),
        }
    }
}

impl Drop for Panics {
    fn drop(&mut self) {
        if self.panic == Panic::InItsDrop && !std::thread::panicking() {
            panics();
        }
    }
}

/// The payload limit of server functions of the application of a request
/// of [`Length::DeclaredBeyond`].
const LIMIT: usize = 8;

/// The body of a request of [`Length::DeclaredBeyond`]: 16 bytes, more than
/// [`LIMIT`].
const BEYOND: &[u8] = b"sixteen bytes!!!";

/// The length that the head of a request declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Length {
    /// No `content-length` line: the request has no body.
    Undeclared,
    /// `content-length: 16`, the length of [`BEYOND`], to an application
    /// that registered a `LeptosServerFnConfig` with the payload limit
    /// [`LIMIT`].
    DeclaredBeyond,
}

/// A middleware of the application that puts a [`Panics`] in place of the
/// body of each request with the header field [`PANICS`], and keeps the
/// thread on which it takes a request.
#[derive(Clone)]
struct Substitutes(Arc<Mutex<Option<ThreadId>>>);

impl<S, St> ntex::service::Middleware<S, St> for Substitutes {
    type Service = SubstitutesService<S>;

    fn create(&self, _: &St, service: S) -> Self::Service {
        SubstitutesService {
            service,
            worker: Arc::clone(&self.0),
        }
    }
}

/// The service of [`Substitutes`].
struct SubstitutesService<S> {
    service: S,
    worker: Arc<Mutex<Option<ThreadId>>>,
}

impl<S, St, In> ntex::service::Service<St, web::WebRequest<In>> for SubstitutesService<S>
where
    S: ntex::service::Service<St, web::WebRequest<In>, Res = web::WebResponse>,
{
    type Res = web::WebResponse;
    type Error = S::Error;

    ntex::forward!(St, service);

    async fn call(
        &self,
        mut req: web::WebRequest<In>,
        ctx: ntex::service::Ctx<'_, Self, St>,
    ) -> Result<web::WebResponse, S::Error> {
        *self.worker.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(std::thread::current().id());
        let panic = req
            .headers()
            .get(PANICS)
            .and_then(|value| Panic::named(value.as_bytes()));
        if let Some(panic) = panic {
            req.set_payload(Payload::Stream(Box::pin(Panics { panic, polls: 0 })));
        }
        ctx.call(&self.service, req).await
    }
}

/// A route of the adapter that holds the body of its request, or the
/// service of a server function that a handler of the application runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    /// `render_app_async_with_context` on POST.
    Page,
    /// A route of the application on POST that answers with
    /// `handle_response_inner`.
    ResponseInner,
    /// `handle_server_fns_with_context` for [`ReadsItsBody`], whose input
    /// reads the body whole.
    FunctionReadingItsBody,
    /// `handle_server_fns_with_context` for [`TakesNoBody`], whose input is
    /// the query of a GET.
    FunctionWithoutBodyInput,
    /// A handler of the application on POST at the path of [`ReadsItsBody`]
    /// that runs the service of `get_server_fn_service` for it and returns
    /// its response.
    ServiceOfAFunctionReadingItsBody,
    /// `file_and_error_handler_with_context` for a file of the site.
    FallbackFile,
    /// `file_and_error_handler_with_context` for a path without a file.
    FallbackShell,
    /// A static route whose page was generated before the server started.
    StaticPage,
    /// `site_pkg_dir_service` for a file of the package directory.
    PackageFile,
    /// `site_pkg_dir_service` for POST to a file of the package directory:
    /// the route of the methods that its resource does not take.
    UnlistedMethod,
    /// The route of a page whose mode the adapter does not render.
    UnsupportedMode,
}

#[component]
fn Page() -> impl IntoView {
    view! { <p>"page"</p> }
}

/// The static route `/about`.
#[component]
fn StaticSite() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| ()>
                <Route
                    path=path!("/about")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=|| view! { <p>"About"</p> }
                />
            </Routes>
        </Router>
    }
}

#[server(
    name = ReadsItsBody,
    prefix = "/api",
    endpoint = "reads_its_body",
    server = crate::NtexServerFnBackend
)]
async fn reads_its_body() -> Result<(), ServerFnError> {
    Ok(())
}

#[server(
    name = TakesNoBody,
    prefix = "/api",
    endpoint = "takes_no_body",
    input = server_fn::codec::GetUrl,
    server = crate::NtexServerFnBackend
)]
async fn takes_no_body() -> Result<(), ServerFnError> {
    Ok(())
}

/// The request of `entry` of `length`, with the header field [`PANICS`] of
/// `panic` when there is one.
fn call(entry: Entry, length: Length, panic: Option<Panic>) -> Call {
    let call = match entry {
        Entry::Page => Call::post("/"),
        Entry::ResponseInner => Call::post("/inner"),
        Entry::FunctionReadingItsBody | Entry::ServiceOfAFunctionReadingItsBody => {
            Call::post(ReadsItsBody::PATH)
                .header("content-type", "application/x-www-form-urlencoded")
        }
        Entry::FunctionWithoutBodyInput => Call::get(TakesNoBody::PATH),
        Entry::FallbackFile => Call::get("/hello.txt"),
        Entry::FallbackShell => Call::get("/missing"),
        Entry::StaticPage => Call::get("/about"),
        Entry::PackageFile => Call::get("/pkg/app.js"),
        Entry::UnlistedMethod => Call::post("/pkg/app.js"),
        Entry::UnsupportedMode => Call::get("/unsupported"),
    };
    let call = call
        .header("host", "example.test")
        .header("connection", "close");
    let call = match length {
        Length::Undeclared => call,
        Length::DeclaredBeyond => call.body([BEYOND]),
    };
    match panic {
        Some(panic) => call.header(PANICS, panic.name()),
        None => call,
    }
}

/// Registers on `cfg` the route of `entry`, with `pages`, the static routes
/// of [`StaticSite`], and `options`.
fn routes(
    entry: Entry,
    pages: Vec<crate::NtexRouteListing>,
    options: &LeptosOptions,
    cfg: &mut ServiceConfig,
) {
    match entry {
        Entry::Page => {
            cfg.route(
                "/",
                crate::render_app_async_with_context(|| {}, Page, Method::Post),
            );
        }
        Entry::ResponseInner => {
            cfg.route(
                "/inner",
                web::post().to(|req: HttpRequest, payload: web::types::Payload| {
                    crate::handle_response_inner(
                        || {},
                        Page,
                        req,
                        payload.into_inner(),
                        crate::render::async_stream_builder,
                    )
                }),
            );
        }
        Entry::FunctionReadingItsBody | Entry::FunctionWithoutBodyInput => {
            cfg.route("/api/{tail}*", crate::handle_server_fns_with_context(|| {}));
        }
        Entry::ServiceOfAFunctionReadingItsBody => {
            cfg.route(
                ReadsItsBody::PATH,
                web::post().to(
                    |req: HttpRequest, payload: web::types::Payload| async move {
                        let mut service = crate::get_server_fn_service(req.path(), req.method())
                            .expect("the function is registered");
                        service
                            .run(crate::NtexRequest::from((req, payload.into_inner())))
                            .await
                            .take()
                    },
                ),
            );
        }
        Entry::FallbackFile | Entry::FallbackShell => {
            cfg.route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(
                    || {},
                    |_: LeptosOptions| {
                        view! { <Page/> }
                    },
                ),
            );
        }
        Entry::StaticPage => crate::register_leptos_routes(cfg, pages, StaticSite),
        Entry::PackageFile | Entry::UnlistedMethod => {
            cfg.service(crate::site_pkg_dir_service(options));
        }
        Entry::UnsupportedMode => {
            cfg.route(
                "/unsupported",
                // The mode only names the route in the diagnostic that its
                // builder writes.
                crate::render::unsupported_ssr_mode_route::<(), ()>(Method::Get, &SsrMode::Async)
                    .into_route(),
            );
        }
    }
}

/// What a client read from a connection that carried one request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    /// A whole response: what it shows of who answered, and whether its body
    /// is not empty.
    Status(Shown, bool),
    /// Bytes that are not a whole response, then the end of the connection.
    Truncated,
    /// Bytes that are not a whole response, then nothing within the wait.
    Stalled,
    /// The end of the connection without a byte.
    Disconnected,
    /// Nothing within the wait.
    Timeout,
}

/// The wait of a read of an answer for its next bytes.
fn wait() -> Duration {
    super::step_deadline() / 4
}

/// Sends `call` on a new connection to `address`, and reads its answer
/// until the server ends the connection or sends no byte for the [`wait`].
#[allow(
    clippy::disallowed_methods,
    reason = "the answer tells a connection that sends nothing within the wait from one that ends, and a read of support::wire::TcpPeer fails the leaf at its timeout"
)]
fn answer(address: SocketAddr, call: &Call) -> Answer {
    let mut socket = TcpStream::connect(address).expect("the server accepts a connection");
    socket
        .set_read_timeout(Some(wait()))
        .expect("the connection takes a read timeout");
    socket
        .write_all(&wire::request(
            call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the server takes the request");
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let timed_out = loop {
        match socket.read(&mut buffer) {
            Ok(0) => break false,
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                break true;
            }
            Err(error) if wire::is_reset(&error) => break false,
            Err(error) => panic!("cannot read the answer: {error}"),
        }
    };
    match wire::framed(&bytes, call) {
        Some((response, _)) => Answer::Status(
            Shown::of(&response.head),
            matches!(&response.body, wire::Body::Complete(body) if !body.is_empty()),
        ),
        None => match (bytes.is_empty(), timed_out) {
            (false, false) => Answer::Truncated,
            (false, true) => Answer::Stalled,
            (true, false) => Answer::Disconnected,
            (true, true) => Answer::Timeout,
        },
    }
}

/// A whole response of `status` with neither field of a refusal and with a
/// body.
fn served(status: u16) -> Answer {
    Answer::Status(Shown::without_fields(status), true)
}

/// The refusal `refusal` of the adapter, with an empty body.
fn refused(refusal: Shown) -> Answer {
    Answer::Status(refusal, false)
}

/// What a leaf observes.
#[derive(Debug, PartialEq, Eq)]
struct Answered {
    /// The answer to the request whose payload panics.
    own: Answer,
    /// The answer to the same request without the header field [`PANICS`],
    /// sent after it.
    next: Answer,
    /// The boundaries at which the adapter reported a panic with the text
    /// [`PANIC`] on the worker of the server.
    reports: Vec<Boundary>,
    /// The calls of the [`teapot`] of the application.
    calls: usize,
}

/// The `PanicResponse` that the application of each leaf registers: a
/// response with the status `418`, which no route of [`Entry`] and no other
/// variant of `crate::entry::Refusal` answers with, after it added one to
/// `calls`.
fn teapot(calls: Arc<AtomicUsize>) -> crate::PanicResponse {
    crate::PanicResponse::new(move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        HttpResponse::builder(ntex::http::StatusCode::IM_A_TEAPOT).body("teapot")
    })
}

/// What the request of `entry` of `length` whose payload panics where
/// `panic` says, and the next request, read.
fn answered(entry: Entry, length: Length, panic: Panic) -> Answered {
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("request_body_panics");
        std::fs::write(root.join("hello.txt"), "world").expect("the site takes a file");
        std::fs::create_dir(root.join("pkg")).expect("the site takes a package directory");
        std::fs::write(root.join("pkg/app.js"), "console.log(1);").expect("the site takes a file");
        let options = LeptosOptions::builder()
            .output_name("request_body_panics")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let pages = match entry {
            Entry::StaticPage => {
                let (pages, generator) = crate::generate_route_list_with_ssg(StaticSite);
                generator
                    .try_generate(&options)
                    .await
                    .expect("the static page generates");
                pages
            }
            _ => Vec::new(),
        };
        let worker = Arc::new(Mutex::new(None));
        let substitutes = Substitutes(Arc::clone(&worker));
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let server = wire::server(move |_: &()| {
            let options = options.clone();
            let pages = pages.clone();
            let substitutes = substitutes.clone();
            let counted = Arc::clone(&counted);
            async move {
                let config = ntex::web::WebAppConfig::new()
                    .set_value(options.clone())
                    .set_value(teapot(counted));
                let config = match length {
                    Length::Undeclared => config,
                    Length::DeclaredBeyond => config
                        .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(LIMIT)),
                };
                let app = App::new().with_config(config).middleware(substitutes);
                app.configure(move |cfg| routes(entry, pages, &options, cfg))
            }
        });
        let address = server.addr();
        let own = answer(address, &call(entry, length, Some(panic)));
        let next = answer(address, &call(entry, length, None));
        let worker = worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("the middleware takes the requests");
        drop(server);
        drop(root);
        Answered {
            own,
            next,
            reports: reports_on(worker, PANIC),
            calls: calls.load(Ordering::SeqCst),
        }
    })
}

lets_expect! {
    expect(answered(entry, length, panic)) as a_request_whose_payload_from_a_middleware_panics {
        let length = Length::Undeclared;
        let panic = Panic::AtTheFirstPoll;

        when it_goes_to_a_page {
            let entry = Entry::Page;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_route_that_answers_with_handle_response_inner {
            let entry = Entry::ResponseInner;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_server_function_that_reads_its_body {
            let entry = Entry::FunctionReadingItsBody;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Life], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Life], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Life], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(413), true), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_server_function_without_body_input {
            let entry = Entry::FunctionWithoutBodyInput;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(413), true), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_the_service_of_a_server_function_that_reads_its_body_run_by_a_handler_of_the_application {
            let entry = Entry::ServiceOfAFunctionReadingItsBody;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Service], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Service], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Service], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(413), true), reports: vec![Boundary::Service], calls: 1 })
                }
            }
        }
        when it_goes_to_a_file_of_the_fallback {
            let entry = Entry::FallbackFile;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_the_shell_of_the_fallback {
            let entry = Entry::FallbackShell;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(404), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(404), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(404), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(404), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_static_page {
            let entry = Entry::StaticPage;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_file_of_the_package_directory {
            let entry = Entry::PackageFile;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: served(200), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_the_package_directory_with_a_method_that_it_does_not_take {
            let entry = Entry::UnlistedMethod;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: refused(Shown::refused_method("GET, HEAD")), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: refused(Shown::refused_method("GET, HEAD")), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: refused(Shown::refused_method("GET, HEAD")), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: refused(Shown::refused_method("GET, HEAD")), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
        when it_goes_to_a_route_of_a_mode_that_the_adapter_does_not_render {
            let entry = Entry::UnsupportedMode;
            to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(500), true), reports: vec![Boundary::Handler], calls: 1 })
            }
            when the_payload_panics_after_a_piece {
                let panic = Panic::AfterAPiece;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(500), true), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_payload_panics_in_its_drop {
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(500), true), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
            when the_request_declares_a_length_beyond_the_payload_limit {
                let length = Length::DeclaredBeyond;
                let panic = Panic::InItsDrop;
                to is_answered_with_the_panic_response_and_the_next_request_is_answered {
                    equal(Answered { own: served(418), next: Answer::Status(Shown::refusal(500), true), reports: vec![Boundary::Handler], calls: 1 })
                }
            }
        }
    }
}
