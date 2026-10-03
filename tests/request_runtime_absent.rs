//! Handlers built on a System without `RequestRuntime` answer 500, not panic,
//! and static generation on such a System publishes nothing unless a
//! `RequestScope` is open on its thread.

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexRouteListing, file_and_error_handler, register_leptos_routes};
use leptos_router::{
    Method, SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::{StaticParamsMap, StaticRoute},
};
use lets_expect::*;
use ntex::{
    http::StatusCode,
    web::{App, test},
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy)]
enum Handler {
    Rendered,
    FileFallback,
    ServerFunction,
}

fn without_scope(handler: Handler) -> (StatusCode, StatusCode) {
    ntex::rt::System::new("plain", ntex::rt::DefaultRuntime).block_on(async move {
        let root = std::env::temp_dir().join(format!(
            "leptos_ntex_no_scope_{}_{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("main")
        ));
        let _ = std::fs::create_dir_all(&root);
        let options = LeptosOptions::builder()
            .output_name("no_scope")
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
                .state(options)
                .configure(|cfg| register_leptos_routes(cfg, routes, || view! { <p>"page"</p> }))
                .route(
                    "/api/{tail}*",
                    leptos_ntex_unofficial::handle_server_fns::<ntex::web::DefaultError>(),
                )
                .route(
                    "/{tail}*",
                    file_and_error_handler(|_: LeptosOptions| view! { <p>"missing"</p> }),
                ),
        )
        .await;
        let uri = match handler {
            Handler::Rendered => "/",
            Handler::FileFallback => "/missing.txt",
            Handler::ServerFunction => "/api/unknown",
        };
        let first = test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let first_status = first.status();
        let _ = test::read_body(first).await;
        // The worker survives: the next request is answered the same way.
        let second = test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let second_status = second.status();
        let _ = test::read_body(second).await;
        let _ = std::fs::remove_dir_all(&root);
        (first_status, second_status)
    })
}

lets_expect! {
    expect(without_scope(handler)) as a_handler_without_a_request_scope {
        let handler = Handler::Rendered;
        to answers_every_request_with_500 { equal((StatusCode::INTERNAL_SERVER_ERROR, StatusCode::INTERNAL_SERVER_ERROR)) }
        when the_file_fallback_renders_the_shell {
            let handler = Handler::FileFallback;
            to answers_every_request_with_500 { equal((StatusCode::INTERNAL_SERVER_ERROR, StatusCode::INTERNAL_SERVER_ERROR)) }
        }
        when a_server_function_is_dispatched {
            let handler = Handler::ServerFunction;
            to answers_the_lookup_before_needing_a_scope { equal((StatusCode::BAD_REQUEST, StatusCode::BAD_REQUEST)) }
        }
    }
}

const CHILD_SCOPE: &str = "LEPTOS_NTEX_PREBUILD_SCOPE";
const CHILD_ROUTES: &str = "LEPTOS_NTEX_PREBUILD_ROUTES";
const CHILD_CALLER: &str = "LEPTOS_NTEX_PREBUILD_CALLER";
const REFUSED: &str = "refused: ";
const ENTRIES: &str = "entries: ";
const PAGES: &str = "pages: ";
/// Opening words of the report about a missing request scope.
const MISSING_SCOPE: &str = "leptos_ntex cannot serve requests";

/// The request scope open on the thread that runs the generation.
#[derive(Clone, Copy, Debug)]
enum Scope {
    /// Nothing opens one.
    Absent,
    /// A `RequestScope` opened by hand inside the System, before generation.
    OpenedByHand,
}

/// The static routes of the application being prebuilt.
#[derive(Clone, Copy, Debug)]
enum StaticRoutes {
    /// `/one` and `/two`.
    TwoPages,
    /// The root page alone.
    RootPage,
    /// `/item/:id`, prerendered for the ids `a`, `b` and `c`.
    ParameterizedPage,
}

/// The generator method the pre-build calls.
#[derive(Clone, Copy, Debug)]
enum Caller {
    TryGenerate,
    /// The deprecated method, which returns nothing.
    Generate,
}

#[derive(Debug, PartialEq)]
struct Prebuild {
    /// Paths listed by the error of `try_generate`, sorted; `None` when it
    /// returned `Ok` or when `generate` was called.
    refused: Option<Vec<String>>,
    /// Entries under the site root after generation, at any depth.
    entries: usize,
    /// HTML pages under the site root after generation; see [`pages`].
    pages: Vec<String>,
    /// Report lines on stderr, each cut after the report's opening words.
    report: Vec<String>,
}

