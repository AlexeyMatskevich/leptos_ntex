// ----- the blocking pools and the latency samplers of the Systems of this test binary

use super::*;
use lets_expect::lets_expect;
use ntex::web::{self, App, HttpResponse};
use std::{cell::RefCell, future::Future, sync::mpsc, thread, time::Duration};

/// Who builds a System of the unit tests.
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
    /// thread that calls it.
    Named,
}

impl BuiltBy {
    /// Whether the System runs on the thread that calls the builder.
    fn runs_on_the_calling_thread(self) -> bool {
        matches!(
            self,
            Self::RunNtex | Self::RunNtexWithoutARequestRuntime | Self::Named
        )
    }
}

/// Runs the future that `make` creates on a new System of `builder`, and
/// returns its output.
fn on_a_system_of<T, F>(builder: BuiltBy, make: impl FnOnce() -> F + Send + 'static) -> T
where
    F: Future<Output = T> + 'static,
    T: Send + 'static,
{
    match builder {
        BuiltBy::Run => support::runtime::run(make),
        BuiltBy::RunWithTheDefaultRuntime => {
            support::runtime::run_with(ntex::rt::DefaultRuntime, make)
        }
        BuiltBy::RunNtex => run_ntex(make()),
        BuiltBy::RunNtexWithoutARequestRuntime => {
            run_ntex_on(SystemRuns::WithoutARequestRuntime, make())
        }
        BuiltBy::Named => {
            support::runtime::system("owner", std::convert::identity, ntex::rt::DefaultRuntime)
                .block_on(make())
        }
    }
}

/// How the run of the System ends once its pool ran the work.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// Its future returns.
    Returns,
    /// Its future unwinds in its first poll.
    UnwindsInItsFirstPoll,
    /// Its future unwinds in a later poll.
    UnwindsAfterItsFirstPoll,
}

/// The blocking pool that runs the work.
#[derive(Clone, Copy, Debug)]
enum Pool {
    /// The pool of a System of the [`BuiltBy`], whose run ends as the
    /// [`Ending`] says.
    OfASystem(BuiltBy, Ending),
    /// The pool of the System of an `ntex::web::test::server`, started
    /// inside `support::runtime::run`, whose handler hands the work over.
    OfATestServer,
}

/// What a leaf observed of the worker of the pool that ran the work.
#[derive(Debug)]
struct PoolWorker {
    /// The work ran on a thread named as a worker of a blocking pool, other
    /// than the thread that handed it over.
    ran_on_a_pool_worker: bool,
    /// The thread that ran the work ended within [`ending_bound`] after the
    /// run of the System ended.
    ended: bool,
}

/// How long a leaf waits for the end of the worker after the run of the
/// System ended. A worker ends when its System is dropped; a worker that
/// ends only when its wait for work times out, after the default 60 s of
/// ntex, does not end within it.
fn ending_bound() -> Duration {
    Duration::from_secs(5)
}

/// The payload with which the future of a run unwinds, through
/// `std::panic::resume_unwind`, so that it prints nothing.
const UNWIND: &str = "the future of the run unwinds";

/// Sends on its channel when the thread that holds it in [`END_OF_THREAD`]
/// ends.
struct EndOfThread(mpsc::Sender<()>);

