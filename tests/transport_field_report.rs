//! What the adapter reports when a page sets through `ResponseOptions` a
//! header field of the HTTP transport or an informational status.
//!
//! Each report is made once per process, so each case runs in a fresh child
//! process: the parent re-executes this binary with the role
//! [`process_role`] and the name of the case, and the child requests two
//! pages, each of which sets one field or the status through
//! `ResponseOptions`, and prints the status of each answer.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_router::Method;
use lets_expect::*;
use ntex::http::{
    StatusCode,
    header::{HeaderName, HeaderValue},
};
use ntex::web::{App, test};

/// The line that the child writes to stderr for the field `upgrade`.
const UPGRADE_REPORTED: &str = "warning: leptos_ntex_unofficial: `ResponseOptions` set the \
     header field `upgrade`, which belongs to the HTTP transport or to the WebSocket handshake; \
     the adapter does not copy such fields into a response";

/// The line that the child writes to stderr for the status `103`.
const EARLY_HINTS_REPORTED: &str = "error: leptos_ntex_unofficial: the status of a response of \
     the application is `103 Early Hints`, an informational status, which is not the status of a \
     final response; the adapter answers `500` in its place";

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
fn page_setting(set: Set) -> ntex::web::Route<ntex::web::DefaultError> {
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
                    .state(options)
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
