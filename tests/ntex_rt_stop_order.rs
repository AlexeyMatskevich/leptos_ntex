//! The order in which ntex-rt ends a thread of a System, as the request
//! scope that the adapter opens on a thread relies on it: the runtime of the
//! thread destroys a task that still waits before its runner ends; the
//! arbiter of the thread runs its `on_stop` callbacks on a worker and on the thread of the
//! System, whether the runner of the thread returned, returned a panic or
//! unwound; it runs them after the runner ended, and on the thread of the
//! System before its `block_on` returns or unwinds; and they see the items
//! of the ntex storage of the thread only when the runner returned a panic or
//! unwound. An item that a System whose `block_on` unwound left in that
//! storage drops when the next System starts on the thread, under the arbiter
//! of that System.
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

/// The thread of a System that a leaf observes.
#[derive(Clone, Copy, Debug)]
enum Thread {
    /// A worker of the System, which the System stops through
    /// `Arbiter::stop`.
    AWorker,
    /// The thread that runs `block_on` of the System.
    TheSystem,
}

/// How the runner of the observed thread ends once its runtime returned.
#[derive(Clone, Copy, Debug)]
enum RunnerEnd {
    Returns,
    ReturnsAPanic,
    Unwinds,
}

/// The events of the observed thread, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// A task that the thread started, and that waits for ever, was
    /// destroyed.
    WaitingTaskDropped,
    /// The runtime of the runner of the thread returned.
    RunnerEnded,
    /// The `on_stop` callback that the thread registered on its arbiter
    /// ran: whether it saw the item that the thread put into the ntex
    /// storage while it ran.
    OnStop { item: bool },
    /// `block_on` of the System returned.
    Returned,
    /// `block_on` of the System unwound.
    Unwound,
}

/// A Runner that runs `DefaultRuntime`, and on the observed thread sends
/// [`Event::RunnerEnded`] once that returned and then ends as `end` says.
struct Observed {
    thread: Thread,
    end: RunnerEnd,
    sent: mpsc::Sender<Event>,
}

impl Runner for Observed {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let outcome = DefaultRuntime.block_on(future);
        let on_a_worker = std::thread::current()
            .name()
            .is_some_and(|name| name.ends_with(WORKER));
        let observed = match self.thread {
            Thread::AWorker => on_a_worker,
            Thread::TheSystem => !on_a_worker,
        };
        if !observed {
            return outcome;
        }
        let _ = self.sent.send(Event::RunnerEnded);
        match self.end {
            RunnerEnd::Returns => outcome,
            RunnerEnd::ReturnsAPanic => Err(Box::new("the runner returns a panic")),
            RunnerEnd::Unwinds => std::panic::resume_unwind(Box::new("the runner unwinds")),
        }
    }
}

/// Sends [`Event::WaitingTaskDropped`] when it is destroyed.
struct AnnouncesItsDrop(mpsc::Sender<Event>);

impl Drop for AnnouncesItsDrop {
    fn drop(&mut self) {
        let _ = self.0.send(Event::WaitingTaskDropped);
    }
}

/// Starts a task that waits for ever and holds an [`AnnouncesItsDrop`], puts
/// [`Item`] into the ntex storage of this thread and registers on its
/// arbiter an `on_stop` callback that sends [`Event::OnStop`].
fn observe(sent: mpsc::Sender<Event>) {
    let announces = AnnouncesItsDrop(sent.clone());
    drop(ntex::rt::spawn(async move {
        let _announces = announces;
        std::future::pending::<()>().await;
    }));
    ntex::rt::set_item(Item);
    let _ = Arbiter::current().on_stop(move || {
        let _ = sent.send(Event::OnStop {
            item: ntex::rt::get_item::<Item>().is_some(),
        });
    });
}

