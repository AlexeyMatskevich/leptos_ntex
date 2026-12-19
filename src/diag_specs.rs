use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tracing::{Event, Metadata, Subscriber, field::Field, span};

/// The callback of the subscriber that panics the first time it is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failing {
    Nothing,
    NewSpan,
    Enter,
    Exit,
    TryClose,
}

/// The callbacks that a subscriber can fail in.
const FAILING_CALLBACKS: [Failing; 4] = [
    Failing::NewSpan,
    Failing::Enter,
    Failing::Exit,
    Failing::TryClose,
];

/// What happens to the future of [`request`], in order, after its creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Events {
    /// Polled to `Pending`, polled to `Ready(7)`, then dropped.
    PendingThenReady,
    /// Dropped before its first poll.
    DroppedBeforeItsFirstPoll,
    /// Polled to `Pending`, then dropped.
    DroppedWhilePending,
    /// Polled once, a poll in which the work panics with `work panicked`,
    /// then dropped.
    APollPanics,
    /// Polled to `Pending`, then dropped; the destructor of the work panics
    /// with `work destructor panicked` unless the thread is unwinding, where
    /// that panic would abort the process of the spec.
    TheDestructionPanics,
}

/// Every [`Events`].
const EVERY_EVENTS: [Events; 5] = [
    Events::PendingThenReady,
    Events::DroppedBeforeItsFirstPoll,
    Events::DroppedWhilePending,
    Events::APollPanics,
    Events::TheDestructionPanics,
];

/// The payload of the panic of the subscriber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Thrown {
    /// The text `the subscriber failed`.
    Text,
    /// A [`Chained`] of this length.
    Chain(u32),
}

/// A payload whose destructor writes `drop payload <length>` into the
/// journal and then panics with a `Chained` one shorter, or with the text
/// `the subscriber failed` at length 1.
struct Chained {
    journal: Journal,
    length: u32,
}

impl Drop for Chained {
    fn drop(&mut self) {
        write(&self.journal, format!("drop payload {}", self.length));
        throw(&self.journal, self.length - 1);
    }
}

/// Panics with the text `the subscriber failed` when `length` is 0, with a
/// [`Chained`] of `length` otherwise.
fn throw(journal: &Journal, length: u32) -> ! {
    if length == 0 {
        std::panic::resume_unwind(Box::new("the subscriber failed"))
    }
    std::panic::resume_unwind(Box::new(Chained {
        journal: journal.clone(),
        length,
    }))
}

/// What happened, in order: the calls of the subscriber, with `!` after
/// the name of the call that panicked; `poll <n>` and `drop work` from the
/// work; and, after `-> `, what the creation, each poll and the drop of the
/// future of [`request`] gave.
type Journal = Arc<Mutex<Vec<String>>>;

fn write(journal: &Journal, line: String) {
    journal.lock().unwrap().push(line);
}

/// Writes `<field>=<value>` for each field of a span.
struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.push_str(&format!(" {field}={value}"));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {field}={value:?}"));
    }
}

/// A subscriber of the thread of a leaf that writes its calls into the
/// journal, and panics with `thrown` in the first call of `failing`. The
/// panics of this module are resumed, so they print nothing.
struct Recording {
    journal: Journal,
    failing: Failing,
    thrown: Thrown,
    failed: AtomicBool,
}

impl Recording {
    fn call(&self, name: String, callback: Failing) {
        let fails = self.failing == callback && !self.failed.swap(true, Ordering::SeqCst);
        write(&self.journal, if fails { format!("{name}!") } else { name });
        if fails {
            throw(
                &self.journal,
                match self.thrown {
                    Thrown::Text => 0,
                    Thrown::Chain(length) => length,
                },
            );
        }
    }
}

impl Subscriber for Recording {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        let metadata = span.metadata();
        let mut fields = Fields(String::new());
        span.record(&mut fields);
        self.call(
            format!(
                "new_span {} {} {}{}",
                metadata.level(),
                metadata.target(),
                metadata.name(),
                fields.0
            ),
            Failing::NewSpan,
        );
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, _: &Event<'_>) {}
    fn enter(&self, _: &span::Id) {
        self.call("enter".to_owned(), Failing::Enter);
    }
    fn exit(&self, _: &span::Id) {
        self.call("exit".to_owned(), Failing::Exit);
    }
    fn try_close(&self, _: span::Id) -> bool {
        self.call("try_close".to_owned(), Failing::TryClose);
        true
    }
}

/// The work of a request, which follows `events`.
struct Work {
    journal: Journal,
    events: Events,
    polls: u32,
}

