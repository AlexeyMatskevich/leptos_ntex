//! The order in which ntex-rt ends the threads of a System, as the request
//! scope that the adapter opens on a thread relies on it: what the `on_stop`
//! callbacks of a worker see of the ntex storage of the thread and of its
//! System, when the ntex storage of the thread of a System drops its items,
//! and that the arbiter of the System calls no `on_stop` callback.
//!
//! Each observation runs on a thread of its own, with the runtime that the
//! features of this build select.

#![allow(
    clippy::disallowed_methods,
    reason = "the order in which ntex-rt ends the threads of a System is the subject of each leaf"
)]

use lets_expect::*;
use ntex::rt::{Arbiter, DefaultRuntime, Runner, System};
use std::sync::mpsc;

/// The technical deadline of a wait for a thread of this specification.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// An item of the ntex storage.
#[derive(Clone)]
struct Item;

/// The suffix of the names of the workers of this specification.
const WORKER: &str = ":worker";

/// How a worker ends.
#[derive(Clone, Copy, Debug)]
enum Ending {
    /// The System stops it through `Arbiter::stop`, and its runner returns.
    Stopped,
    /// The System stops it, and its runner then returns a panic.
    StoppedAndItsRunnerReturnsAPanic,
}

/// A Runner that runs `DefaultRuntime` and, on a worker of this
/// specification, returns a panic once that returned.
struct ReturnsAPanicOnWorkers;

impl Runner for ReturnsAPanicOnWorkers {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let outcome = DefaultRuntime.block_on(future);
        if std::thread::current()
            .name()
            .is_some_and(|name| name.ends_with(WORKER))
        {
            return Err(Box::new("the runner returns a panic"));
        }
        outcome
    }
}

/// What an `on_stop` callback of a worker saw.
#[derive(Debug, PartialEq)]
struct OnStop {
    /// The item that the worker put into the ntex storage while it ran.
    item: bool,
    /// A current System.
    system: bool,
}

/// What an `on_stop` callback of a worker that ends as `ending` sees.
fn seen_on_stop(ending: Ending) -> OnStop {
    let (seen, seen_rx) = mpsc::channel();
    let _ = std::thread::spawn(move || {
        let run = async move {
            let mut worker = Arbiter::with_name(format!("{}{WORKER}", System::current().name()));
            let (ran, ran_rx) = futures::channel::oneshot::channel();
            drop(worker.handle().spawn(async move {
                ntex::rt::set_item(Item);
                let _ = Arbiter::current().on_stop(move || {
                    let _ = seen.send(OnStop {
                        item: ntex::rt::get_item::<Item>().is_some(),
                        system: System::try_current().is_some(),
                    });
                });
                let _ = ran.send(());
            }));
            ran_rx.await.unwrap();
            worker.stop();
            let _ = worker.join();
        };
        match ending {
            Ending::Stopped => System::new("order", DefaultRuntime).block_on(run),
            Ending::StoppedAndItsRunnerReturnsAPanic => {
                System::new("order", ReturnsAPanicOnWorkers).block_on(run)
            }
        }
    })
    .join();
    seen_rx.recv_timeout(DEADLINE).unwrap()
}

/// Whether `Arbiter::current()` is the arbiter of `System::current()` on
/// the thread of the System and on a worker of it.
fn the_arbiter_of_the_system_is_current() -> (bool, bool) {
    std::thread::spawn(|| {
        System::new("order", DefaultRuntime).block_on(async {
            let on_the_system = Arbiter::current() == System::current().arbiter();
            let mut worker = Arbiter::with_name(format!("{}{WORKER}", System::current().name()));
            let (seen, seen_rx) = futures::channel::oneshot::channel();
            drop(worker.handle().spawn(async move {
                let _ = seen.send(Arbiter::current() == System::current().arbiter());
            }));
            let on_the_worker = seen_rx.await.unwrap();
            worker.stop();
            let _ = worker.join();
            (on_the_system, on_the_worker)
        })
    })
    .join()
    .unwrap()
}

