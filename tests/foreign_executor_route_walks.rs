//! A resource that a task of an executor other than the one of the adapter
//! creates while a route walk of `generate_route_list` runs on another
//! thread, and without a walk.
//!
//! The executor of `any_spawner` is installed once per process, and the flag
//! with which a walk suppresses the loading of resources is one per process,
//! so each case runs in a fresh child process: the parent re-executes this
//! binary with the role [`process_role`] and the case, and the child installs
//! [`ThreadPerTask`], plays the case and prints the polls of the loader of
//! the resource.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_router::{
    components::{Route, Router, Routes},
    path,
};
use lets_expect::*;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use support::gate::{Pass, gate};
use support::runtime::{DEADLINE_VARIABLE, limits_from};

/// An executor of this specification that polls each task on a thread of
/// its own, where the adapter runs no application code.
struct ThreadPerTask;

impl any_spawner::CustomExecutor for ThreadPerTask {
    fn spawn(&self, task: any_spawner::PinnedFuture<()>) {
        thread::spawn(move || futures::executor::block_on(task));
    }
    fn spawn_local(&self, _: any_spawner::PinnedLocalFuture<()>) {
        unreachable!("the cases of this specification spawn no local task")
    }
    fn poll_local(&self) {}
}

/// The step deadline of the suite.
fn step() -> Duration {
    Duration::from_millis(limits_from(std::env::var_os(DEADLINE_VARIABLE).as_deref()).step_ms)
}

/// Waits for the event that `events` carries, or fails the child after the
/// step deadline.
fn next<T>(events: &mpsc::Receiver<T>, step_name: &str) -> T {
    events
        .recv_timeout(step())
        .unwrap_or_else(|_| panic!("{step_name}: no progress within {:?}", step()))
}

/// An application whose first call stops at `pass` until the specification
/// opens its gate.
fn stopping_app(pass: Pass) -> impl Fn() -> AnyView + Clone + Send + 'static {
    let pass = Arc::new(Mutex::new(Some(pass)));
    move || {
        let held = pass.lock().unwrap().take();
        if let Some(pass) = held {
            pass.through_blocking();
        }
        view! {
            <Router>
                <Routes fallback=|| ()>
                    <Route path=path!("/walked") view=|| view! { <p>"walked"</p> }/>
                </Routes>
            </Router>
        }
        .into_any()
    }
}

/// Spawns, through `any_spawner`, a task that creates under an Owner of its
/// own a resource whose loader counts the polls of its future in `polls`,
/// and hands the resource and its Owner back once it created them.
fn a_task_creating_a_resource(polls: Arc<AtomicUsize>) -> (Owner, ArcResource<String>) {
    let (created, creation) = mpsc::channel();
    any_spawner::Executor::spawn(async move {
        let owner = Owner::new();
        let resource = owner.with(|| {
            ArcResource::new(
                || (),
                move |_| {
                    let polls = polls.clone();
                    async move {
                        polls.fetch_add(1, Ordering::SeqCst);
                        String::from("loaded")
                    }
                },
            )
        });
        let _ = created.send((owner, resource));
    });
    next(&creation, "the task creates its resource")
}

/// Whether a route walk runs on another thread as the task creates its
/// resource.
#[derive(Clone, Copy, Debug)]
enum Walk {
    /// A walk stands in its app, from before the task is spawned until
    /// after the task created its resource; the polls are read after the
    /// walk returned.
    InItsApp,
    /// No walk runs in the process.
    None,
}

/// In the child: installs [`ThreadPerTask`] and prints the polls of the
/// loader of the resource that a task creates beside `walk`.
fn scenario(case: &str) {
    let walk = match case {
        "InItsApp" => Walk::InItsApp,
        "None" => Walk::None,
        _ => panic!("this spec has no case named {case}"),
    };
    any_spawner::Executor::init_custom_executor(ThreadPerTask)
        .expect("the child installs the executor of this specification first");
    let polls = Arc::new(AtomicUsize::new(0));
    let kept = match walk {
        Walk::None => a_task_creating_a_resource(polls.clone()),
        Walk::InItsApp => {
            let (mut gate, pass) = gate();
            let (returned, walk_return) = mpsc::channel();
            thread::spawn(move || {
                let _ = adapter::generate_route_list(stopping_app(pass));
                let _ = returned.send(());
            });
            gate.reached_blocking("the walk reaches its app");
            let kept = a_task_creating_a_resource(polls.clone());
            gate.open();
            next(&walk_return, "the walk returns");
            kept
        }
    };
    process::observed(polls.load(Ordering::SeqCst));
    drop(kept);
}

/// The role of a child process.
#[test]
fn process_role() {
    process::play(scenario);
}

/// The polls that the child printed for `walk`, or how the child failed.
fn polls_beside(walk: Walk) -> Result<String, String> {
    let report = process::fresh("process_role", &format!("{walk:?}"));
    if report.success {
        Ok(report.observation)
    } else {
        Err(format!(
            "the child failed; its stderr: {:?}",
            report.stderr_lines
        ))
    }
}

lets_expect! {
    expect(polls_beside(walk)) as the_loader_of_a_resource_that_a_task_of_another_executor_creates {
        let walk = Walk::None;

        to runs_once {
            equal(Ok(String::from("1")))
        }
        when a_route_walk_on_another_thread_stands_in_its_app {
            let walk = Walk::InItsApp;
            to does_not_run {
                equal(Ok(String::from("0")))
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
    pub struct Report {
        /// The value of the `OBSERVED` line that the child printed; empty when
        /// it printed none.
        pub observation: String,
        /// The lines that the child wrote to stderr.
        pub stderr_lines: Vec<String>,
        /// Whether the child exited with status 0.
        pub success: bool,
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
        let status = child.wait().expect("wait for the child process");
        let stdout = stdout.join().expect("read the stdout of the child");
        let stderr = stderr.join().expect("read the stderr of the child");
        Report {
            observation: stdout
                .lines()
                .find_map(|line| line.strip_prefix(OBSERVED))
                .unwrap_or_default()
                .to_owned(),
            stderr_lines: stderr.lines().map(str::to_owned).collect(),
            success: status.success(),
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
