//! The destructor steps that the adapter runs for a page, and for the
//! native requests of a request scope, when application code panics in
//! them, or in the page.
//!
//! A panic that leaves a destructor while the thread is already unwinding
//! aborts the process, so every observation runs in a child process of the
//! leaf: the child serves one page inside `catch_unwind` and observes what
//! it saw, and the leaf reads that observation of a child that exits with
//! status 0.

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
use std::sync::atomic::{AtomicUsize, Ordering};
use support::process;

const PAGE_PANIC: &str = "the page fails";
const HOOK_PANIC: &str = "the cleanup hook fails";
const BODY_PANIC: &str = "the body fails when it is dropped";
const CALLER_PANIC: &str = "the caller fails while it holds the response";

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

/// What the child does with what it holds: the response of the page before
/// it read its body to the end, or the native requests of a request scope
/// before the cleanup of [`Cleanup`].
#[derive(Clone, Copy, Debug)]
enum Drop {
    /// Drops it.
    Plainly,
    /// Panics with [`CALLER_PANIC`] while it holds it, so it is dropped
    /// while that panic unwinds.
    WhileUnwinding,
}

impl Drop {
    const ALL: [Self; 2] = [Self::Plainly, Self::WhileUnwinding];
}

/// The cleanup that destroys the two native requests of a request scope.
#[derive(Clone, Copy, Debug)]
enum Cleanup {
    /// The drop of their last handles, a tuple, on their origin while the
    /// scope is open.
    LastHandlesDrop,
    /// `RequestScope::collect` after their last handles dropped on another
    /// thread.
    Collection,
    /// The drop of the scope while their handles are held.
    ScopeCloses,
}

impl Cleanup {
    const ALL: [Self; 3] = [Self::LastHandlesDrop, Self::Collection, Self::ScopeCloses];
}

/// Which of the two native requests of a request scope panic with
/// [`BODY_PANIC`] when they are destroyed.
#[derive(Clone, Copy, Debug)]
enum Panicking {
    /// The first registered, whose handle is the first field of the tuple.
    One,
    /// Both.
    Both,
}

impl Panicking {
    const ALL: [Self; 2] = [Self::One, Self::Both];
}

/// What the child serves.
#[derive(Clone, Copy, Debug)]
enum Child {
    /// A request for the page through an ntex service, read to its end.
    Served(Page, Hook),
    /// The response of `handle_response_inner`, dropped before its end.
    Dropped(Step, Drop),
    /// The two native requests of a request scope, destroyed by a cleanup.
    Requests(Cleanup, Panicking, Drop),
}

/// What the child observed: `escaped <payload>` when a panic left what it
/// served, `finished` otherwise, with ` with <status>` when it read a
/// response, followed by `, <n> native requests destroyed` for
/// [`Child::Requests`] and by `, <n> cleanup hook runs` for the others;
/// `Err` with why the child did not exit with status 0 and that observation.
fn observe(child: Child) -> Result<String, String> {
    process::play(|_| run_child());
    process::answered(&process::this_test(), &format!("{child:?}")).map(|report| report.observation)
}

static HOOK_RUNS: AtomicUsize = AtomicUsize::new(0);
static NATIVE_DESTROYED: AtomicUsize = AtomicUsize::new(0);

/// The child of the leaf, as its case names it.
fn child_of_the_environment() -> Child {
    let name = process::case().expect("a child of the leaf has a case");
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
    ]
    .into_iter()
    .chain(Cleanup::ALL.into_iter().flat_map(|cleanup| {
        Panicking::ALL.into_iter().flat_map(move |panicking| {
            Drop::ALL
                .into_iter()
                .map(move |drop| Child::Requests(cleanup, panicking, drop))
        })
    }))
    .find(|child| format!("{child:?}") == name)
    .unwrap_or_else(|| panic!("this spec has no child {name}"))
}