impl Future for Work {
    type Output = u32;

    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<u32> {
        self.polls += 1;
        write(&self.journal, format!("poll {}", self.polls));
        match (self.events, self.polls) {
            (Events::APollPanics, _) => std::panic::resume_unwind(Box::new("work panicked")),
            (Events::PendingThenReady, 2) => Poll::Ready(7),
            _ => Poll::Pending,
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        write(&self.journal, "drop work".to_owned());
        if self.events == Events::TheDestructionPanics && !std::thread::panicking() {
            std::panic::resume_unwind(Box::new("work destructor panicked"));
        }
    }
}

fn message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a payload of another type")
}

/// Keeps a payload that the journal caught: the destructor of a
/// [`Chained`] would panic out of the journal.
fn keep(payload: Box<dyn std::any::Any + Send>) {
    std::mem::forget(payload);
}

/// The journal of the future of [`request`] for `POST /a/b?c=d` around a
/// [`Work`] that follows `events`, under a subscriber that panics with
/// `thrown` in the first call of `failing`.
fn journal(failing: Failing, events: Events, thrown: Thrown) -> Vec<String> {
    let journal = Journal::default();
    let _default = crate::tests::tracing_default::subscribed(Recording {
        journal: journal.clone(),
        failing,
        thrown,
        failed: AtomicBool::new(false),
    });
    let req = ntex::web::test::TestRequest::with_uri("/a/b?c=d")
        .method(ntex::http::Method::POST)
        .to_http_request();
    let work = Work {
        journal: journal.clone(),
        events,
        polls: 0,
    };
    let created = std::panic::catch_unwind(AssertUnwindSafe(|| Box::pin(request(&req, work))));
    let mut future = match created {
        Ok(future) => future,
        Err(payload) => {
            write(
                &journal,
                format!("-> creation panicked: {}", message(&*payload)),
            );
            keep(payload);
            return journal.lock().unwrap().clone();
        }
    };
    let polls = match events {
        Events::PendingThenReady => 2,
        Events::DroppedBeforeItsFirstPoll => 0,
        Events::DroppedWhilePending | Events::APollPanics | Events::TheDestructionPanics => 1,
    };
    let mut cx = Context::from_waker(std::task::Waker::noop());
    for _ in 0..polls {
        let polled = std::panic::catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(&mut cx)));
        write(
            &journal,
            match polled {
                Ok(Poll::Pending) => "-> pending".to_owned(),
                Ok(Poll::Ready(value)) => format!("-> ready {value}"),
                Err(payload) => {
                    let line = format!("-> poll panicked: {}", message(&*payload));
                    keep(payload);
                    line
                }
            },
        );
    }
    let dropped = std::panic::catch_unwind(AssertUnwindSafe(|| drop(future)));
    write(
        &journal,
        match dropped {
            Ok(()) => "-> dropped".to_owned(),
            Err(payload) => {
                let line = format!("-> drop panicked: {}", message(&*payload));
                keep(payload);
                line
            }
        },
    );
    journal.lock().unwrap().clone()
}

/// The line of the creation of the span of `POST /a/b?c=d`.
const NEW_SPAN: &str = "new_span TRACE leptos_ntex_unofficial::diag request method=POST path=/a/b";

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

/// Each cell of [`FAILING_CALLBACKS`], [`EVERY_EVENTS`] and `lengths` whose
/// journal under a [`Thrown::Chain`] of that length is not its journal under
/// [`Thrown::Text`] with `drop payload <length>` down to `drop payload 1`,
/// but no more than [`crate::payload::DESTRUCTIONS`] such lines, right after
/// the line of the call that panicked; with both journals.
fn cells_where_a_chain_is_not_destroyed_in_place(
    lengths: std::ops::RangeInclusive<u32>,
) -> Vec<String> {
    let mut cells = Vec::new();
    for failing in FAILING_CALLBACKS {
        for events in EVERY_EVENTS {
            for length in lengths.clone() {
                let mut expected = journal(failing, events, Thrown::Text);
                let failed = expected
                    .iter()
                    .position(|line| line.ends_with('!'))
                    .map_or(expected.len(), |at| at + 1);
                expected.splice(
                    failed..failed,
                    (1..=length)
                        .rev()
                        .take(crate::payload::DESTRUCTIONS)
                        .map(|n| format!("drop payload {n}")),
                );
                let chained = journal(failing, events, Thrown::Chain(length));
                if chained != expected {
                    cells.push(format!(
                        "{failing:?} {events:?} Chain({length}): {chained:?} in place of {expected:?}"
                    ));
                }
            }
        }
    }
    cells
}

