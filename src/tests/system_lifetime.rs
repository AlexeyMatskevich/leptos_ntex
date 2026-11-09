// ----- the blocking pools of the Systems of this test binary ---------------

use super::*;
use lets_expect::lets_expect;
use ntex::web::{self, App, HttpResponse};
use std::{cell::RefCell, sync::mpsc, thread, time::Duration};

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
