//! The destructor steps that the adapter runs for a page, its deferred work
//! and the native requests of a request scope, when application code panics
//! in them, or in the page.
//!
//! A panic that leaves a destructor while the thread is already unwinding
//! aborts the process, so every observation runs in a fresh child process:
//! the subject re-executes this binary for the selected leaf, the child serves
//! one page inside `catch_unwind` and prints what it observed on stdout, and
//! the parent reads that line and the child's exit code.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::StreamExt;
use leptos::prelude::*;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_ntex_unofficial::{
    NtexRouteListing, Request, RequestScope, handle_response_inner, register_leptos_routes,
};
use leptos_router::{Method, SsrMode};
use lets_expect::*;
use ntex::web::{App, test};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

const CHILD: &str = "LEPTOS_NTEX_UNWIND_CHILD";
const OUTCOME: &str = "outcome: ";
const PAGE_PANIC: &str = "the page fails";
const HOOK_PANIC: &str = "the cleanup hook fails";
const BODY_PANIC: &str = "the body fails when it is dropped";
const CALLER_PANIC: &str = "the caller fails while it holds the response";
const DEFERRED_PANIC: &str = "the deferred work fails when it is dropped";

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

/// Which destructor step of a page whose response is dropped before the end
/// of its body panics.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// None.
    None,
    /// The body: the rest of the stream of the page, which panics with
    /// [`BODY_PANIC`] when it is dropped.
    Body,
    /// The `on_cleanup` hook of the page, with [`HOOK_PANIC`].
    Hook,
}

/// What the child does with the response of the page before it read its
/// body to the end.
#[derive(Clone, Copy, Debug)]
enum Drop {
    /// Drops it.
    Plainly,
    /// Panics with [`CALLER_PANIC`] while it holds it, so it is dropped
    /// while that panic unwinds.
    WhileUnwinding,
}

/// Where the two units of deferred work of the page of [`deferred`] are when
/// the future of its response is dropped.
#[derive(Clone, Copy, Debug)]
enum Deferred {
    /// In the shared context of the page: its render waits for ever before
    /// the page asks for them.
    Registered,
    /// In the batch that the page awaits.
    Awaited,
}

/// What the child serves.
#[derive(Clone, Copy, Debug)]
enum Child {
    /// A request for the page through an ntex service, read to its end.
    Served(Page, Hook),
    /// The response of `handle_response_inner`, dropped before its end.
    Dropped(Step, Drop),
    /// The future of the response of `handle_response_inner`, dropped after
    /// its first poll, whose page registered two units of deferred work that
    /// each panic with [`DEFERRED_PANIC`] when they are dropped.
    DeferredWork(Deferred, Drop),
    /// A request scope whose native request panics with [`BODY_PANIC`]
    /// when it is dropped, closed while a panic of the caller unwinds and a
    /// handle of that request is held.
    ScopeClosedWhileUnwinding,
    /// The last handle of a native request that panics with [`BODY_PANIC`]
    /// when it is dropped, dropped on its origin while a panic of the caller
    /// unwinds and its scope is open.
    LastHandleDroppedWhileUnwinding,
    /// A request scope with two native requests that each panic with
    /// [`BODY_PANIC`] when they are dropped, closed while their handles are
    /// held and no panic unwinds.
    ScopeClosedOverTwoPanickingRequests,
}

#[derive(Debug, PartialEq)]
struct Observation {
    /// The exit code of the child; `None` when a signal ended it.
    exit_code: Option<i32>,
    /// `escaped <payload>` when a panic left what the child served,
    /// `finished` otherwise, with ` with <status>` when the child read a
    /// response, followed by `, <n> cleanup hook runs`, and for
    /// [`Child::DeferredWork`] by `, <n> units of deferred work destroyed`;
    /// `None` when the child did not get that far.
    outcome: Option<String>,
}

fn observe(child: Child) -> Observation {
    if std::env::var_os(CHILD).is_some() {
        run_child();
    }
    let leaf = std::thread::current()
        .name()
        .expect("libtest names the selected leaf")
        .to_owned();
    let mut process = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
        .env(CHILD, format!("{child:?}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the observed process");
    let mut stderr = process.stderr.take().unwrap();
    let stderr = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
    });
    let mut stdout = String::new();
    process
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .expect("read the observed process");
    let status = process.wait().expect("wait for the observed process");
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

/// The units of deferred work whose destructor ran.
static UNITS_DESTROYED: AtomicUsize = AtomicUsize::new(0);

