//! What the adapter reports when a page sets through `ResponseOptions` a
//! header field of the HTTP transport or an informational status, and what
//! it answers and reports when the `PanicResponse` of the application
//! answers a panic of application code with a status.
//!
//! Each report is made once per process, so each case runs in a fresh child
//! process: the parent re-executes this binary with the role [`process_role`]
//! and the name of the case, and the child sends two requests and prints the
//! status of each answer, and in the cases of a `PanicResponse` also its body.
//! In the cases of a page, each page sets one field or the status through
//! `ResponseOptions`. In the cases of a `PanicResponse`, the application code
//! of both requests panics at one [`Place`], and the `PanicResponse` answers
//! with one status of [`STATUSES`].
//!
//! The leaves of a `PanicResponse` read the status and the body of each
//! answer, and the lines of stderr other than those that end with
//! [`PANIC`], the payload of each panic of the fixture.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_router::Method;
use lets_expect::*;
use ntex::http::{
    Method as HttpMethod, StatusCode,
    header::{HeaderName, HeaderValue},
};
use ntex::web::{App, HttpResponse, test};
use server_fn::ServerFn;

/// The line that the child writes to stderr for the field `upgrade`.
const UPGRADE_REPORTED: &str = "warning: leptos_ntex_unofficial: `ResponseOptions` set the \
     header field `upgrade`, which belongs to the HTTP transport or to the WebSocket handshake; \
     the adapter does not copy such fields into a response";

/// The line that the child writes to stderr for the status `103`.
const EARLY_HINTS_REPORTED: &str = "error: leptos_ntex_unofficial: the status of a response of \
     the application is `103 Early Hints`, an informational status, which is not the status of a \
     final response; the adapter answers `500` in its place";

/// The line that the child writes to stderr for the status `100`.
const CONTINUE_REPORTED: &str = "error: leptos_ntex_unofficial: the status of a response of \
     the application is `100 Continue`, an informational status, which is not the status of a \
     final response; the adapter answers `500` in its place";

/// The line that the child writes to stderr for the status `101`.
const SWITCHING_PROTOCOLS_REPORTED: &str = "error: leptos_ntex_unofficial: the status of a \
     response of the application is `101 Switching Protocols`, an informational status, which is \
     not the status of a final response; the adapter answers `500` in its place";

/// The payload of each panic of application code in the cases of a
/// `PanicResponse`.
const PANIC: &str = "transport_field_report: the application code of the request panics";

/// The body of the response of the `PanicResponse` of a case.
const PANIC_RESPONSE_BODY: &str = "panic response";

/// The statuses with which the `PanicResponse` of a case answers.
const STATUSES: [u16; 5] = [100, 101, 103, 200, 503];

/// Where the application code of a request panics in the cases of a
/// `PanicResponse`.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// The function of [`PanicsInFunction`], which `handle_server_fns`
    /// dispatches.
    Handler,
    /// The `size` of the body of the response with which the middleware of
    /// [`AnswersWithABodyWhoseSizePanics`], which `handle_server_fns`
    /// dispatches, answers.
    BodySize,
    /// The function of [`PanicsInFunction`], in its service from
    /// `get_server_fn_service`, which a handler of the application runs and
    /// whose response that handler returns.
    Service,
}

const PLACES: [Place; 3] = [Place::Handler, Place::BodySize, Place::Service];

/// Panics with [`PANIC`], without the panic hook.
fn panic_with_the_payload<T>() -> T {
    std::panic::resume_unwind(Box::new(PANIC))
}

#[server(name = PanicsInFunction, prefix = "/panic", endpoint = "function", server = adapter::NtexServerFnBackend)]
async fn panics_in_function() -> Result<(), ServerFnError> {
    panic_with_the_payload()
}

#[server(name = AnswersWithABodyWhoseSizePanics, prefix = "/panic", endpoint = "size", server = adapter::NtexServerFnBackend)]
#[middleware(SizePanicsLayer)]
async fn answers_with_a_body_whose_size_panics() -> Result<(), ServerFnError> {
    Ok(())
}

/// A body whose `size` panics, and which has no chunks.
struct SizePanics;

impl ntex::http::body::MessageBody for SizePanics {
    fn size(&self) -> ntex::http::body::BodySize {
        panic_with_the_payload()
    }

