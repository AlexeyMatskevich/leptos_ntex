//! The cleanup of a page's reactive Owner when the page or one of its
//! `on_cleanup` hooks panics.
//!
//! A panic that leaves a destructor while the thread is already unwinding
//! aborts the process, so every observation runs in a fresh child process:
//! the subject re-executes this binary for the selected leaf, the child serves
//! one page inside `catch_unwind` and prints what it observed on stdout, and
//! the parent reads that line and the child's exit code.

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexRouteListing, RequestRuntime, register_leptos_routes};
use leptos_router::{Method, SsrMode};
use lets_expect::*;
use ntex::web::{App, test};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

const CHILD_PAGE: &str = "LEPTOS_NTEX_UNWIND_PAGE";
const CHILD_HOOK: &str = "LEPTOS_NTEX_UNWIND_HOOK";
const OUTCOME: &str = "outcome: ";
const PAGE_PANIC: &str = "the page fails";
const HOOK_PANIC: &str = "the cleanup hook fails";

/// How the page's `app_fn` ends.
#[derive(Clone, Copy, Debug)]
enum Page {
    /// Returns its view.
    Returns,
    /// Panics with [`PAGE_PANIC`] after it registered its cleanup hook.
    Panics,
}

/// How the `on_cleanup` hook that the page registers on its own reactive Owner
/// ends.
#[derive(Clone, Copy, Debug)]
enum Hook {
    /// Returns.
    Returns,
    /// Panics with [`HOOK_PANIC`].
    Panics,
}

#[derive(Debug, PartialEq)]
struct Observation {
    /// The exit code of the child; `None` when a signal ended it.
    exit_code: Option<i32>,
    /// `escaped <payload>` when a panic left the request, `finished`
    /// otherwise, followed by `, <n> cleanup hook runs`; `None` when the
    /// child did not get that far.
    outcome: Option<String>,
}

fn observe(page: Page, hook: Hook) -> Observation {
    if std::env::var_os(CHILD_PAGE).is_some() {
        child();
    }
    let leaf = std::thread::current()
        .name()
        .expect("libtest names the selected leaf")
        .to_owned();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
        .env(CHILD_PAGE, format!("{page:?}"))
        .env(CHILD_HOOK, format!("{hook:?}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the observed process");
    let mut stderr = child.stderr.take().unwrap();
    let stderr = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
    });
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .expect("read the observed process");
    let status = child.wait().expect("wait for the observed process");
    stderr.join().expect("read stderr");
    Observation {
        exit_code: status.code(),
        outcome: stdout
            .lines()
            .find_map(|line| line.strip_prefix(OUTCOME))
            .map(str::to_owned),
    }
}

static HOOK_RUNS: AtomicUsize = AtomicUsize::new(0);

fn child() -> ! {
    let page = match std::env::var(CHILD_PAGE).unwrap().as_str() {
        "Returns" => Page::Returns,
        "Panics" => Page::Panics,
        other => panic!("this spec has no page that {other}"),
    };
    let hook = match std::env::var(CHILD_HOOK).unwrap().as_str() {
        "Returns" => Hook::Returns,
        "Panics" => Hook::Panics,
        other => panic!("this spec has no hook that {other}"),
    };
    // A technical deadline for a broken child, not a synchronization point.
    let (finished, finished_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            finished_rx.recv_timeout(std::time::Duration::from_secs(60))
        {
            std::process::exit(2);
        }
    });
    let escaped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve(page, hook)))
        .err()
        .map(|payload| {
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a payload that is not text".to_owned())
        });
    let ending = match escaped {
        Some(payload) => format!("escaped {payload}"),
        None => "finished".to_owned(),
    };
    let runs = HOOK_RUNS.load(Ordering::SeqCst);
    // libtest has already written this leaf's name without a line break.
    println!();
    println!("{OUTCOME}{ending}, {runs} cleanup hook runs");
    let _ = finished.send(());
    std::process::exit(0)
}

/// Serves one request for the page. A panic of the page leaves this
/// function, and the page's Owner is cleaned up while that panic unwinds.
fn serve(page: Page, hook: Hook) {
    let system = ntex::rt::System::new(
        "owner-cleanup-unwind",
        RequestRuntime::new(ntex::rt::DefaultRuntime),
    );
    system.block_on(async move {
        let root = std::env::temp_dir().join(format!(
            "leptos_ntex_owner_cleanup_unwind_{}",
            std::process::id()
        ));
        let options = LeptosOptions::builder()
            .output_name("unwind")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let routes = vec![NtexRouteListing::new(
            "/".to_owned(),
            SsrMode::Async,
            [Method::Get],
            vec![],
        )];
        let app = test::init_service(App::new().state(options).configure(move |cfg| {
            register_leptos_routes(cfg, routes, move || {
                on_cleanup(move || {
                    HOOK_RUNS.fetch_add(1, Ordering::SeqCst);
                    if let Hook::Panics = hook {
                        panic!("{HOOK_PANIC}");
                    }
                });
                if let Page::Panics = page {
                    panic!("{PAGE_PANIC}");
                }
                view! { <p>"page"</p> }
            })
        }))
        .await;
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/").to_request()).await;
        let _ = test::read_body(response).await;
    });
}

lets_expect! {
    expect(observe(page, hook)) as the_page_owner_cleanup {
        let page = Page::Returns;
        let hook = Hook::Returns;

        to runs_the_hook_once_and_finishes {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some("finished, 1 cleanup hook runs".to_owned()),
            })
        }

        when the_hook_panics {
            let hook = Hook::Panics;
            to lets_the_hook_panic_leave_the_request {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some(format!("escaped {HOOK_PANIC}, 1 cleanup hook runs")),
                })
            }
        }

        when the_page_panics {
            let page = Page::Panics;
            to runs_the_hook_while_the_page_panic_unwinds {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some(format!("escaped {PAGE_PANIC}, 1 cleanup hook runs")),
                })
            }

            when the_hook_panics_as_well {
                let hook = Hook::Panics;
                to keeps_unwinding_with_the_page_panic {
                    equal(Observation {
                        exit_code: Some(0),
                        outcome: Some(format!("escaped {PAGE_PANIC}, 1 cleanup hook runs")),
                    })
                }
            }
        }
    }
}