/// The child of the leaf, as [`CHILD`] names it.
fn child_of_the_environment() -> Child {
    let name = std::env::var(CHILD).unwrap();
    [
        Child::Served(Page::Returns, Hook::Returns),
        Child::Served(Page::Returns, Hook::Panics),
        Child::Served(Page::Panics, Hook::Returns),
        Child::Served(Page::Panics, Hook::Panics),
        Child::Dropped(Step::None, Drop::Plainly),
        Child::Dropped(Step::None, Drop::WhileUnwinding),
        Child::Dropped(Step::Body, Drop::Plainly),
        Child::Dropped(Step::Body, Drop::WhileUnwinding),
        Child::Dropped(Step::Hook, Drop::Plainly),
        Child::Dropped(Step::Hook, Drop::WhileUnwinding),
        Child::DeferredWork(Deferred::Registered, Drop::Plainly),
        Child::DeferredWork(Deferred::Registered, Drop::WhileUnwinding),
        Child::DeferredWork(Deferred::Awaited, Drop::Plainly),
        Child::DeferredWork(Deferred::Awaited, Drop::WhileUnwinding),
        Child::ScopeClosedWhileUnwinding,
        Child::LastHandleDroppedWhileUnwinding,
        Child::ScopeClosedOverTwoPanickingRequests,
    ]
    .into_iter()
    .find(|child| format!("{child:?}") == name)
    .unwrap_or_else(|| panic!("this spec has no child {name}"))
}

fn run_child() -> ! {
    let child = child_of_the_environment();
    // A technical deadline for a broken child, not a synchronization point.
    let (finished, finished_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            finished_rx.recv_timeout(std::time::Duration::from_secs(60))
        {
            std::process::exit(2);
        }
    });
    let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match child {
        Child::Served(page, hook) => Some(serve(page, hook)),
        Child::Dropped(step, drop) => {
            dropped(step, drop);
            None
        }
        Child::DeferredWork(deferred, drop) => {
            dropped_over_deferred_work(deferred, drop);
            None
        }
        Child::ScopeClosedWhileUnwinding => {
            closed_while_unwinding();
            None
        }
        Child::LastHandleDroppedWhileUnwinding => {
            last_handle_dropped_while_unwinding();
            None
        }
        Child::ScopeClosedOverTwoPanickingRequests => {
            closed_over_two_panicking_requests();
            None
        }
    }));
    let ending = match served {
        Ok(Some(status)) => format!("finished with {status}"),
        Ok(None) => "finished".to_owned(),
        Err(payload) => format!(
            "escaped {}",
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a payload that is not text".to_owned())
        ),
    };
    let runs = HOOK_RUNS.load(Ordering::SeqCst);
    let units = match child {
        Child::DeferredWork(..) => format!(
            ", {} units of deferred work destroyed",
            UNITS_DESTROYED.load(Ordering::SeqCst)
        ),
        _ => String::new(),
    };
    // libtest has already written this leaf's name without a line break.
    println!();
    println!("{OUTCOME}{ending}, {runs} cleanup hook runs{units}");
    let _ = finished.send(());
    std::process::exit(0)
}

/// Registers the `on_cleanup` hook of the page, which panics with
/// [`HOOK_PANIC`] when `panics`.
fn register_hook(panics: bool) {
    on_cleanup(move || {
        HOOK_RUNS.fetch_add(1, Ordering::SeqCst);
        if panics {
            panic!("{HOOK_PANIC}");
        }
    });
}

/// Serves one request for the page and returns the status of its response,
/// whose body it reads to the end.
fn serve(page: Page, hook: Hook) -> u16 {
    let panics =
        usize::from(matches!(page, Page::Panics)) + usize::from(matches!(hook, Hook::Panics));
    support::runtime::run_expecting_panics(panics, move || async move {
        // The site root names no directory; its parent holds whatever the
        // adapter could create there.
        let parent = support::root::TempRoot::new("owner_cleanup_unwind");
        let root = parent.join("site");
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
        let app = test::init_service(
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .configure(move |cfg| {
                    register_leptos_routes(cfg, routes, move || {
                        register_hook(matches!(hook, Hook::Panics));
                        if let Page::Panics = page {
                            panic!("{PAGE_PANIC}");
                        }
                        view! { <p>"page"</p> }
                    })
                }),
        )
        .await;
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/").to_request()).await;
        let status = response.status().as_u16();
        let _ = test::read_body(response).await;
        status
    })
}

/// A value that panics with [`BODY_PANIC`] when it is dropped, when it was
/// made to.
struct PanicsWhenDropped(bool);

impl std::ops::Drop for PanicsWhenDropped {
    fn drop(&mut self) {
        if self.0 {
            panic!("{BODY_PANIC}");
        }
    }
}

/// A unit of deferred work that counts in [`UNITS_DESTROYED`] and then
/// panics with [`DEFERRED_PANIC`] when it is dropped.
struct DeferredUnit;

