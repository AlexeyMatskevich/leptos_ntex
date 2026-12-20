use super::*;
use crate::tests::support::gate::gate;
use crate::tests::{step_deadline, support::root::TempRoot};
use futures::FutureExt;
use lets_expect::*;
use std::sync::mpsc;

const BLOCKING: BlockingStep = BlockingStep::MetadataCommitted;
const ASYNC: AsyncStep = AsyncStep::CacheMissed;
const OBSERVED: Observed = Observed::Reported;

/// A key that no other leaf uses, and the root that makes it unique.
fn unique_key() -> (TempRoot, Key) {
    let root = TempRoot::new("checkpoint");
    let key = Key::path(&root);
    (root, key)
}

// A pass that this spec polls more than once is fused: a poll after it
// completed reads as not ready instead of resuming a completed future.

/// The kind and the text of an error of a pass.
type Failed = (io::ErrorKind, String);

/// The kind and the text of the error of an outcome of a pass, for a
/// comparison with a literal.
fn text(outcome: io::Result<()>) -> Result<(), Failed> {
    outcome.map_err(|error| (error.kind(), error.to_string()))
}

/// The outcome of a pass that an armed [`BlockingAction::Fail`] of
/// `PermissionDenied` failed.
fn denied() -> Result<(), Failed> {
    Err((
        io::ErrorKind::PermissionDenied,
        "a failure armed at a step".to_owned(),
    ))
}

/// What a blocking step does without a pause.
#[derive(Clone, Copy, Debug)]
enum Blocking {
    Fail,
    Run,
}

/// Two passes of a blocking step at which `action` is armed: how often the
/// action ran and the outcome of each pass.
fn blocking_passes(action: Blocking) -> (usize, [Result<(), Failed>; 2]) {
    let (_root, key) = unique_key();
    let runs = Arc::new(Mutex::new(0_usize));
    let action = match action {
        Blocking::Fail => BlockingAction::Fail(io::ErrorKind::PermissionDenied),
        Blocking::Run => {
            let runs = Arc::clone(&runs);
            BlockingAction::Run(Box::new(move || {
                *lock(&runs) += 1;
                Err(io::Error::other("the action ran"))
            }))
        }
    };
    let _armed = arm_blocking(BLOCKING, key.clone(), action);
    let first = text(blocking(BLOCKING, key.clone()));
    let second = text(blocking(BLOCKING, key));
    let runs = *lock(&runs);
    (runs, [first, second])
}

/// The event that ends a pass of a blocking step first.
#[derive(Debug, PartialEq)]
enum First {
    /// The pass arrived at its gate.
    Arrived,
    /// The pass returned.
    Returned,
}

/// What a fixture of a blocking pass hears: the arrival at the gate, with
/// the gate, or the return of the pass, with its outcome.
enum Heard {
    Arrived(crate::tests::support::gate::Gate),
    Returned(Result<(), Failed>),
}

/// A pass of a blocking step for `condition` at which a failing action is
/// armed, then a pass of the step: the outcome of each.
fn conditional_pass(condition: bool) -> [Result<(), Failed>; 2] {
    let (_root, key) = unique_key();
    let _armed = arm_blocking(
        BLOCKING,
        key.clone(),
        BlockingAction::Fail(io::ErrorKind::PermissionDenied),
    );
    let conditional = text(blocking_when(condition, BLOCKING, key.clone()));
    [conditional, text(blocking(BLOCKING, key))]
}

/// A pass of a blocking step whose action holds it, on a thread of its own:
/// which of its arrival at the gate and its return came first, and its
/// outcome, after the gate opened when the arrival came first.
///
/// The arrival is awaited on a thread of its own as well, so that a pass that
/// returns without arriving gives its value instead of a missed deadline.
fn held_blocking_pass() -> (First, Result<(), Failed>) {
    let (_root, key) = unique_key();
    let (mut gate, pass) = gate();
    let _armed = arm_blocking(BLOCKING, key.clone(), BlockingAction::Hold(pass));
    let (heard, hear) = mpsc::channel();
    let arrival = heard.clone();
    std::thread::spawn(move || {
        gate.reached_blocking("the pass arrives at the step or returns");
        let _ = arrival.send(Heard::Arrived(gate));
    });
    std::thread::spawn(move || {
        let _ = heard.send(Heard::Returned(text(blocking(BLOCKING, key))));
    });
    let next = || {
        hear.recv_timeout(step_deadline())
            .expect("the pass arrives at the step or returns")
    };
    match next() {
        Heard::Returned(outcome) => (First::Returned, outcome),
        Heard::Arrived(gate) => {
            gate.open();
            match next() {
                Heard::Returned(outcome) => (First::Arrived, outcome),
                Heard::Arrived(_) => unreachable!("a gate sees one arrival"),
            }
        }
    }
}

