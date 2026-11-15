//! What the adapter reports when the application writes to the
//! `ResponseOptions` of a server function after the adapter took their
//! parts for its response.
//!
//! Each report is made once per process, so each case runs in a fresh child
//! process: the parent re-executes this binary with the role [`process_role`]
//! and the name of the case. In the child, the function of
//! [`KeepsItsOptions`], which `handle_server_fns` dispatches, keeps a handle
//! of its `ResponseOptions`; the child sends one request, and the writes of
//! [`write_twice_of_each_kind`] go to that handle before the function
//! returns or after its response arrived, as the case says. The child prints
//! the status of the answer, and the leaves read it and the lines of stderr.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use lets_expect::*;
use ntex::http::{
    Method as HttpMethod, StatusCode,
    header::{HeaderName, HeaderValue},
};
use ntex::web::{App, test};
use server_fn::ServerFn;
use std::sync::Mutex;

/// The line that the child writes to stderr for the first status written
/// late.
const STATUS_REPORTED: &str = "warning: leptos_ntex_unofficial: a status was set through \
     `ResponseOptions` after the adapter took its parts; the adapter does not apply it";

/// The line that the child writes to stderr for the first header field
/// written late.
const HEADER_REPORTED: &str = "warning: leptos_ntex_unofficial: a header field was set through \
     `ResponseOptions` after the adapter took its parts; the adapter does not apply it";

/// The line that the child writes to stderr for the first overwrite written
/// late.
const OVERWRITE_REPORTED: &str = "warning: leptos_ntex_unofficial: `ResponseOptions` was \
     overwritten after the adapter took its parts; the adapter does not apply it";

/// When the writes of a case go to the `ResponseOptions` of the function.
#[derive(Clone, Copy, Debug)]
enum When {
    /// In the function, before it returns.
    BeforeTheFunctionReturns,
    /// In the child, after the response arrived.
    AfterTheResponseArrived,
}

/// The `ResponseOptions` that the function of the last request kept.
static KEPT: Mutex<Option<adapter::ResponseOptions>> = Mutex::new(None);

/// Whether the function writes to its `ResponseOptions` before it returns.
static WRITES_IN_THE_FUNCTION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Two writes of each kind to `options`: two statuses, an inserted and an
/// appended header field, and two overwrites, the last with the status `202`.
fn write_twice_of_each_kind(options: &adapter::ResponseOptions) {
    options.set_status(StatusCode::CREATED);
    options.set_status(StatusCode::ACCEPTED);
    options.insert_header(
        HeaderName::from_static("x-late"),
        HeaderValue::from_static("inserted"),
    );
    options.append_header(
        HeaderName::from_static("x-late"),
        HeaderValue::from_static("appended"),
    );
    options.overwrite(adapter::ResponseParts::default());
    options.overwrite(adapter::ResponseParts {
        status: Some(StatusCode::ACCEPTED),
        ..Default::default()
    });
}

#[server(name = KeepsItsOptions, prefix = "/late", endpoint = "keeps", server = adapter::NtexServerFnBackend)]
async fn keeps_its_options() -> Result<(), ServerFnError> {
    let options = expect_context::<adapter::ResponseOptions>();
    if WRITES_IN_THE_FUNCTION.load(std::sync::atomic::Ordering::SeqCst) {
        write_twice_of_each_kind(&options);
    }
    *KEPT.lock().unwrap() = Some(options);
    Ok(())
}

/// The status of the answer to one request of [`KeepsItsOptions`], with the
/// writes at `when`.
fn answer(when: When) -> u16 {
    WRITES_IN_THE_FUNCTION.store(
        matches!(when, When::BeforeTheFunctionReturns),
        std::sync::atomic::Ordering::SeqCst,
    );
    adapter::register_explicit::<KeepsItsOptions>();
    let options = LeptosOptions::builder()
        .output_name("response_options_late_write")
        .build();
    ntex::rt::System::build()
        .testing()
        .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(async move {
            let app = test::init_service(
                App::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
                    .route("/late/{tail}*", adapter::handle_server_fns()),
            )
            .await;
            let request = test::TestRequest::with_uri(KeepsItsOptions::PATH)
                .method(HttpMethod::POST)
                .header("content-type", "application/x-www-form-urlencoded")
                .to_request();
            let response = test::call_service(&app, request).await;
            let status = response.status().as_u16();
            let _ = test::read_body(response).await;
            if matches!(when, When::AfterTheResponseArrived) {
                let kept = KEPT.lock().unwrap().take();
                write_twice_of_each_kind(&kept.expect("the function kept its options"));
            }
            status
        })
}

fn scenario(case: &str) {
    process::observed(match case {
        "before the function returns" => answer(When::BeforeTheFunctionReturns),
        "after the response arrived" => answer(When::AfterTheResponseArrived),
        _ => panic!("this spec has no case named {case}"),
    });
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as two_writes_of_each_kind_to_the_options_of_a_server_function {
        let case = "before the function returns";

        to are_answered_with_the_status_of_the_last_overwrite { have(observation) equal("202".to_owned()) }
        to report_nothing { have(stderr_lines) equal(Vec::<String>::new()) }

        when they_go_to_the_options_after_the_response_arrived {
            let case = "after the response arrived";

            to report_the_first_write_of_each_kind_once {
                have(stderr_lines) equal(vec![
                    STATUS_REPORTED.to_owned(),
                    HEADER_REPORTED.to_owned(),
                    OVERWRITE_REPORTED.to_owned(),
                ])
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