impl std::ops::Drop for DeferredUnit {
    fn drop(&mut self) {
        UNITS_DESTROYED.fetch_add(1, Ordering::SeqCst);
        panic!("{DEFERRED_PANIC}");
    }
}

/// The stream of the page of [`dropped`]: a first chunk, then a wait that
/// never ends, while it holds a [`PanicsWhenDropped`] made to panic when the
/// child is of [`Step::Body`].
fn waiting_body(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    let guard = PanicsWhenDropped(matches!(
        child_of_the_environment(),
        Child::Dropped(Step::Body, _)
    ));
    Box::pin(async move {
        Box::pin(
            futures::stream::iter(["<p>page</p>".to_owned()])
                .chain(futures::stream::pending())
                .map(move |chunk| {
                    let _ = &guard;
                    chunk
                }),
        ) as PinnedStream<String>
    })
}

/// Gets the response of a page from `handle_response_inner`, whose stream
/// waits after its first chunk, and drops it as `drop` says.
fn dropped(step: Step, drop: Drop) {
    // The panic of the caller leaves the run, so it is not counted.
    let panics = usize::from(!matches!(step, Step::None));
    support::runtime::run_expecting_panics(panics, move || async move {
        let response = handle_response_inner(
            move || register_hook(matches!(step, Step::Hook)),
            || "page",
            test::TestRequest::get().uri("/").to_http_request(),
            ntex::http::Payload::None,
            waiting_body,
        )
        .await;
        match drop {
            Drop::Plainly => std::mem::drop(response),
            Drop::WhileUnwinding => {
                let _held = response;
                panic!("{CALLER_PANIC}");
            }
        }
    });
}

/// The stream of a page that never comes.
fn never_rendered(
    _: &'static str,
    _: BoxedFnOnce<PinnedStream<String>>,
    _: bool,
) -> PinnedFuture<PinnedStream<String>> {
    Box::pin(futures::future::pending())
}

/// Polls once the future of the response of a page from
/// `handle_response_inner` that registers two units of deferred work, each
/// waiting for ever and holding a [`DeferredUnit`], where `deferred` says,
/// and drops it as `drop` says.
fn dropped_over_deferred_work(deferred: Deferred, drop: Drop) {
    let builder = match deferred {
        Deferred::Registered => never_rendered,
        Deferred::Awaited => waiting_body,
    };
    support::runtime::run_expecting_panics(2, move || async move {
        let mut response = Box::pin(handle_response_inner(
            || {
                register_hook(false);
                for _ in 0..2 {
                    let guard = DeferredUnit;
                    Owner::current_shared_context()
                        .expect("the root Owner of a page has a shared context")
                        .defer_stream(Box::pin(async move {
                            let _guard = guard;
                            futures::future::pending::<()>().await;
                        }));
                }
            },
            || "page",
            test::TestRequest::get().uri("/").to_http_request(),
            ntex::http::Payload::None,
            builder,
        ));
        assert!(
            futures::poll!(response.as_mut()).is_pending(),
            "the response waits"
        );
        match drop {
            Drop::Plainly => std::mem::drop(response),
            Drop::WhileUnwinding => {
                let _held = response;
                panic!("{CALLER_PANIC}");
            }
        }
    });
}

/// Registers in the current scope a native request whose destruction
/// panics, and returns its handle.
fn panicking_request() -> Request {
    let native = test::TestRequest::default().to_http_request();
    native.extensions_mut().insert(PanicsWhenDropped(true));
    Request::new(&native)
}

/// Opens a request scope, registers a native request in it whose
/// destruction panics, and panics while it holds the scope and the handle;
/// the scope is declared after the handle, so the unwind closes it first.
fn closed_while_unwinding() {
    let scope = RequestScope::new();
    let _request = panicking_request();
    let _scope = scope;
    panic!("{CALLER_PANIC}");
}

/// Opens a request scope, registers a native request in it whose
/// destruction panics, and panics while it holds the scope and the handle;
/// the handle is declared after the scope, so the unwind drops it first.
fn last_handle_dropped_while_unwinding() {
    let _scope = RequestScope::new();
    let _request = panicking_request();
    panic!("{CALLER_PANIC}");
}

/// Opens a request scope, registers two native requests in it whose
/// destruction panics, and closes the scope while it holds their handles.
fn closed_over_two_panicking_requests() {
    let scope = RequestScope::new();
    let _requests = [panicking_request(), panicking_request()];
    std::mem::drop(scope);
}