/// A pass of an async step whose action holds it: whether it was ready in
/// its first poll, and in a poll after the gate opened.
fn held_async_pass() -> (bool, bool) {
    let (_root, key) = unique_key();
    let (gate, pass) = gate();
    let _armed = arm_async(ASYNC, key.clone(), AsyncAction::Hold(pass));
    let mut pass = Box::pin(suspended(ASYNC, key).fuse());
    let ready_while_closed = (&mut pass).now_or_never().is_some();
    gate.open();
    (ready_while_closed, pass.now_or_never().is_some())
}

/// `count` passes of an async step at which a meeting of `count` is armed,
/// or one pass when `count` is 0: whether each was ready in its first poll,
/// in the order they arrived, and whether each was ready by a poll after
/// the last one arrived.
fn meeting_of(count: usize) -> (Vec<bool>, Vec<bool>) {
    let (_root, key) = unique_key();
    let _armed = arm_async(ASYNC, key.clone(), AsyncAction::Meet(count));
    let mut passes: Vec<_> = (0..count.max(1))
        .map(|_| Box::pin(suspended(ASYNC, key.clone()).fuse()))
        .collect();
    let first_polls = passes
        .iter_mut()
        .map(|pass| pass.now_or_never().is_some())
        .collect::<Vec<_>>();
    let later_polls = passes
        .iter_mut()
        .zip(&first_polls)
        .map(|(pass, ready)| *ready || pass.now_or_never().is_some())
        .collect();
    (first_polls, later_polls)
}

/// Two passes of an async step at which a running action is armed: how
/// often the action ran, and whether each pass was ready in its first poll.
fn running_async_passes() -> (usize, [bool; 2]) {
    let (_root, key) = unique_key();
    let runs = Arc::new(Mutex::new(0_usize));
    let counted = Arc::clone(&runs);
    let _armed = arm_async(
        ASYNC,
        key.clone(),
        AsyncAction::Run(Box::new(move || *lock(&counted) += 1)),
    );
    let first = suspended(ASYNC, key.clone()).now_or_never().is_some();
    let second = suspended(ASYNC, key).now_or_never().is_some();
    let runs = *lock(&runs);
    (runs, [first, second])
}

/// When the watch of an observed place is created.
#[derive(Clone, Copy, Debug)]
enum Watched {
    BeforeThePasses,
    AfterThePasses,
}

/// A pass with and a pass without a line at an observed place, watched as
/// `watched` says: the passes and the lines that the watch recorded.
fn observed_passes(watched: Watched) -> (u64, Vec<String>) {
    let (_root, key) = unique_key();
    let early = matches!(watched, Watched::BeforeThePasses).then(|| watch(OBSERVED, key.clone()));
    observed(OBSERVED, key.clone());
    noted(OBSERVED, key.clone(), || "a line".to_owned());
    let watch = early.unwrap_or_else(|| watch(OBSERVED, key));
    (watch.passes(), watch.notes())
}

/// How the guard of an action ends.
#[derive(Clone, Copy, Debug)]
enum GuardEnd {
    Dropped,
    DroppedDuringAnUnwind,
}

/// The kind of step that an action is armed at.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Blocking,
    Async,
}

/// An action that holds a root, armed at a step of `kind`, and not reached
/// before its guard ends as `end` says: whether the root was removed once
/// the fixture let go of it, and whether a later pass ran the action.
fn unreached_action(kind: Kind, end: GuardEnd) -> (bool, bool) {
    let (root, key) = unique_key();
    let path = root.to_path_buf();
    let held = root.clone();
    let ran = Arc::new(Mutex::new(false));
    let marked = Arc::clone(&ran);
    let release = move || {
        drop(held);
        *lock(&marked) = true;
    };
    let arm = {
        let key = key.clone();
        move || match kind {
            Kind::Blocking => arm_blocking(
                BLOCKING,
                key,
                BlockingAction::Run(Box::new(move || {
                    release();
                    Ok(())
                })),
            ),
            Kind::Async => arm_async(ASYNC, key, AsyncAction::Run(Box::new(release))),
        }
    };
    match end {
        GuardEnd::Dropped => drop(arm()),
        GuardEnd::DroppedDuringAnUnwind => {
            let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _armed = arm();
                // Unwinds without the panic hook, so that the output of a run
                // shows only the panics a specification does not expect.
                std::panic::resume_unwind(Box::new("the scope of the guard unwinds"));
            }));
            assert!(unwound.is_err(), "the scope of the guard unwinds");
        }
    }
    drop(root);
    let removed = !path.exists();
    match kind {
        Kind::Blocking => {
            let _ = blocking(BLOCKING, key);
        }
        Kind::Async => {
            let _ = suspended(ASYNC, key).now_or_never();
        }
    }
    let ran = *lock(&ran);
    (removed, ran)
}

