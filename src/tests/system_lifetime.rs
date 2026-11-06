// ----- the blocking pools of the Systems of this test binary ---------------

use super::*;
use lets_expect::lets_expect;
use ntex::web::{self, App, HttpResponse};
use proc_macro2::{TokenStream, TokenTree};
use std::{
    cell::RefCell,
    path::{Component, Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

/// Who builds the System whose pool runs the work.
#[derive(Clone, Copy, Debug)]
enum BuiltBy {
    /// `support::runtime::run`.
    Run,
    /// `support::runtime::run_with` with ntex's default runtime.
    RunWithTheDefaultRuntime,
    /// `run_ntex` of the unit tests.
    RunNtex,
    /// `run_ntex_on` without a `RequestRuntime`.
    RunNtexWithoutARequestRuntime,
    /// `support::runtime::system` with a name, run with `block_on` on the
    /// thread of the leaf.
    Named,
    /// `ntex::web::test::server`, started inside `support::runtime::run`,
    /// whose handler hands the work over.
    TestServer,
    /// `support::runtime::run`, whose future unwinds in its first poll once
    /// the work ran.
    RunThatUnwindsInItsFirstPoll,
}

/// What a leaf observed of the worker of the pool that ran the work.
#[derive(Debug)]
struct PoolWorker {
    /// The work ran on a thread named as a worker of a blocking pool, other
    /// than the thread that handed it over.
    ran_on_a_pool_worker: bool,
    /// The thread that ran the work ended within [`ending_bound`] after the
    /// System returned.
    ended: bool,
}

/// How long a leaf waits for the end of the worker after the System
/// returned: three receive timeouts and a margin for a loaded machine. A
/// worker that waits for the default timeout of ntex, 60 s, or that never
/// ends, does not end within it.
fn ending_bound() -> Duration {
    support::runtime::POOL_WORKER_IDLE * 3 + Duration::from_secs(5)
}

/// The payload with which the future of
/// [`BuiltBy::RunThatUnwindsInItsFirstPoll`] unwinds, through
/// `std::panic::resume_unwind`, so that it prints nothing.
const FIRST_POLL_UNWIND: &str = "the future of the run unwinds in its first poll";

/// Sends on its channel when the thread that holds it in [`ENDING`] ends.
struct Ending(mpsc::Sender<()>);

impl Drop for Ending {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

thread_local! {
    /// The [`Ending`] of the work that ran on this thread.
    static ENDING: RefCell<Option<Ending>> = const { RefCell::new(None) };
}

/// The channels through which the work reports where it ran and the end of
/// its thread.
#[derive(Clone)]
struct Probe {
    ran: mpsc::Sender<bool>,
    ending: mpsc::Sender<()>,
}

impl Probe {
    /// The work: it reports whether it runs on a worker of a blocking pool
    /// other than `caller`, and keeps an [`Ending`] on its thread.
    fn work(self, caller: thread::ThreadId) -> impl FnOnce() + Send + 'static {
        move || {
            let here = thread::current();
            let on_a_pool_worker =
                here.id() != caller && here.name().is_some_and(|name| name.contains(":pool-wrk:"));
            ENDING.set(Some(Ending(self.ending)));
            let _ = self.ran.send(on_a_pool_worker);
        }
    }

    /// Hands the work to the blocking pool of the System of this thread and
    /// waits for it.
    async fn hand_over(self) {
        ntex::rt::spawn_blocking(self.work(thread::current().id()))
            .await
            .expect("the pool runs the work");
    }
}

/// Runs a System of `builder` whose pool runs the work, and observes the
/// worker that ran it.
fn a_pool_worker_of(builder: BuiltBy) -> PoolWorker {
    let (ran, ran_on) = mpsc::channel();
    let (ending, ended) = mpsc::channel();
    let probe = Probe { ran, ending };
    match builder {
        BuiltBy::Run => support::runtime::run(move || probe.hand_over()),
        BuiltBy::RunWithTheDefaultRuntime => {
            support::runtime::run_with(ntex::rt::DefaultRuntime, move || probe.hand_over())
        }
        BuiltBy::RunNtex => run_ntex(probe.hand_over()),
        BuiltBy::RunNtexWithoutARequestRuntime => {
            run_ntex_on(SystemRuns::WithoutARequestRuntime, probe.hand_over())
        }
        BuiltBy::Named => {
            support::runtime::system("owner", std::convert::identity, ntex::rt::DefaultRuntime)
                .block_on(probe.hand_over());
        }
        BuiltBy::TestServer => support::runtime::run(move || async move {
            let server = ntex::web::test::server(move || {
                let probe = probe.clone();
                async move {
                    App::new().route(
                        "/",
                        web::get().to(move || {
                            let probe = probe.clone();
                            async move {
                                probe.hand_over().await;
                                HttpResponse::Ok().finish()
                            }
                        }),
                    )
                }
            })
            .await;
            let response = server.get("/").send().await.expect("the server answers");
            assert_eq!(response.status(), ntex::http::StatusCode::OK);
        }),
        BuiltBy::RunThatUnwindsInItsFirstPoll => {
            let outcome = support::runtime::caught(
                move || {
                    let (): () = support::runtime::run(move || async move {
                        let (done, finished) = mpsc::channel();
                        let work = probe.work(thread::current().id());
                        let _pending = ntex::rt::spawn_blocking(move || {
                            work();
                            let _ = done.send(());
                        });
                        finished
                            .recv_timeout(super::step_deadline())
                            .expect("the pool runs the work");
                        std::panic::resume_unwind(Box::new(FIRST_POLL_UNWIND));
                    });
                    Some(())
                },
                Some(FIRST_POLL_UNWIND),
            );
            assert!(outcome.is_none(), "the run unwinds in its first poll");
        }
    }
    PoolWorker {
        ran_on_a_pool_worker: ran_on.try_recv() == Ok(true),
        ended: ended.recv_timeout(ending_bound()).is_ok(),
    }
}

lets_expect! {
    expect(a_pool_worker_of(builder)) as the_worker_of_the_blocking_pool_that_ran_work_of_a_system {
        when the_system_is_built_by_run {
            let builder = BuiltBy::Run;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_system_is_built_by_run_with_the_default_runtime {
            let builder = BuiltBy::RunWithTheDefaultRuntime;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_system_is_built_by_run_ntex {
            let builder = BuiltBy::RunNtex;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_system_is_built_by_run_ntex_without_a_request_runtime {
            let builder = BuiltBy::RunNtexWithoutARequestRuntime;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_system_is_built_with_a_name {
            let builder = BuiltBy::Named;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_system_is_the_one_of_a_test_server {
            let builder = BuiltBy::TestServer;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
        when the_future_of_the_run_unwinds_in_its_first_poll {
            let builder = BuiltBy::RunThatUnwindsInItsFirstPoll;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
    }
}

// ----- where the sources of this test binary build a System ----------------

/// The functions of ntex-rt that build a System.
const BUILDERS: [&str; 3] = ["new", "build", "with_config"];

/// The file whose builders of a System are the one point of this binary.
const THE_POINT: &str = "tests/support/runtime.rs";

/// The files of the area whose Systems are left out: their specifications
/// build their own Systems.
const LEFT_OUT: [&str; 1] = ["src/request/scope_specs.rs"];

/// What the walk of the sources of this binary found.
#[derive(Default)]
struct Walk {
    /// Each call of a builder of a System outside [`THE_POINT`] and
    /// [`LEFT_OUT`], as `<file>:<line> System::<builder>`.
    builders: Vec<String>,
    /// Each token shape outside the area of this rule, as
    /// `<file>:<line> <shape>`.
    outside: Vec<String>,
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The `.rs` files under `directory`, relative to the package root, in
/// sorted order.
fn sources_under(directory: &str) -> Vec<String> {
    fn collect(directory: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("a source directory is readable") {
            let path = entry.expect("a source directory lists its entries").path();
            if path.is_dir() {
                collect(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    collect(&root().join(directory), &mut found);
    let mut sources: Vec<String> = found
        .iter()
        .map(|path| {
            path.strip_prefix(root())
                .expect("a source lies under the package root")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    sources.sort();
    sources
}

/// Whether `file`, relative to the package root, lies in the area of this
/// rule: under src/ or tests/support/.
fn in_the_area(file: &Path) -> bool {
    file.starts_with("src") || file.starts_with("tests/support")
}

/// The module file that `#[path = value]` in `file` names, relative to the
/// package root, with `.` and `..` resolved; `None` when it leaves the
/// package root.
fn named_module(file: &str, value: &str) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    let directory = Path::new(file).parent().unwrap_or(Path::new(""));
    for component in directory.join(value).components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir if resolved.pop() => {}
            _ => return None,
        }
    }
    Some(resolved)
}

impl Walk {
    /// Reads `tokens`, the contents of a group at `line` of `file`, as a
    /// `path` attribute, `path = "<module file>"`.
    fn attribute(&mut self, file: &str, line: usize, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let [
            TokenTree::Ident(name),
            TokenTree::Punct(equals),
            TokenTree::Literal(value),
        ] = trees.as_slice()
        else {
            return;
        };
        if name != "path" || equals.as_char() != '=' {
            return;
        }
        let value = value.to_string();
        let named = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .and_then(|value| named_module(file, value));
        if !named.as_deref().is_some_and(in_the_area) {
            self.outside
                .push(format!("{file}:{line} a module at {value}"));
        }
    }

    /// Walks `tokens` of `file`.
    fn tokens(&mut self, file: &str, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, tree) in trees.iter().enumerate() {
            let line = tree.span().start().line;
            let ident_at = |offset: usize| match trees.get(at + offset) {
                Some(TokenTree::Ident(ident)) => Some(ident.to_string()),
                _ => None,
            };
            let punct_at = |offset: usize| match trees.get(at + offset) {
                Some(TokenTree::Punct(punct)) => Some(punct.as_char()),
                _ => None,
            };
            let path_separator_at =
                |offset: usize| punct_at(offset) == Some(':') && punct_at(offset + 1) == Some(':');
            match tree {
                TokenTree::Group(group) => {
                    self.attribute(file, line, group.stream());
                    self.tokens(file, group.stream());
                }
                TokenTree::Ident(ident) => {
                    let name = ident.to_string();
                    let builder = (name == "System" && path_separator_at(1))
                        .then(|| ident_at(3))
                        .flatten()
                        .filter(|method| BUILDERS.contains(&method.as_str()));
                    let outside_the_point = file != THE_POINT && !LEFT_OUT.contains(&file);
                    if let Some(builder) = builder.filter(|_| outside_the_point) {
                        self.builders
                            .push(format!("{file}:{line} System::{builder}"));
                    }
                    if name == "System" && ident_at(1).as_deref() == Some("as") {
                        self.outside.push(format!("{file}:{line} System renamed"));
                    }
                    if name == "ntex"
                        && path_separator_at(1)
                        && matches!(ident_at(3).as_deref(), Some("main" | "test"))
                    {
                        self.outside
                            .push(format!("{file}:{line} an attribute macro of ntex"));
                    }
                    if name.starts_with("rt_main") || name.starts_with("rt_test") {
                        self.outside
                            .push(format!("{file}:{line} a macro of ntex-macros"));
                    }
                    if name == "include" && punct_at(1) == Some('!') {
                        self.outside.push(format!("{file}:{line} include!"));
                    }
                }
                TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

/// Walks each `.rs` file under src/ and tests/support/.
///
/// The area of this rule: the calls of a builder of a System written as a
/// path whose segment before the builder is `System`, as tokens, so that
/// the bodies of macro calls are read too. Outside it, and reported in
/// [`Walk::outside`] so that the rule is revisited: `System` renamed in a
/// `use`, an attribute macro `ntex::main` or `ntex::test` or a macro of
/// ntex-macros whose name begins with `rt_main` or `rt_test`, which in
/// ntex-macros 3.5.0 build a System of their own, an `include!` call, and a
/// `#[path]` attribute whose module file lies outside src/ and
/// tests/support/.
fn walk_the_sources() -> Walk {
    let mut walk = Walk::default();
    for file in sources_under("src")
        .into_iter()
        .chain(sources_under("tests/support"))
    {
        let text = std::fs::read_to_string(root().join(&file)).expect("a source is UTF-8");
        let tokens: TokenStream = text
            .parse()
            .unwrap_or_else(|error| panic!("{file} is not a token stream: {error}"));
        walk.tokens(&file, tokens);
    }
    walk
}

lets_expect! {
    expect(walk_the_sources().builders) as the_builders_of_a_system_in_the_sources_of_this_binary {
        to stand_only_in_the_point_and_the_files_left_out { equal(Vec::<String>::new()) }
    }
    expect(walk_the_sources().outside) as the_token_shapes_of_the_sources_of_this_binary {
        to lie_in_the_area_of_the_rule { equal(Vec::<String>::new()) }
    }
}