    fn poll_next_chunk(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<ntex::util::Bytes, std::rc::Rc<dyn std::error::Error>>>>
    {
        std::task::Poll::Ready(None)
    }
}

/// A server-function middleware whose service answers with `200` and a
/// [`SizePanics`] body in place of the function.
struct SizePanicsLayer;

impl server_fn::middleware::Layer<adapter::NtexRequest, adapter::NtexServerResponse>
    for SizePanicsLayer
{
    fn layer(
        &self,
        inner: server_fn::middleware::BoxedService<
            adapter::NtexRequest,
            adapter::NtexServerResponse,
        >,
    ) -> server_fn::middleware::BoxedService<adapter::NtexRequest, adapter::NtexServerResponse>
    {
        server_fn::middleware::BoxedService::new(inner.ser, SizePanicsLayer)
    }
}

impl server_fn::middleware::Service<adapter::NtexRequest, adapter::NtexServerResponse>
    for SizePanicsLayer
{
    fn run(
        &mut self,
        _: adapter::NtexRequest,
        _: fn(server_fn::error::ServerFnErrorErr) -> bytes::Bytes,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = adapter::NtexServerResponse> + Send>>
    {
        Box::pin(async {
            adapter::NtexServerResponse::from(
                HttpResponse::Ok().body(ntex::http::body::Body::from_message(SizePanics)),
            )
        })
    }
}

/// The handler of the application that runs the service of
/// [`PanicsInFunction`] from `get_server_fn_service` and answers with its
/// response.
async fn own_service(
    req: ntex::web::HttpRequest,
    payload: ntex::web::types::Payload,
) -> HttpResponse {
    let mut service = adapter::get_server_fn_service(PanicsInFunction::PATH, &HttpMethod::POST)
        .expect("the function is registered");
    service
        .run(adapter::NtexRequest::from((req, payload.into_inner())))
        .await
        .take()
}

/// The status and the body of each answer to two requests whose
/// application code panics at `place`, when the `PanicResponse` of the
/// application answers with `status` and the body [`PANIC_RESPONSE_BODY`].
fn panic_answers(place: Place, status: u16) -> Vec<(u16, String)> {
    adapter::register_explicit::<PanicsInFunction>();
    adapter::register_explicit::<AnswersWithABodyWhoseSizePanics>();
    let options = LeptosOptions::builder()
        .output_name("transport_field_report")
        .build();
    let answer = adapter::PanicResponse::new(move |_| {
        HttpResponse::builder(StatusCode::from_u16(status).expect("the code of a status is valid"))
            .body(PANIC_RESPONSE_BODY)
    });
    let path = match place {
        Place::Handler => PanicsInFunction::PATH,
        Place::BodySize => AnswersWithABodyWhoseSizePanics::PATH,
        Place::Service => "/own",
    };
    ntex::rt::System::build()
        .testing()
        .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(async move {
            let app = test::init_service(
                App::new()
                    .with_config(
                        ntex::web::WebAppConfig::new()
                            .set_value(options)
                            .set_value(answer),
                    )
                    .route("/panic/{tail}*", adapter::handle_server_fns())
                    .route("/own", ntex::web::post().to(own_service)),
            )
            .await;
            let mut answers = Vec::new();
            for _ in 0..2 {
                let request = test::TestRequest::with_uri(path)
                    .method(HttpMethod::POST)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .to_request();
                let response = test::call_service(&app, request).await;
                let status = response.status().as_u16();
                let body = test::read_body(response).await;
                answers.push((status, String::from_utf8_lossy(&body).into_owned()));
            }
            answers
        })
}

/// The name of the case of a `PanicResponse` that answers with `status` a
/// panic at `place`.
fn panic_case(place: Place, status: u16) -> String {
    format!("panic response {status} at {place:?}")
}

/// What the parent reads from the child of the case of a `PanicResponse`.
#[derive(Debug)]
struct PanicAnswers {
    /// The status and the body of each of the two answers.
    answers: String,
    /// The lines of stderr other than the reports of the panics, which end
    /// with [`PANIC`].
    reports: Vec<String>,
}

/// Runs the case of a `PanicResponse` that answers with `status` a panic at
/// `place` in a fresh child.
fn answered_in_a_child(place: Place, status: u16) -> PanicAnswers {
    let report = process::fresh("process_role", &panic_case(place, status));
    PanicAnswers {
        answers: report.observation,
        reports: report
            .stderr_lines
            .into_iter()
            .filter(|line| !line.ends_with(PANIC))
            .collect(),
    }
}

/// What a page sets through `ResponseOptions`.
#[derive(Clone, Copy)]
enum Set {
    /// The header field `name: value`.
    Field(&'static str, &'static str),
    /// The status of this code.
    Status(u16),
}

/// A route of `render_app_to_stream` whose page sets `set` through
/// `ResponseOptions`.
fn page_setting(set: Set) -> ntex::web::Route<()> {
    adapter::render_app_to_stream(
        move || {
            let options = use_context::<adapter::ResponseOptions>()
                .expect("a rendered page has ResponseOptions");
            match set {
                Set::Field(name, value) => options.insert_header(
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                ),
                Set::Status(code) => options
                    .set_status(StatusCode::from_u16(code).expect("the code of a status is valid")),
            }
            view! { <p>"page"</p> }
        },
        Method::Get,
    )
}

/// The statuses of the answers to `/first` and to `/second`, whose pages
/// set `first` and `second`.
fn answers(first: Set, second: Set) -> Vec<u16> {
    let options = LeptosOptions::builder()
        .output_name("transport_field_report")
        .build();
    ntex::rt::System::build()
        .testing()
        .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(async move {
            let app = test::init_service(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
                    .route("/first", page_setting(first))
                    .route("/second", page_setting(second)),
            )
            .await;
            let mut statuses = Vec::new();
            for path in ["/first", "/second"] {
                let response =
                    test::call_service(&app, test::TestRequest::with_uri(path).to_request()).await;
                statuses.push(response.status().as_u16());
                let _ = test::read_body(response).await;
            }
            statuses
        })
}

fn scenario(case: &str) {
    let panic = PLACES
        .into_iter()
        .flat_map(|place| STATUSES.map(|status| (place, status)))
        .find(|&(place, status)| panic_case(place, status) == case);
    if let Some((place, status)) = panic {
        return process::observed(panic_answers(place, status));
    }
    process::observed(match case {
        "transport fields" => answers(
            Set::Field("upgrade", "h2c"),
            Set::Field("keep-alive", "timeout=5"),
        ),
        "application fields" => answers(Set::Field("x-first", "1"), Set::Field("x-second", "2")),
        "informational statuses" => answers(Set::Status(103), Set::Status(100)),
        _ => panic!("this spec has no case named {case}"),
    });
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as two_pages_that_set_a_header_field {
        let case = "application fields";

        to are_answered { have(observation) equal(format!("{:?}", [200, 200])) }
        to report_nothing { have(stderr_lines) equal(Vec::<String>::new()) }

        when each_field_belongs_to_the_transport {
            let case = "transport fields";

            to are_answered { have(observation) equal(format!("{:?}", [200, 200])) }
            to report_the_first_field_once { have(stderr_lines) equal(vec![UPGRADE_REPORTED.to_owned()]) }
        }
    }

    expect(process::fresh("process_role", "informational statuses")) as two_pages_that_set_an_informational_status {
        to are_answered_with_500 { have(observation) equal(format!("{:?}", [500, 500])) }
        to report_the_first_status_once { have(stderr_lines) equal(vec![EARLY_HINTS_REPORTED.to_owned()]) }
    }

    expect(answered_in_a_child(place, status)) as two_requests_whose_application_code_panics_in_a_server_function_answered_by_a_panic_response {
        let place = Place::Handler;
        let status = 503;

        to are_that_response { have(answers) equal(format!("{:?}", [(503, PANIC_RESPONSE_BODY), (503, PANIC_RESPONSE_BODY)])) }
        to report_no_status { have(reports) equal(Vec::<String>::new()) }

        when the_panic_response_answers_with_a_success_status {
            let status = 200;

            to are_that_response { have(answers) equal(format!("{:?}", [(200, PANIC_RESPONSE_BODY), (200, PANIC_RESPONSE_BODY)])) }
            to report_no_status { have(reports) equal(Vec::<String>::new()) }
        }

        when the_panic_response_answers_with_100 {
            let status = 100;

            to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
            to report_the_first_status_once { have(reports) equal(vec![CONTINUE_REPORTED.to_owned()]) }
        }

        when the_panic_response_answers_with_101 {
            let status = 101;

            to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
            to report_the_first_status_once { have(reports) equal(vec![SWITCHING_PROTOCOLS_REPORTED.to_owned()]) }
        }

        when the_panic_response_answers_with_103 {
            let status = 103;

            to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
            to report_the_first_status_once { have(reports) equal(vec![EARLY_HINTS_REPORTED.to_owned()]) }
        }

        when the_panic_begins_in_the_size_of_the_body_of_a_middleware_response {
            let place = Place::BodySize;

            to are_that_response { have(answers) equal(format!("{:?}", [(503, PANIC_RESPONSE_BODY), (503, PANIC_RESPONSE_BODY)])) }
            to report_no_status { have(reports) equal(Vec::<String>::new()) }

            when the_panic_response_answers_with_a_success_status {
                let status = 200;

                to are_that_response { have(answers) equal(format!("{:?}", [(200, PANIC_RESPONSE_BODY), (200, PANIC_RESPONSE_BODY)])) }
                to report_no_status { have(reports) equal(Vec::<String>::new()) }
            }

            when the_panic_response_answers_with_100 {
                let status = 100;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![CONTINUE_REPORTED.to_owned()]) }
            }

            when the_panic_response_answers_with_101 {
                let status = 101;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![SWITCHING_PROTOCOLS_REPORTED.to_owned()]) }
            }