/// A pass that waits at a meeting of two whose guard drops before the
/// second participant arrives: whether it was ready in its first poll, and
/// in a poll after the drop.
fn disarmed_meeting() -> (bool, bool) {
    let (_root, key) = unique_key();
    let armed = arm_async(ASYNC, key.clone(), AsyncAction::Meet(2));
    let mut pass = Box::pin(suspended(ASYNC, key).fuse());
    let alone = (&mut pass).now_or_never().is_some();
    drop(armed);
    (alone, pass.now_or_never().is_some())
}

/// A pass of each kind of step where nothing is armed: the outcome of the
/// blocking step, and whether the async step was ready in its first poll.
fn unarmed_passes() -> (Result<(), Failed>, bool) {
    let (_root, key) = unique_key();
    (
        text(blocking(BLOCKING, key.clone())),
        suspended(ASYNC, key).now_or_never().is_some(),
    )
}

/// The actions that ran, by their number, over two passes of a step of
/// `kind` for the key of `passed` after actions 1 and 2 were armed there
/// for the key of `armed`.
fn ordered_actions(kind: Kind, armed: usize, passed: usize) -> Vec<usize> {
    let roots = [unique_key(), unique_key()];
    let ran = Arc::new(Mutex::new(Vec::new()));
    let _armed = [1, 2].map(|number| {
        let ran = Arc::clone(&ran);
        let key = roots[armed].1.clone();
        let run = move || lock(&ran).push(number);
        match kind {
            Kind::Blocking => arm_blocking(
                BLOCKING,
                key,
                BlockingAction::Run(Box::new(move || {
                    run();
                    Ok(())
                })),
            ),
            Kind::Async => arm_async(ASYNC, key, AsyncAction::Run(Box::new(run))),
        }
    });
    for _ in 0..2 {
        let key = roots[passed].1.clone();
        match kind {
            Kind::Blocking => blocking(BLOCKING, key).unwrap(),
            Kind::Async => suspended(ASYNC, key)
                .now_or_never()
                .expect("a pass of a running action completes in its first poll"),
        }
    }
    lock(&ran).clone()
}

/// The places of each kind. A new place does not compile until it is listed
/// here: list it, and add a leaf that arms or watches it.
const fn listed_blocking_step(step: BlockingStep) {
    match step {
        BlockingStep::ReadStarting
        | BlockingStep::LocklessReadStarted
        | BlockingStep::LocklessHtmlPinned
        | BlockingStep::LockedHtmlPinned
        | BlockingStep::LegacyClassified
        | BlockingStep::LocklessSnapshotValidated
        | BlockingStep::DigestStarting
        | BlockingStep::MetadataCommitted
        | BlockingStep::Publication(_)
        | BlockingStep::PairRecording
        | BlockingStep::LockContended
        | BlockingStep::LockReleasing
        | BlockingStep::AssetOpening
        | BlockingStep::AssetChosen
        | BlockingStep::PolicyStorageOpening
        | BlockingStep::PolicyRuntimeLocking
        | BlockingStep::SiteRootOpening
        | BlockingStep::OpenFailed
        | BlockingStep::EntryLocated
        | BlockingStep::EntryLookedUp
        | BlockingStep::ListingAwaited
        | BlockingStep::Inventory(_) => (),
    }
}
const _: fn(BlockingStep) = listed_blocking_step;

/// As [`listed_blocking_step`], for the await points.
const fn listed_async_step(step: AsyncStep) {
    match step {
        AsyncStep::CacheMissed
        | AsyncStep::Admitted
        | AsyncStep::ArtifactReopening
        | AsyncStep::RenderReturned => (),
    }
}
const _: fn(AsyncStep) = listed_async_step;

/// As [`listed_blocking_step`], for the observed places.
const fn listed_observed(point: Observed) {
    match point {
        Observed::DigestVerified
        | Observed::Reported
        | Observed::ControlProbedByPath
        | Observed::FileUnserved
        | Observed::DirectoryUnsynced
        | Observed::InventoryTaken
        | Observed::DirectoryListed
        | Observed::CaseRuleNameRead
        | Observed::CaseRuleEntryLookedUp
        | Observed::ServerFnDisplaced
        | Observed::DirectoryOpened
        | Observed::LockEntryOpened
        | Observed::LockEntryLookedUp => (),
    }
}
const _: fn(Observed) = listed_observed;

