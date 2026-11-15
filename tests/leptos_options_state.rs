//! What the routes of the adapter that read `LeptosOptions` from the
//! configuration of the application answer, with and without them.
//!
//! The report about missing options is made once per process, so each case
//! runs in a fresh child process: the parent re-executes this binary with the
//! role [`process_role`] and the name of the case, and the child mounts a
//! static page through `LeptosRoutes` on `App`, another through
//! `register_leptos_routes` in a second application, and the fallback of
//! `file_and_error_handler` in both, requests each of them twice, and prints
//! what each request was answered.

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::LeptosRoutes as _;
use leptos::prelude::*;
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::web::{App, State, WebAppConfig, test};

/// The paths that the child requests, in order, and whether the application
/// of `register_leptos_routes` answers each.
const REQUESTS: [(&str, bool); 6] = [
    ("/on-the-app", false),
    ("/on-the-app", false),
    ("/in-a-configuration", true),
    ("/in-a-configuration", true),
    ("/missing.txt", false),
    ("/missing.txt", false),
];

/// The line that the child writes to stderr when the options are missing.
const MISSING_OPTIONS: &str = "error: leptos_ntex_unofficial: no `LeptosOptions` in the \
     application configuration, so the routes of this adapter that read them answer 500; \
     register them with `App::with_config(WebAppConfig::new().set_value(options))`";

/// What the body of an answer holds.
#[derive(Clone, Copy, Debug)]
enum Body {
    Empty,
    Text,
}

/// An application state whose error domain is its own.
#[derive(Clone)]
struct Bare;

/// The error domain of [`Bare`].
#[derive(Debug)]
struct BareError;

impl State for Bare {
    type Error = BareError;
}

#[component]
fn Page() -> impl IntoView {
    view! { <p>"page"</p> }
}

/// Runs `future` on a System whose runner opens a request scope.
fn on_ntex<F: std::future::Future + 'static>(future: F) -> F::Output {
    ntex::rt::System::build()
        .testing()
        .build(adapter::RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(future)
}

/// The status and the body of each of [`REQUESTS`] to an application with
/// the state `state`, with the options in its configuration when
/// `registered` holds.
fn answers<St: State + Clone>(state: St, registered: bool) -> Vec<(u16, Body)> {
    let root = support::root::TempRoot::new("leptos_options_state");
    let options = LeptosOptions::builder()
        .output_name("leptos_options_state")
        .site_root(root.path().to_string_lossy().into_owned())
        .build();
    on_ntex(async move {
        let static_page = |path: &str| {
            vec![adapter::NtexRouteListing::new(
                path.to_owned(),
                SsrMode::Static(StaticRoute::new()),
                [Method::Get],
                vec![],
            )]
        };
        let config = || {
            if registered {
                WebAppConfig::new().set_value(options.clone())
            } else {
                WebAppConfig::new()
            }
        };
        let fallback = || {
            adapter::file_and_error_handler::<_, St, _>(|_: LeptosOptions| {
                view! { <p>"shell"</p> }
            })
        };
        let on_the_app = test::init_service_st(
            state.clone(),
            App::<St>::new()
                .with_config(config())
                .leptos_routes(static_page("/on-the-app"), Page)
                .route("/{tail}*", fallback()),
        )
        .await;
        let in_a_configuration = test::init_service_st(
            state,
            App::<St>::new()
                .with_config(config())
                .configure(|cfg| {
                    adapter::register_leptos_routes(cfg, static_page("/in-a-configuration"), Page)
                })
                .route("/{tail}*", fallback()),
        )
        .await;
        let mut answers = Vec::new();
        for (path, configured) in REQUESTS {
            let app = if configured {
                &in_a_configuration
            } else {
                &on_the_app
            };
            let response =
                test::call_service(app, test::TestRequest::with_uri(path).to_request()).await;
            let status = response.status().as_u16();
            let body = test::read_body(response).await;
            answers.push((
                status,
                if body.is_empty() {
                    Body::Empty
                } else {
                    Body::Text
                },
            ));
        }
        answers
    })
}

fn scenario(case: &str) {
    process::observed(match case {
        "registered" => answers((), true),
        "missing" => answers((), false),
        "missing with a state of its own" => answers(Bare, false),
        _ => panic!("this spec has no case named {case}"),
    });
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

lets_expect! {
    expect(process::fresh("process_role", case)) as an_application_with_static_pages_and_the_file_fallback {
        let case = "registered";

        to answers_the_page_and_the_shell_of_the_fallback {
            have(observation) equal(format!("{:?}", [
                (200, Body::Text),
                (200, Body::Text),
                (200, Body::Text),
                (200, Body::Text),
                (404, Body::Text),
                (404, Body::Text),
            ]))
        }

        to reports_nothing {
            have(stderr_lines) equal(Vec::<String>::new())
        }

        when the_options_are_not_in_its_configuration {
            let case = "missing";

            to answers_each_request_with_an_empty_500 {
                have(observation) equal(format!("{:?}", [(500, Body::Empty); 6]))
            }

            to reports_the_missing_options_once {
                have(stderr_lines) equal(vec![MISSING_OPTIONS.to_owned()])
            }

            when its_state_has_an_error_domain_of_its_own {
                let case = "missing with a state of its own";

                to answers_each_request_with_an_empty_500 {
                    have(observation) equal(format!("{:?}", [(500, Body::Empty); 6]))
                }

                to reports_the_missing_options_once {
                    have(stderr_lines) equal(vec![MISSING_OPTIONS.to_owned()])
                }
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