/// Runs one static generation on a System built without `RequestRuntime`.
///
/// The report about a missing scope is made at most once per process, so the
/// generation runs in a fresh child process: the subject re-executes this
/// binary for the selected leaf, the child generates and prints its outcome on
/// stdout, and the parent reads the child's stderr.
fn prebuild(scope: Scope, routes: StaticRoutes, caller: Caller) -> Prebuild {
    if std::env::var_os(CHILD_ROUTES).is_some() {
        prebuild_child();
    }
    let leaf = std::thread::current()
        .name()
        .expect("libtest names the selected leaf")
        .to_owned();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
        .env(CHILD_SCOPE, format!("{scope:?}"))
        .env(CHILD_ROUTES, format!("{routes:?}"))
        .env(CHILD_CALLER, format!("{caller:?}"))
        .stdin(Stdio::null())
        .output()
        .expect("run the prebuild process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let field = |prefix: &str| {
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("the prebuild process did not finish; its stderr:\n{stderr}"))
            .to_owned()
    };
    Prebuild {
        refused: serde_json::from_str(&field(REFUSED)).expect("refused paths are JSON"),
        entries: field(ENTRIES).parse().unwrap(),
        pages: serde_json::from_str(&field(PAGES)).expect("pages are JSON"),
        report: stderr
            .lines()
            .filter_map(|line| {
                line.find(MISSING_SCOPE)
                    .map(|at| line[..at + MISSING_SCOPE.len()].to_owned())
            })
            .collect(),
    }
}

fn two_pages() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/one") ssr=SsrMode::Static(StaticRoute::new()) view=|| "one"/>
                <Route path=path!("/two") ssr=SsrMode::Static(StaticRoute::new()) view=|| "two"/>
            </Routes>
        </Router>
    }
}

fn root_page() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/") ssr=SsrMode::Static(StaticRoute::new()) view=|| "root"/>
            </Routes>
        </Router>
    }
}

fn parameterized_page() -> impl IntoView {
    let ids = StaticRoute::new().prerender_params(|| async {
        let mut params = StaticParamsMap::new();
        params.insert("id", vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
        params
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <Route path=path!("/item/:id") ssr=SsrMode::Static(ids) view=|| "item"/>
            </Routes>
        </Router>
    }
}

/// A site root created by this run, so that it is empty before generation.
fn fresh_site_root() -> PathBuf {
    for attempt in 0usize.. {
        let root = std::env::temp_dir().join(format!(
            "leptos_ntex_prebuild_{}_{attempt}",
            std::process::id()
        ));
        match std::fs::create_dir(&root) {
            Ok(()) => return root,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("create the site root: {error}"),
        }
    }
    unreachable!("the attempts are unbounded")
}

fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .expect("the site root exists")
        .map(|entry| {
            let path = entry.unwrap().path();
            1 + if path.is_dir() { entries(&path) } else { 0 }
        })
        .sum()
}

/// Paths of the pages under `dir`, relative to it with `/` between segments,
/// sorted.
///
/// Written for a site root that holds `.html` pages, directories of them, and
/// entries whose name starts with a dot. Those entries are skipped: the adapter
/// keeps response metadata, named after its page, in such a directory, and no
/// route of this spec has a segment that starts with a dot. Any other entry
/// fails the spec, so that this rule is revisited.
fn pages(dir: &Path) -> Vec<String> {
    fn collect(dir: &Path, prefix: &str, pages: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).expect("the site root exists") {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().expect("UTF-8 entry names");
            if name.starts_with('.') {
                continue;
            }
            let path = format!("{prefix}{name}");
            if entry.file_type().unwrap().is_dir() {
                collect(&entry.path(), &format!("{path}/"), pages);
            } else {
                assert!(
                    name.ends_with(".html"),
                    "pages() is written for `.html` pages and dot-prefixed entries; \
                     revisit it for {path}"
                );
                pages.push(path);
            }
        }
    }
    let mut found = Vec::new();
    collect(dir, "", &mut found);
    found.sort();
    found
}