lets_expect! {
    expect(observe(Child::ScopeClosedWhileUnwinding)) as a_request_scope_closed_while_a_panic_unwinds {
        to lets_that_panic_go_on_past_a_panicking_native_destructor {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some(format!("escaped {CALLER_PANIC}, 0 cleanup hook runs")),
            })
        }
    }

    expect(observe(Child::LastHandleDroppedWhileUnwinding)) as the_last_handle_of_a_request_dropped_while_a_panic_unwinds {
        to lets_that_panic_go_on_past_a_panicking_native_destructor {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some(format!("escaped {CALLER_PANIC}, 0 cleanup hook runs")),
            })
        }
    }

    expect(observe(Child::ScopeClosedOverTwoPanickingRequests)) as a_request_scope_closed_over_two_native_requests_whose_destructors_panic {
        to resumes_one_destructor_panic_after_the_whole_batch {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some(format!("escaped {BODY_PANIC}, 0 cleanup hook runs")),
            })
        }
    }

    expect(observe(Child::Served(page, hook))) as a_page_whose_application_code_panics {
        let page = Page::Returns;
        let hook = Hook::Returns;

        to runs_the_hook_once_and_finishes {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some("finished with 200, 1 cleanup hook runs".to_owned()),
            })
        }

        when the_hook_panics {
            let hook = Hook::Panics;
            to keeps_the_hook_panic_inside_the_adapter {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some("finished with 200, 1 cleanup hook runs".to_owned()),
                })
            }
        }

        when the_page_panics {
            let page = Page::Panics;
            to answers_with_500_and_runs_the_hook_once {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some("finished with 500, 1 cleanup hook runs".to_owned()),
                })
            }

            when the_hook_panics_as_well {
                let hook = Hook::Panics;
                to answers_with_500_and_runs_the_hook_once {
                    equal(Observation {
                        exit_code: Some(0),
                        outcome: Some("finished with 500, 1 cleanup hook runs".to_owned()),
                    })
                }
            }
        }
    }

    expect(observe(Child::Dropped(step, drop))) as the_response_of_a_page_dropped_before_the_end_of_its_body {
        let step = Step::None;
        let drop = Drop::Plainly;

        to runs_the_hook_once {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some("finished, 1 cleanup hook runs".to_owned()),
            })
        }

        when the_body_panics_when_it_is_dropped {
            let step = Step::Body;
            to keeps_the_panic_inside_the_adapter {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some("finished, 1 cleanup hook runs".to_owned()),
                })
            }
        }

        when the_hook_panics {
            let step = Step::Hook;
            to keeps_the_panic_inside_the_adapter {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some("finished, 1 cleanup hook runs".to_owned()),
                })
            }
        }

        when it_is_dropped_while_a_panic_of_the_caller_unwinds {
            let drop = Drop::WhileUnwinding;
            to lets_the_panic_of_the_caller_go_on {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")),
                })
            }

            when the_body_panics_when_it_is_dropped {
                let step = Step::Body;
                to lets_the_panic_of_the_caller_go_on {
                    equal(Observation {
                        exit_code: Some(0),
                        outcome: Some(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")),
                    })
                }
            }

            when the_hook_panics {
                let step = Step::Hook;
                to lets_the_panic_of_the_caller_go_on {
                    equal(Observation {
                        exit_code: Some(0),
                        outcome: Some(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")),
                    })
                }
            }
        }
    }

    expect(observe(Child::DeferredWork(deferred, drop))) as the_future_of_a_page_dropped_over_two_units_of_deferred_work_whose_destructors_panic {
        let deferred = Deferred::Registered;
        let drop = Drop::Plainly;

        to keeps_both_panics_inside_the_adapter_and_runs_the_hook_once {
            equal(Observation {
                exit_code: Some(0),
                outcome: Some("finished, 1 cleanup hook runs, 2 units of deferred work destroyed".to_owned()),
            })
        }

        when the_page_awaits_them {
            let deferred = Deferred::Awaited;
            to keeps_both_panics_inside_the_adapter_and_runs_the_hook_once {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some("finished, 1 cleanup hook runs, 2 units of deferred work destroyed".to_owned()),
                })
            }
        }

        when it_is_dropped_while_a_panic_of_the_caller_unwinds {
            let drop = Drop::WhileUnwinding;
            to lets_the_panic_of_the_caller_go_on {
                equal(Observation {
                    exit_code: Some(0),
                    outcome: Some(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs, 2 units of deferred work destroyed")),
                })
            }

            when the_page_awaits_them {
                let deferred = Deferred::Awaited;
                to lets_the_panic_of_the_caller_go_on {
                    equal(Observation {
                        exit_code: Some(0),
                        outcome: Some(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs, 2 units of deferred work destroyed")),
                    })
                }
            }
        }
    }
}