fn run_child() {
    let served = match child_of_the_environment() {
        Child::Served(page, hook) => std::panic::catch_unwind(|| Some(serve(page, hook))),
        Child::Dropped(step, drop) => std::panic::catch_unwind(|| {
            dropped(step, drop);
            None
        }),
        Child::Requests(cleanup, panicking, drop) => return requests(cleanup, panicking, drop),
    };
    let runs = HOOK_RUNS.load(Ordering::SeqCst);
    process::observed(format_args!("{}, {runs} cleanup hook runs", ending(served)));
}

/// The start of an observation for how what the child served ended, with
/// the status of the response it read, if any.
fn ending(served: std::thread::Result<Option<u16>>) -> String {
    match served {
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
    }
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

/// A value of a native request that counts its destruction in
/// [`NATIVE_DESTROYED`] and then panics with [`BODY_PANIC`] when it was made
/// to.
struct CountsItsDestruction(bool);

impl std::ops::Drop for CountsItsDestruction {
    fn drop(&mut self) {
        NATIVE_DESTROYED.fetch_add(1, Ordering::SeqCst);
        if self.0 {
            panic!("{BODY_PANIC}");
        }
    }
}

/// Registers in the current scope a native request that holds a
/// [`CountsItsDestruction`] made to panic when `panics`, and returns its
/// handle.
fn native_request(panics: bool) -> Request {
    let native = test::TestRequest::default().to_http_request();
    native.extensions_mut().insert(CountsItsDestruction(panics));
    Request::new(&native)
}

/// Runs its cleanup when it is dropped.
struct CleansUpWhenDropped<'a>(Option<Box<dyn FnOnce() + 'a>>);

impl std::ops::Drop for CleansUpWhenDropped<'_> {
    fn drop(&mut self) {
        if let Some(cleanup) = self.0.take() {
            cleanup();
        }
    }
}

/// Opens a request scope, registers two native requests in it, the first
/// of which, or both, panic as `panicking` says, and destroys them with
/// `cleanup`, plainly or while a panic of the caller unwinds as `drop` says.
/// It observes while the scope or the handles that the cleanup does not
/// take are still alive, and drops them after that.
fn requests(cleanup: Cleanup, panicking: Panicking, drop: Drop) {
    let mut scope = Some(RequestScope::new());
    let mut handles = Some((
        native_request(true),
        native_request(matches!(panicking, Panicking::Both)),
    ));
    let run: Box<dyn FnOnce() + '_> = match cleanup {
        Cleanup::LastHandlesDrop => {
            let handles = handles.take();
            Box::new(move || std::mem::drop(handles))
        }
        Cleanup::Collection => {
            let held = handles.take();
            std::thread::spawn(move || std::mem::drop(held))
                .join()
                .expect("the last handles drop on another thread");
            let scope = scope.as_ref().expect("the scope is open");
            Box::new(move || {
                scope.collect();
            })
        }
        Cleanup::ScopeCloses => {
            let scope = scope.take();
            Box::new(move || std::mem::drop(scope))
        }
    };
    let cleaned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match drop {
        Drop::Plainly => run(),
        Drop::WhileUnwinding => {
            let _cleans_up = CleansUpWhenDropped(Some(run));
            panic!("{CALLER_PANIC}");
        }
    }));
    let destroyed = NATIVE_DESTROYED.load(Ordering::SeqCst);
    process::observed(format_args!(
        "{}, {destroyed} native requests destroyed",
        ending(cleaned.map(|()| None))
    ));
    std::mem::drop((scope, handles));
}