/// The events of `thread` of a System whose runner ends there as `end`
/// says, until the thread of the System ended.
fn events(thread: Thread, end: RunnerEnd) -> Vec<Event> {
    let (sent, received) = mpsc::channel();
    let _ = std::thread::spawn(move || {
        let runner = Observed {
            thread,
            end,
            sent: sent.clone(),
        };
        let on_stop = sent.clone();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            System::new("order", runner).block_on(async move {
                match thread {
                    Thread::TheSystem => observe(on_stop),
                    Thread::AWorker => {
                        let mut worker =
                            Arbiter::with_name(format!("{}{WORKER}", System::current().name()));
                        let (ran, ran_rx) = futures::channel::oneshot::channel();
                        drop(worker.handle().spawn(async move {
                            observe(on_stop);
                            let _ = ran.send(());
                        }));
                        ran_rx.await.unwrap();
                        worker.stop();
                        let _ = worker.join();
                    }
                }
            });
        }));
        if let Thread::TheSystem = thread {
            let _ = sent.send(if run.is_ok() {
                Event::Returned
            } else {
                Event::Unwound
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

/// An item that a System leaves in the ntex storage of its thread, and that
/// sends what its destructor saw.
struct Left(mpsc::Sender<Seen>);

/// An item that the destructor of [`Left`] puts into the ntex storage.
#[derive(Clone)]
struct Put;

/// What the thread of an unwound System and of the System after it saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// [`Left`] dropped: the arbiter that `Arbiter::current` gave there,
    /// and whether the storage then held what was put into it.
    LeftDropped {
        arbiter: Option<ntex::rt::Id>,
        storage: bool,
    },
    /// The root future of the System after it ran, under this arbiter.
    LaterRan(ntex::rt::Id),
}

impl Drop for Left {
    fn drop(&mut self) {
        let arbiter = std::panic::catch_unwind(Arbiter::current)
            .ok()
            .map(|arbiter| arbiter.id());
        ntex::rt::set_item(Put);
        let storage = ntex::rt::get_item::<Put>().is_some();
        let _ = self.0.send(Seen::LeftDropped { arbiter, storage });
    }
}

/// Which arbiter an observation names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArbiterOf {
    TheUnwoundSystem,
    TheLaterSystem,
    Another,
    None,
}

/// What the destructor of [`Left`] and the System after it saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    LeftDropped { arbiter: ArbiterOf, storage: bool },
    LaterRan,
}

/// What a thread sees when a System whose `block_on` unwound left [`Left`]
/// in the ntex storage of the thread and a later System then runs there.
fn after_an_unwound_system() -> Vec<After> {
    let (sent, received) = mpsc::channel();
    let (unwound_tx, unwound_rx) = mpsc::channel();
    let _ = std::thread::spawn(move || {
        let left = sent.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            System::new("unwound", DefaultRuntime).block_on(async move {
                ntex::rt::set_item(Left(left));
                let _ = unwound_tx.send(Arbiter::current().id());
                std::panic::resume_unwind(Box::new("the root future unwinds"));
            });
        }));
        System::new("later", DefaultRuntime).block_on(async move {
            let _ = sent.send(Seen::LaterRan(Arbiter::current().id()));
        });
    })
    .join();
    let unwound = unwound_rx.recv_timeout(DEADLINE).unwrap();
    let seen: Vec<Seen> = received.try_iter().collect();
    let later = seen.iter().find_map(|seen| match seen {
        Seen::LaterRan(id) => Some(*id),
        Seen::LeftDropped { .. } => None,
    });
    let of = |arbiter: Option<ntex::rt::Id>| match arbiter {
        None => ArbiterOf::None,
        Some(id) if id == unwound => ArbiterOf::TheUnwoundSystem,
        Some(id) if Some(id) == later => ArbiterOf::TheLaterSystem,
        Some(_) => ArbiterOf::Another,
    };
    seen.into_iter()
        .map(|seen| match seen {
            Seen::LeftDropped { arbiter, storage } => After::LeftDropped {
                arbiter: of(arbiter),
                storage,
            },
            Seen::LaterRan(_) => After::LaterRan,
        })
        .collect()
}

lets_expect! {
    expect(after_an_unwound_system()) as an_item_that_a_system_whose_block_on_unwound_left_in_the_storage {
        to drops_as_the_next_system_on_its_thread_starts_under_its_arbiter_with_the_storage_working { equal(vec![After::LeftDropped { arbiter: ArbiterOf::TheLaterSystem, storage: true }, After::LaterRan]) }
    }

    expect(events(thread, end)) as the_on_stop_callbacks_of_a_thread_of_a_system {
        let thread = Thread::AWorker;
        let end = RunnerEnd::Returns;
        to run_after_the_runner_without_the_items_of_the_storage { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: false }]) }
        when the_runner_returns_a_panic {
            let end = RunnerEnd::ReturnsAPanic;
            to run_after_the_runner_with_the_items_of_the_storage { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: true }]) }
        }
        when the_runner_unwinds {
            let end = RunnerEnd::Unwinds;
            to run_after_the_runner_with_the_items_of_the_storage { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: true }]) }
        }
        when it_is_the_thread_of_the_system {
            let thread = Thread::TheSystem;
            to run_after_the_runner_without_the_items_of_the_storage_before_block_on_returns { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: false }, Event::Returned]) }
            when the_runner_returns_a_panic {
                let end = RunnerEnd::ReturnsAPanic;
                to run_after_the_runner_with_the_items_of_the_storage_before_block_on_unwinds { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: true }, Event::Unwound]) }
            }
            when the_runner_unwinds {
                let end = RunnerEnd::Unwinds;
                to run_after_the_runner_with_the_items_of_the_storage_before_block_on_unwinds { equal(vec![Event::WaitingTaskDropped, Event::RunnerEnded, Event::OnStop { item: true }, Event::Unwound]) }
            }
        }
    }
}