impl Drop for EndOfThread {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

thread_local! {
    /// The [`EndOfThread`] of the work that ran on this thread.
    static END_OF_THREAD: RefCell<Option<EndOfThread>> = const { RefCell::new(None) };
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
    /// other than `caller`, and keeps an [`EndOfThread`] on its thread.
    fn work(self, caller: thread::ThreadId) -> impl FnOnce() + Send + 'static {
        move || {
            let here = thread::current();
            let on_a_pool_worker =
                here.id() != caller && here.name().is_some_and(|name| name.contains(":pool-wrk:"));
            END_OF_THREAD.set(Some(EndOfThread(self.ending)));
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

    /// The future of a run that hands the work to its pool and ends as
    /// `ending` says.
    async fn run_ending(self, ending: Ending) {
        match ending {
            Ending::Returns => self.hand_over().await,
            Ending::UnwindsInItsFirstPoll => {
                let (done, finished) = mpsc::channel();
                let work = self.work(thread::current().id());
                let _pending = ntex::rt::spawn_blocking(move || {
                    work();
                    let _ = done.send(());
                });
                finished
                    .recv_timeout(super::step_deadline())
                    .expect("the pool runs the work");
                std::panic::resume_unwind(Box::new(UNWIND));
            }
            Ending::UnwindsAfterItsFirstPoll => {
                self.hand_over().await;
                support::runtime::settle().await;
                std::panic::resume_unwind(Box::new(UNWIND));
            }
        }
    }
}

/// Runs a System on `pool` that runs the work, and observes the worker that
/// ran it once the run of the System ended, and for a System that unwinds
/// on the thread that calls its builder, once that thread, started for it,
/// ended.
fn a_pool_worker_of(pool: Pool) -> PoolWorker {
    let (ran, ran_on) = mpsc::channel();
    let (ending, ended) = mpsc::channel();
    let probe = Probe { ran, ending };
    match pool {
        Pool::OfASystem(builder, Ending::Returns) => {
            on_a_system_of(builder, move || probe.run_ending(Ending::Returns));
        }
        Pool::OfASystem(builder, ending) => {
            let run = move || {
                let (): () = on_a_system_of(builder, move || probe.run_ending(ending));
            };
            let outcome = if builder.runs_on_the_calling_thread() {
                support::runtime::returned(thread::spawn(run).join(), Some(UNWIND))
            } else {
                support::runtime::caught(
                    move || {
                        run();
                        Some(())
                    },
                    Some(UNWIND),
                )
            };
            assert!(outcome.is_none(), "the run unwinds");
        }
        Pool::OfATestServer => support::runtime::run(move || async move {
            let server = ntex::web::test::server(move |_: &()| {
                let probe = probe.clone();
                async move {
                    App::new().route(
                        "/",
                        web::get().to(move || {
                            let probe = probe.clone();
                            async move {
                                probe.hand_over().await;
                                HttpResponse::Ok().build()
                            }
                        }),
                    )
                }
            });
            let response = server.get("/").send().await.expect("the server answers");
            assert_eq!(response.status(), ntex::http::StatusCode::OK);
        }),
    }
    PoolWorker {
        ran_on_a_pool_worker: ran_on.try_recv() == Ok(true),
        ended: ended.recv_timeout(ending_bound()).is_ok(),
    }
}

/// The arbiter on which a leaf looks for the latency sampler of ntex.
#[derive(Clone, Copy, Debug)]
enum Sampled {
    /// The arbiter of the thread of a System of the [`BuiltBy`].
    TheThreadOfASystem(BuiltBy),
    /// An arbiter that a System of `support::runtime::run` starts.
    AnArbiterOfASystem,
    /// The arbiter of a worker of an `ntex::web::test::server`, started
    /// inside `support::runtime::run`.
    AWorkerOfATestServer,
}

/// Whether the arbiter that `sampled` names samples its latency.
fn samples_latency(sampled: Sampled) -> bool {
    match sampled {
        Sampled::TheThreadOfASystem(builder) => on_a_system_of(builder, || async {
            support::runtime::settle().await;
            ntex::rt::Arbiter::current().latency().is_some()
        }),
        Sampled::AnArbiterOfASystem => support::runtime::run(|| async {
            let mut arbiter = ntex::rt::Arbiter::new();
            let sampling = arbiter.latency().is_some();
            arbiter.stop();
            arbiter.join().expect("the arbiter stops");
            sampling
        }),
        Sampled::AWorkerOfATestServer => support::runtime::run(|| async {
            let (sampling, seen) = mpsc::channel();
            let server = ntex::web::test::server(move |_: &()| {
                let sampling = sampling.clone();
                async move {
                    App::new().route(
                        "/",
                        web::get().to(move || {
                            let _ = sampling.send(ntex::rt::Arbiter::current().latency().is_some());
                            async { HttpResponse::Ok().build() }
                        }),
                    )
                }
            });
            let response = server.get("/").send().await.expect("the server answers");
            assert_eq!(response.status(), ntex::http::StatusCode::OK);
            seen.try_recv().expect("the handler ran")
        }),
    }
}

lets_expect! {
    expect(a_pool_worker_of(pool)) as the_worker_of_the_blocking_pool_that_ran_work_of_a_system {
        let pool = Pool::OfASystem(builder, ending);
        when the_system_is_built_by_run {
            let builder = BuiltBy::Run;
            let ending = Ending::Returns;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            when the_future_of_the_run_unwinds_in_its_first_poll {
                let ending = Ending::UnwindsInItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
            when the_future_of_the_run_unwinds_after_its_first_poll {
                let ending = Ending::UnwindsAfterItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
        }
        when the_system_is_built_by_run_with_the_default_runtime {
            let builder = BuiltBy::RunWithTheDefaultRuntime;
            let ending = Ending::Returns;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            when the_future_of_the_run_unwinds_in_its_first_poll {
                let ending = Ending::UnwindsInItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
            when the_future_of_the_run_unwinds_after_its_first_poll {
                let ending = Ending::UnwindsAfterItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
        }
        when the_system_is_built_by_run_ntex {
            let builder = BuiltBy::RunNtex;
            let ending = Ending::Returns;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            when the_future_of_the_run_unwinds_in_its_first_poll {
                let ending = Ending::UnwindsInItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
            when the_future_of_the_run_unwinds_after_its_first_poll {
                let ending = Ending::UnwindsAfterItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
        }
        when the_system_is_built_by_run_ntex_without_a_request_runtime {
            let builder = BuiltBy::RunNtexWithoutARequestRuntime;
            let ending = Ending::Returns;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            when the_future_of_the_run_unwinds_in_its_first_poll {
                let ending = Ending::UnwindsInItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
            when the_future_of_the_run_unwinds_after_its_first_poll {
                let ending = Ending::UnwindsAfterItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
        }
        when the_system_is_built_with_a_name {
            let builder = BuiltBy::Named;
            let ending = Ending::Returns;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            when the_future_of_the_run_unwinds_in_its_first_poll {
                let ending = Ending::UnwindsInItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
            when the_future_of_the_run_unwinds_after_its_first_poll {
                let ending = Ending::UnwindsAfterItsFirstPoll;
                to ends_after_the_thread_of_the_system_ended { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
            }
        }
        // Only the return of the run: the pool of the test server ends with
        // its System, which the drop of the server stops however the run
        // ends, and a first poll of the run cannot wait for an answer of the
        // server.
        when the_system_is_the_one_of_a_test_server {
            let pool = Pool::OfATestServer;
            to ends_after_the_system_returned { have(ran_on_a_pool_worker) equal(true), have(ended) equal(true) }
        }
    }
}

lets_expect! {
    expect(samples_latency(sampled)) as the_latency_sampler_of_an_arbiter_of_a_system {
        let sampled = Sampled::TheThreadOfASystem(builder);
        when the_arbiter_is_the_one_of_the_thread_of_a_system_built_by_run {
            let builder = BuiltBy::Run;
            to is_off { equal(false) }
        }
        when the_arbiter_is_the_one_of_the_thread_of_a_system_built_by_run_with_the_default_runtime {
            let builder = BuiltBy::RunWithTheDefaultRuntime;
            to is_off { equal(false) }
        }
        when the_arbiter_is_the_one_of_the_thread_of_a_system_built_by_run_ntex {
            let builder = BuiltBy::RunNtex;
            to is_off { equal(false) }
        }
        when the_arbiter_is_the_one_of_the_thread_of_a_system_built_by_run_ntex_without_a_request_runtime {
            let builder = BuiltBy::RunNtexWithoutARequestRuntime;
            to is_off { equal(false) }
        }
        when the_arbiter_is_the_one_of_the_thread_of_a_system_built_with_a_name {
            let builder = BuiltBy::Named;
            to is_off { equal(false) }
        }
        // An arbiter and a test server take the configuration of the
        // System that starts them whoever built it, so one builder serves
        // for both.
        when the_arbiter_is_one_that_a_system_of_run_starts {
            let sampled = Sampled::AnArbiterOfASystem;
            to is_off { equal(false) }
        }
        when the_arbiter_is_the_one_of_a_worker_of_a_test_server_started_in_run {
            let sampled = Sampled::AWorkerOfATestServer;
            to is_off { equal(false) }
        }
    }
}