lets_expect::lets_expect! {
    expect(journal(failing, events, thrown)) as the_future_of_a_request {
        let failing = Failing::Nothing;
        let events = Events::PendingThenReady;
        let thrown = Thrown::Text;

        to runs_each_poll_and_the_destruction_of_the_work_inside_the_span_then_closes_it {
            equal(lines(&[
                NEW_SPAN, "enter", "poll 1", "exit", "-> pending",
                "enter", "poll 2", "exit", "-> ready 7",
                "enter", "drop work", "exit", "try_close", "-> dropped",
            ]))
        }

        when it_is_dropped_before_its_first_poll {
            let events = Events::DroppedBeforeItsFirstPoll;
            to destroys_the_work_inside_the_span_then_closes_it {
                equal(lines(&[NEW_SPAN, "enter", "drop work", "exit", "try_close", "-> dropped"]))
            }
        }
        when it_is_dropped_while_pending {
            let events = Events::DroppedWhilePending;
            to destroys_the_work_inside_the_span_then_closes_it {
                equal(lines(&[
                    NEW_SPAN, "enter", "poll 1", "exit", "-> pending",
                    "enter", "drop work", "exit", "try_close", "-> dropped",
                ]))
            }
        }
        when a_poll_of_the_work_panics {
            let events = Events::APollPanics;
            to exits_the_span_before_the_panic_of_the_work_leaves_the_poll {
                equal(lines(&[
                    NEW_SPAN, "enter", "poll 1", "exit", "-> poll panicked: work panicked",
                    "enter", "drop work", "exit", "try_close", "-> dropped",
                ]))
            }
        }
        when the_destruction_of_the_work_panics {
            let events = Events::TheDestructionPanics;
            to exits_and_closes_the_span_before_the_panic_of_the_work_leaves_the_drop {
                equal(lines(&[
                    NEW_SPAN, "enter", "poll 1", "exit", "-> pending",
                    "enter", "drop work", "exit", "try_close", "-> drop panicked: work destructor panicked",
                ]))
            }
        }

        when the_subscriber_panics_in_new_span {
            let failing = Failing::NewSpan;
            to runs_the_work_without_calling_the_subscriber_again {
                equal(lines(&[
                    &format!("{NEW_SPAN}!"), "poll 1", "-> pending", "poll 2", "-> ready 7",
                    "drop work", "-> dropped",
                ]))
            }
        }
        when the_subscriber_panics_in_its_first_enter {
            let failing = Failing::Enter;
            to runs_that_poll_outside_the_span_and_enters_it_on_the_next_poll {
                equal(lines(&[
                    NEW_SPAN, "enter!", "poll 1", "-> pending",
                    "enter", "poll 2", "exit", "-> ready 7",
                    "enter", "drop work", "exit", "try_close", "-> dropped",
                ]))
            }
            when it_is_dropped_before_its_first_poll {
                let events = Events::DroppedBeforeItsFirstPoll;
                to destroys_the_work_outside_the_span_then_closes_it {
                    equal(lines(&[NEW_SPAN, "enter!", "drop work", "try_close", "-> dropped"]))
                }
            }
        }
        when the_subscriber_panics_in_its_first_exit {
            let failing = Failing::Exit;
            to gives_what_the_work_gives_and_enters_the_span_on_the_next_poll {
                equal(lines(&[
                    NEW_SPAN, "enter", "poll 1", "exit!", "-> pending",
                    "enter", "poll 2", "exit", "-> ready 7",
                    "enter", "drop work", "exit", "try_close", "-> dropped",
                ]))
            }
            when a_poll_of_the_work_panics {
                let events = Events::APollPanics;
                to lets_the_panic_of_the_work_leave_the_poll {
                    equal(lines(&[
                        NEW_SPAN, "enter", "poll 1", "exit!", "-> poll panicked: work panicked",
                        "enter", "drop work", "exit", "try_close", "-> dropped",
                    ]))
                }
            }
        }
        when the_subscriber_panics_in_try_close {
            let failing = Failing::TryClose;
            to drops_the_future_without_a_panic {
                equal(lines(&[
                    NEW_SPAN, "enter", "poll 1", "exit", "-> pending",
                    "enter", "poll 2", "exit", "-> ready 7",
                    "enter", "drop work", "exit", "try_close!", "-> dropped",
                ]))
            }
            when the_destruction_of_the_work_panics {
                let events = Events::TheDestructionPanics;
                to lets_the_panic_of_the_work_leave_the_drop {
                    equal(lines(&[
                        NEW_SPAN, "enter", "poll 1", "exit", "-> pending",
                        "enter", "drop work", "exit", "try_close!", "-> drop panicked: work destructor panicked",
                    ]))
                }
            }
        }
    }

    expect(cells_where_a_chain_is_not_destroyed_in_place(lengths)) as a_panic_of_the_subscriber_whose_payload_panics_as_it_is_destroyed {
        let lengths = 1..=crate::payload::DESTRUCTIONS as u32 + 2;
        to destroys_the_payloads_in_the_call_up_to_the_bound_and_leaves_the_future_as_a_text_payload_does {
            equal(Vec::<String>::new())
        }
    }
}
