//! A life made by [`Life::child`] keeps the life it is nested in.

use super::*;
use futures::Stream;
use leptos::prelude::{on_cleanup, provide_context, use_context};
use lets_expect::lets_expect;

#[derive(Clone, Copy)]
struct Marker(u8);

/// The context of the Owner that is current where the fixture runs.
#[derive(Clone, Copy)]
struct CallerMarker(u8);

fn caller_marker() -> Option<u8> {
    use_context::<CallerMarker>().map(|marker| marker.0)
}

/// When the last handle of the parent, other than the one the child holds,
/// drops.
#[derive(Clone, Copy)]
enum ParentRelease {
    /// Before the first poll of the stream of the child.
    BeforeTheFirstPoll,
    /// After the first poll and before the second.
    BetweenPolls,
}

/// How the stream of the child ends.
#[derive(Clone, Copy)]
enum StreamEnd {
    /// The stream ends and is then dropped.
    Ends,
    /// The stream is dropped while it waits.
    DroppedWhileWaiting,
}

/// What a stream held in a child life saw, and when the two lives ended.
#[derive(Debug, PartialEq)]
struct Nesting {
    /// The marker of the parent that each of two polls of the stream read.
    parent_marker_in_polls: Vec<Option<u8>>,
    /// The marker of the caller that is readable after each of the two
    /// polls, and after the stream was dropped.
    caller_marker_after: Vec<Option<u8>>,
    /// The cleanup hooks that ran while the stream was held, in order.
    cleanups_while_held: Vec<&'static str>,
    /// The cleanup hooks that ran once the stream was gone, in order.
    cleanups_after: Vec<&'static str>,
}

/// A stream that records the marker it reads in each poll, waits in its
/// first poll and ends in its second when `ends`.
struct MarkerStream {
    polls: Rc<RefCell<Vec<Option<u8>>>>,
    ends: bool,
}

impl Stream for MarkerStream {
    type Item = ();
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<()>> {
        let mut polls = self.polls.borrow_mut();
        polls.push(use_context::<Marker>().map(|marker| marker.0));
        if self.ends && polls.len() == 2 {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

fn nesting(release: ParentRelease, end: StreamEnd) -> Nesting {
    let caller = Owner::new_root(None);
    caller.with(|| provide_context(CallerMarker(7)));
    caller.set();
    let mut caller_marker_after = Vec::new();
    let cleanups = Arc::new(std::sync::Mutex::new(Vec::new()));
    let polls = Rc::new(RefCell::new(Vec::new()));
    let hook = |name: &'static str| {
        let cleanups = cleanups.clone();
        move || cleanups.lock().unwrap().push(name)
    };
    let parent = Life::root();
    let parent_hook = hook("parent");
    parent
        .enter(|| {
            provide_context(Marker(42));
            on_cleanup(parent_hook);
        })
        .expect("the parent runs");
    let child = parent.child().expect("the parent is not stopped");
    let child_hook = hook("child");
    child
        .enter(|| on_cleanup(child_hook))
        .expect("the child runs");
    let mut stream = child.work_pinned(Box::pin(MarkerStream {
        polls: polls.clone(),
        ends: matches!(end, StreamEnd::Ends),
    }) as Pin<Box<dyn Stream<Item = ()>>>);
    drop(child);
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let mut poll = || {
        let _ = Pin::new(&mut stream).poll_next(&mut cx);
        caller_marker_after.push(caller_marker());
    };
    match release {
        ParentRelease::BeforeTheFirstPoll => {
            drop(parent);
            poll();
            poll();
        }
        ParentRelease::BetweenPolls => {
            poll();
            drop(parent);
            poll();
        }
    }
    let cleanups_while_held = cleanups.lock().unwrap().clone();
    drop(stream);
    caller_marker_after.push(caller_marker());
    caller.unset();
    let parent_marker_in_polls = polls.borrow().clone();
    let cleanups_after = cleanups.lock().unwrap().clone();
    Nesting {
        parent_marker_in_polls,
        caller_marker_after,
        cleanups_while_held,
        cleanups_after,
    }
}

lets_expect! {
    expect(nesting(release, end)) as a_stream_held_in_a_child_life {
        let release = ParentRelease::BeforeTheFirstPoll;
        let end = StreamEnd::Ends;

        to reads_the_parent_restores_the_caller_and_ends_both_lives_after_the_stream_child_first {
            equal(Nesting {
                parent_marker_in_polls: vec![Some(42), Some(42)],
                caller_marker_after: vec![Some(7), Some(7), Some(7)],
                cleanups_while_held: vec![],
                cleanups_after: vec!["child", "parent"],
            })
        }
        when the_stream_is_dropped_while_it_waits {
            let end = StreamEnd::DroppedWhileWaiting;
            to reads_the_parent_restores_the_caller_and_ends_both_lives_after_the_stream_child_first {
                equal(Nesting {
                    parent_marker_in_polls: vec![Some(42), Some(42)],
                    caller_marker_after: vec![Some(7), Some(7), Some(7)],
                    cleanups_while_held: vec![],
                    cleanups_after: vec!["child", "parent"],
                })
            }
        }
        when the_parent_is_released_between_polls {
            let release = ParentRelease::BetweenPolls;
            to reads_the_parent_restores_the_caller_and_ends_both_lives_after_the_stream_child_first {
                equal(Nesting {
                    parent_marker_in_polls: vec![Some(42), Some(42)],
                    caller_marker_after: vec![Some(7), Some(7), Some(7)],
                    cleanups_while_held: vec![],
                    cleanups_after: vec!["child", "parent"],
                })
            }
            when the_stream_is_dropped_while_it_waits {
                let end = StreamEnd::DroppedWhileWaiting;
                to reads_the_parent_restores_the_caller_and_ends_both_lives_after_the_stream_child_first {
                    equal(Nesting {
                        parent_marker_in_polls: vec![Some(42), Some(42)],
                        caller_marker_after: vec![Some(7), Some(7), Some(7)],
                        cleanups_while_held: vec![],
                        cleanups_after: vec!["child", "parent"],
                    })
                }
            }
        }
    }
}