            when the_panic_response_answers_with_103 {
                let status = 103;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![EARLY_HINTS_REPORTED.to_owned()]) }
            }
        }

        when the_panic_begins_in_the_service_that_a_handler_of_the_application_runs {
            let place = Place::Service;

            to are_that_response { have(answers) equal(format!("{:?}", [(503, PANIC_RESPONSE_BODY), (503, PANIC_RESPONSE_BODY)])) }
            to report_no_status { have(reports) equal(Vec::<String>::new()) }

            when the_panic_response_answers_with_a_success_status {
                let status = 200;

                to are_that_response { have(answers) equal(format!("{:?}", [(200, PANIC_RESPONSE_BODY), (200, PANIC_RESPONSE_BODY)])) }
                to report_no_status { have(reports) equal(Vec::<String>::new()) }
            }

            when the_panic_response_answers_with_100 {
                let status = 100;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![CONTINUE_REPORTED.to_owned()]) }
            }

            when the_panic_response_answers_with_101 {
                let status = 101;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![SWITCHING_PROTOCOLS_REPORTED.to_owned()]) }
            }

            when the_panic_response_answers_with_103 {
                let status = 103;

                to are_answered_with_an_empty_500 { have(answers) equal(format!("{:?}", [(500, ""), (500, "")])) }
                to report_the_first_status_once { have(reports) equal(vec![EARLY_HINTS_REPORTED.to_owned()]) }
            }
        }
    }
}