lets_expect! {
    // Two native requests, so that a destructor panic leaves another
    // destructor to run. Without a panicking destructor the rule of these
    // leaves does not apply; the leaves of `request_retirement`,
    // `nested_scopes` and `runtime_close` in tests/managed_request.rs destroy
    // native requests without one. By default, the last handles drop.
    expect(observe(Child::Requests(cleanup, panicking, drop))) as two_native_requests_of_a_scope_destroyed_while_a_destructor_panics {
        let cleanup = Cleanup::LastHandlesDrop;
        let panicking = Panicking::One;
        let drop = Drop::Plainly;

        to destroys_both_and_resumes_the_destructor_panic {
            equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
        }

        when both_destructors_panic {
            let panicking = Panicking::Both;
            to destroys_both_and_resumes_one_destructor_panic {
                equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
            }
        }

        when a_panic_of_the_caller_unwinds {
            let drop = Drop::WhileUnwinding;
            to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
            }

            when both_destructors_panic {
                let panicking = Panicking::Both;
                to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                    equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
                }
            }
        }

        when a_collection_destroys_them {
            let cleanup = Cleanup::Collection;
            to destroys_both_and_resumes_the_destructor_panic {
                equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
            }

            when both_destructors_panic {
                let panicking = Panicking::Both;
                to destroys_both_and_resumes_one_destructor_panic {
                    equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
                }
            }

            when a_panic_of_the_caller_unwinds {
                let drop = Drop::WhileUnwinding;
                to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                    equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
                }

                when both_destructors_panic {
                    let panicking = Panicking::Both;
                    to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                        equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
                    }
                }
            }
        }

        when their_scope_closes {
            let cleanup = Cleanup::ScopeCloses;
            to destroys_both_and_resumes_the_destructor_panic {
                equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
            }

            when both_destructors_panic {
                let panicking = Panicking::Both;
                to destroys_both_and_resumes_one_destructor_panic {
                    equal(Ok(format!("escaped {BODY_PANIC}, 2 native requests destroyed")))
                }
            }

            when a_panic_of_the_caller_unwinds {
                let drop = Drop::WhileUnwinding;
                to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                    equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
                }

                when both_destructors_panic {
                    let panicking = Panicking::Both;
                    to destroys_both_and_lets_the_panic_of_the_caller_go_on {
                        equal(Ok(format!("escaped {CALLER_PANIC}, 2 native requests destroyed")))
                    }
                }
            }
        }
    }

    expect(observe(Child::Served(page, hook))) as a_page_whose_application_code_panics {
        let page = Page::Returns;
        let hook = Hook::Returns;

        to runs_the_hook_once_and_finishes {
            equal(Ok("finished with 200, 1 cleanup hook runs".to_owned()))
        }

        when the_hook_panics {
            let hook = Hook::Panics;
            to keeps_the_hook_panic_inside_the_adapter {
                equal(Ok("finished with 200, 1 cleanup hook runs".to_owned()))
            }
        }

        when the_page_panics {
            let page = Page::Panics;
            to answers_with_500_and_runs_the_hook_once {
                equal(Ok("finished with 500, 1 cleanup hook runs".to_owned()))
            }

            when the_hook_panics_as_well {
                let hook = Hook::Panics;
                to answers_with_500_and_runs_the_hook_once {
                    equal(Ok("finished with 500, 1 cleanup hook runs".to_owned()))
                }
            }
        }
    }

    expect(observe(Child::Dropped(step, drop))) as the_response_of_a_page_dropped_before_the_end_of_its_body {
        let step = Step::None;
        let drop = Drop::Plainly;

        to runs_the_hook_once {
            equal(Ok("finished, 1 cleanup hook runs".to_owned()))
        }

        when the_body_panics_when_it_is_dropped {
            let step = Step::Body;
            to keeps_the_panic_inside_the_adapter {
                equal(Ok("finished, 1 cleanup hook runs".to_owned()))
            }
        }

        when the_hook_panics {
            let step = Step::Hook;
            to keeps_the_panic_inside_the_adapter {
                equal(Ok("finished, 1 cleanup hook runs".to_owned()))
            }
        }

        when it_is_dropped_while_a_panic_of_the_caller_unwinds {
            let drop = Drop::WhileUnwinding;
            to lets_the_panic_of_the_caller_go_on {
                equal(Ok(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")))
            }

            when the_body_panics_when_it_is_dropped {
                let step = Step::Body;
                to lets_the_panic_of_the_caller_go_on {
                    equal(Ok(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")))
                }
            }

            when the_hook_panics {
                let step = Step::Hook;
                to lets_the_panic_of_the_caller_go_on {
                    equal(Ok(format!("escaped {CALLER_PANIC}, 1 cleanup hook runs")))
                }
            }
        }
    }
}