/// The events of the thread of a System, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The item that the root future put into the ntex storage was dropped
    /// while that storage held the borrow of its cell, so that reading the
    /// storage in its destructor panicked.
    DroppedUnderTheBorrow,
    /// That item was dropped while the storage could be read.
    DroppedOutsideTheBorrow,
    /// The `on_stop` callback registered on the arbiter of the System ran.
    OnStopOfTheSystem,
    /// `block_on` of the System returned.
    Returned,
    /// `block_on` of the System unwound.
    Unwound,
    /// Another System started on the thread.
    AnotherSystemStarted,
}

/// An item of the ntex storage that sends how it was dropped.
struct Witness(mpsc::Sender<Event>);

impl Drop for Witness {
    fn drop(&mut self) {
        let read = std::panic::catch_unwind(ntex::rt::get_item::<Item>);
        let _ = self.0.send(if read.is_err() {
            Event::DroppedUnderTheBorrow
        } else {
            Event::DroppedOutsideTheBorrow
        });
    }
}

/// How the root future of a System ends.
#[derive(Clone, Copy, Debug)]
enum Root {
    Returns,
    /// It panics, and the thread then starts another System.
    PanicsBeforeAnotherSystem,
}

/// The events of the thread of a System whose root future puts a
/// [`Witness`] into the ntex storage, registers an `on_stop` callback on the
/// arbiter of the System and ends as `root` says.
fn events_of_the_thread_of_a_system(root: Root) -> Vec<Event> {
    let (sent, received) = mpsc::channel();
    let _ = std::thread::spawn(move || {
        let witness = sent.clone();
        let on_stop = sent.clone();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            System::new("order", DefaultRuntime).block_on(async move {
                ntex::rt::set_item(Witness(witness));
                let _ = Arbiter::current().on_stop(move || {
                    let _ = on_stop.send(Event::OnStopOfTheSystem);
                });
                if matches!(root, Root::PanicsBeforeAnotherSystem) {
                    std::panic::resume_unwind(Box::new("the root future panics"));
                }
            })
        }));
        let _ = sent.send(if run.is_ok() {
            Event::Returned
        } else {
            Event::Unwound
        });
        if matches!(root, Root::PanicsBeforeAnotherSystem) {
            let started = sent.clone();
            System::new("order", DefaultRuntime).block_on(async move {
                let _ = started.send(Event::AnotherSystemStarted);
            });
        }
    })
    .join();
    received
        .recv_timeout(DEADLINE)
        .into_iter()
        .chain(received.try_iter())
        .collect()
}

lets_expect! {
    expect(seen_on_stop(ending)) as an_on_stop_callback_of_a_worker {
        let ending = Ending::Stopped;
        to sees_the_storage_cleared_and_no_system { equal(OnStop { item: false, system: false }) }
        when its_runner_returns_a_panic {
            let ending = Ending::StoppedAndItsRunnerReturnsAPanic;
            to sees_the_storage_and_the_system { equal(OnStop { item: true, system: true }) }
        }
    }

    expect(the_arbiter_of_the_system_is_current()) as the_arbiter_of_the_system {
        to is_current_on_the_thread_of_the_system_and_not_on_a_worker { equal((true, false)) }
    }

    expect(events_of_the_thread_of_a_system(root)) as the_thread_of_a_system {
        let root = Root::Returns;
        to drops_the_storage_under_its_borrow_before_block_on_returns_and_runs_no_on_stop {
            equal(vec![Event::DroppedUnderTheBorrow, Event::Returned])
        }
        when its_root_future_panics_and_another_system_starts {
            let root = Root::PanicsBeforeAnotherSystem;
            to keeps_the_storage_until_the_next_system_drops_it_under_its_borrow {
                equal(vec![Event::Unwound, Event::DroppedUnderTheBorrow, Event::AnotherSystemStarted])
            }
        }
    }
}