/// Child processes of this binary, one fresh process for each case.
mod process {
    use super::support::runtime::{DEADLINE_VARIABLE, limits_from};
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };

    /// The environment variable that carries the case to the child.
    const CASE: &str = "LEPTOS_NTEX_PROCESS_CASE";
    /// The prefix of the line that carries the observation of the child.
    const OBSERVED: &str = "OBSERVED ";

    /// What a child process reported.
    #[derive(Debug)]
    pub struct Report {
        /// The value of the `OBSERVED` line that the child printed; empty when
        /// it printed none.
        pub observation: String,
        /// The lines that the child wrote to stderr.
        pub stderr_lines: Vec<String>,
    }

    /// Re-executes this test binary as a child that plays `case` in the test
    /// `role_test_path`, and kills it when its output is not closed within
    /// the limit of a run of `support::runtime`.
    pub fn fresh(role_test_path: &str, case: &str) -> Report {
        let mut child = Command::new(std::env::current_exe().expect("the path of this binary"))
            .args(["--exact", role_test_path, "--nocapture", "--test-threads=1"])
            .env(CASE, case)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn a child process");
        let (closed, closed_rx) = mpsc::channel();
        let read = |mut pipe: Box<dyn Read + Send>| {
            let closed = closed.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                let _ = closed.send(());
                text
            })
        };
        let stdout = read(Box::new(child.stdout.take().unwrap()));
        let stderr = read(Box::new(child.stderr.take().unwrap()));
        let limit = limits_from(std::env::var_os(DEADLINE_VARIABLE).as_deref()).run_ms;
        let deadline = Instant::now() + Duration::from_millis(limit);
        for _pipe in 0..2 {
            let left = deadline.saturating_duration_since(Instant::now());
            if closed_rx.recv_timeout(left).is_err() {
                let _ = child.kill();
                break;
            }
        }
        child.wait().expect("wait for the child process");
        let stdout = stdout.join().expect("read the stdout of the child");
        let stderr = stderr.join().expect("read the stderr of the child");
        Report {
            observation: stdout
                .lines()
                .find_map(|line| line.strip_prefix(OBSERVED))
                .unwrap_or_default()
                .to_owned(),
            stderr_lines: stderr.lines().map(str::to_owned).collect(),
        }
    }

    /// In the child: runs `scenario` for the requested case and exits. A
    /// no-op in the parent.
    pub fn play(scenario: impl FnOnce(&str)) {
        if let Ok(case) = std::env::var(CASE) {
            scenario(&case);
            let _ = std::io::stdout().flush();
            std::process::exit(0);
        }
    }

    /// Prints the `OBSERVED` line of the child.
    pub fn observed(value: impl std::fmt::Debug) {
        // libtest has already written the name of the role without a line
        // break.
        println!("\n{OBSERVED}{value:?}");
    }
}