lets_expect! {
    expect(blocking_passes(action)) as a_blocking_step {
        when its_action_runs {
            let action = Blocking::Run;
            to runs_it_once_in_place_of_the_pause_and_returns_what_it_returns {
                equal((1, [Err((io::ErrorKind::Other, "the action ran".to_owned())), Ok(())]))
            }
        }
        when its_action_fails {
            let action = Blocking::Fail;
            to fails_the_first_pass_with_its_kind {
                equal((0, [denied(), Ok(())]))
            }
        }
    }

    expect(conditional_pass(condition)) as a_blocking_step_passed_on_a_condition {
        when the_condition_holds {
            let condition = true;
            to takes_the_action_armed_there { equal([denied(), Ok(())]) }
        }
        when the_condition_does_not_hold {
            let condition = false;
            to leaves_the_action_to_a_later_pass { equal([Ok(()), denied()]) }
        }
    }

    expect(held_blocking_pass()) as a_blocking_step_whose_action_holds {
        to arrives_at_its_gate_and_returns_once_it_opens { equal((First::Arrived, Ok(()))) }
    }

    expect(held_async_pass()) as an_async_step_whose_action_holds {
        to is_ready_only_after_its_gate_opens { equal((false, true)) }
    }

    expect(meeting_of(count)) as an_async_step_whose_action_meets {
        when it_meets_none {
            let count = 0_usize;
            to lets_the_first_pass_go_at_once { equal((vec![true], vec![true])) }
        }
        when it_meets_one {
            let count = 1_usize;
            to lets_the_first_pass_go_at_once { equal((vec![true], vec![true])) }
        }
        when it_meets_two {
            let count = 2_usize;
            to lets_them_go_once_the_last_arrives { equal((vec![false, true], vec![true, true])) }
        }
        when it_meets_three {
            let count = 3_usize;
            to lets_them_go_once_the_last_arrives {
                equal((vec![false, false, true], vec![true, true, true]))
            }
        }
    }

    expect(running_async_passes()) as an_async_step_whose_action_runs {
        to runs_it_once_without_waiting { equal((1, [true, true])) }
    }

    expect(observed_passes(watched)) as an_observed_place {
        when it_is_watched_before_the_passes {
            let watched = Watched::BeforeThePasses;
            to counts_each_pass_and_keeps_its_line { equal((2, vec!["a line".to_owned()])) }
        }
        when it_is_watched_only_after_the_passes {
            let watched = Watched::AfterThePasses;
            to records_none_of_them { equal((0, Vec::<String>::new())) }
        }
    }

    expect(unreached_action(kind, end)) as an_unreached_checkpoint {
        let kind = Kind::Blocking;
        let end = GuardEnd::Dropped;
        to releases_its_action_when_the_guard_drops { equal((true, false)) }
        when the_guard_drops_during_an_unwind {
            let end = GuardEnd::DroppedDuringAnUnwind;
            to releases_its_action_when_the_guard_drops { equal((true, false)) }
        }
        when it_is_armed_at_an_async_step {
            let kind = Kind::Async;
            to releases_its_action_when_the_guard_drops { equal((true, false)) }
            when the_guard_drops_during_an_unwind {
                let end = GuardEnd::DroppedDuringAnUnwind;
                to releases_its_action_when_the_guard_drops { equal((true, false)) }
            }
        }
    }

    expect(disarmed_meeting()) as a_meeting_disarmed_while_a_pass_waits {
        to lets_the_pass_go { equal((false, true)) }
    }

    expect(unarmed_passes()) as a_step_nobody_armed {
        to passes_through { equal((Ok(()), true)) }
    }

    expect(ordered_actions(kind, armed, passed)) as two_actions_armed_at_one_step {
        let kind = Kind::Blocking;
        let armed = 0_usize;
        let passed = 0_usize;
        to run_in_the_order_they_were_armed { equal(vec![1, 2]) }
        when the_passes_are_for_another_key {
            let passed = 1_usize;
            to run_none_of_them { equal(Vec::<usize>::new()) }
        }
        when the_step_is_an_async_step {
            let kind = Kind::Async;
            to run_in_the_order_they_were_armed { equal(vec![1, 2]) }
            when the_passes_are_for_another_key {
                let passed = 1_usize;
                to run_none_of_them { equal(Vec::<usize>::new()) }
            }
        }
    }
}