fn prebuild_child() -> ! {
    // A technical deadline for a broken child, not a synchronization point.
    let (finished, finished_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            finished_rx.recv_timeout(std::time::Duration::from_secs(60))
        {
            std::process::exit(2);
        }
    });
    let scope = std::env::var(CHILD_SCOPE).unwrap();
    let routes = std::env::var(CHILD_ROUTES).unwrap();
    let caller = std::env::var(CHILD_CALLER).unwrap();
    let (refused, entries, pages) = ntex::rt::System::new("plain", ntex::rt::DefaultRuntime)
        .block_on(async move {
            let _scope = match scope.as_str() {
                "Absent" => None,
                "OpenedByHand" => Some(leptos_ntex_unofficial::RequestScope::new()),
                other => panic!("this spec has no scope named {other}"),
            };
            let root = fresh_site_root();
            let options = LeptosOptions::builder()
                .output_name("prebuild")
                .site_root(root.to_string_lossy().into_owned())
                .build();
            let generator = match routes.as_str() {
                "TwoPages" => leptos_ntex_unofficial::generate_route_list_with_ssg(two_pages).1,
                "RootPage" => leptos_ntex_unofficial::generate_route_list_with_ssg(root_page).1,
                "ParameterizedPage" => {
                    leptos_ntex_unofficial::generate_route_list_with_ssg(parameterized_page).1
                }
                other => panic!("this spec has no static routes named {other}"),
            };
            let refused = match caller.as_str() {
                "TryGenerate" => generator.try_generate(&options).await.err().map(|error| {
                    let mut paths: Vec<String> = error
                        .failures()
                        .iter()
                        .map(|(path, _)| path.clone())
                        .collect();
                    paths.sort();
                    paths
                }),
                "Generate" => {
                    #[allow(deprecated)]
                    generator.generate(&options).await;
                    None
                }
                other => panic!("this spec has no caller named {other}"),
            };
            let outcome = (refused, entries(&root), pages(&root));
            let _ = std::fs::remove_dir_all(&root);
            outcome
        });
    let mut stdout = std::io::stdout().lock();
    // libtest has already written this leaf's name without a line break.
    let _ = writeln!(stdout);
    let _ = writeln!(
        stdout,
        "{REFUSED}{}",
        serde_json::to_string(&refused).unwrap()
    );
    let _ = writeln!(stdout, "{ENTRIES}{entries}");
    let _ = writeln!(stdout, "{PAGES}{}", serde_json::to_string(&pages).unwrap());
    let _ = stdout.flush();
    let _ = finished.send(());
    std::process::exit(0)
}

lets_expect! {
    expect(prebuild(scope, routes, caller)) as static_generation_without_request_runtime {
        let routes = StaticRoutes::TwoPages;
        let caller = Caller::TryGenerate;

        when no_request_scope_is_open {
            let scope = Scope::Absent;

            to refuses_every_path {
                have(refused) equal(Some(vec!["/one".to_owned(), "/two".to_owned()]))
            }
            to publishes_nothing { have(entries) equal(0) }
            to names_the_missing_scope_on_one_stderr_line {
                have(report) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
            }

            when the_application_has_only_a_root_page {
                let routes = StaticRoutes::RootPage;
                to refuses_every_path { have(refused) equal(Some(vec![String::new()])) }
                to publishes_nothing { have(entries) equal(0) }
                to names_the_missing_scope_on_one_stderr_line {
                    have(report) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
                }
            }

            when a_page_is_prerendered_for_several_parameters {
                let routes = StaticRoutes::ParameterizedPage;
                to refuses_every_path {
                    have(refused) equal(Some(vec![
                        "/item/a".to_owned(),
                        "/item/b".to_owned(),
                        "/item/c".to_owned(),
                    ]))
                }
                to publishes_nothing { have(entries) equal(0) }
                to names_the_missing_scope_on_one_stderr_line {
                    have(report) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
                }
            }

            // `generate` runs `try_generate`; the route sets above are not repeated.
            when the_deprecated_generate_is_called {
                let caller = Caller::Generate;
                to publishes_nothing { have(entries) equal(0) }
                to names_the_missing_scope_on_one_stderr_line {
                    have(report) equal(vec!["error: leptos_ntex cannot serve requests".to_owned()])
                }
            }
        }

        when a_request_scope_is_opened_by_hand {
            let scope = Scope::OpenedByHand;

            to refuses_no_path { have(refused) equal(None) }
            to publishes_every_page {
                have(pages) equal(vec!["one.html".to_owned(), "two.html".to_owned()])
            }
            to reports_no_missing_scope { have(report) equal(Vec::<String>::new()) }

            when the_application_has_only_a_root_page {
                let routes = StaticRoutes::RootPage;
                to refuses_no_path { have(refused) equal(None) }
                to publishes_every_page { have(pages) equal(vec!["index.html".to_owned()]) }
            }

            when a_page_is_prerendered_for_several_parameters {
                let routes = StaticRoutes::ParameterizedPage;
                to refuses_no_path { have(refused) equal(None) }
                to publishes_every_page {
                    have(pages) equal(vec![
                        "item/a.html".to_owned(),
                        "item/b.html".to_owned(),
                        "item/c.html".to_owned(),
                    ])
                }
            }

            when the_deprecated_generate_is_called {
                let caller = Caller::Generate;
                to publishes_every_page {
                    have(pages) equal(vec!["one.html".to_owned(), "two.html".to_owned()])
                }
                to reports_no_missing_scope { have(report) equal(Vec::<String>::new()) }
            }
        }
    }
}
