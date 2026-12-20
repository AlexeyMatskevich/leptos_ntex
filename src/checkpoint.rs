//! Places in the steps of the library where a specification holds, fails or
//! runs code, or counts the passes.
//!
//! A place is a value of one of three kinds, each with its own actions and
//! its own call in the library: a [`BlockingStep`] is passed with
//! [`blocking`] and takes a [`BlockingAction`]; an [`AsyncStep`] is passed
//! with [`suspended`] and takes an [`AsyncAction`]; an [`Observed`] place is
//! passed with [`observed`] or [`noted`], which take no action, and is read
//! through a [`Watch`]. A step at which nothing is armed for the [`Key`] of
//! the pass is passed through.
//!
//! Call a place from the library in one statement under `#[cfg(test)]`.
//! One registry keeps the actions and watches of the process by place and
//! key: derive the key of a leaf from what the leaf alone owns, its
//! temporary root or a value it holds.

use std::{
    any::Any,
    collections::{HashMap, VecDeque},
    future::poll_fn,
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    task::{Poll, Waker},
};

use crate::tests::support::gate::Pass;

/// What identifies one use of a place.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// A path of the file system, as the library spells it at the place, or
    /// the path of a server function.
    Path(PathBuf),
    /// The address of a value, as [`Key::address`] takes it.
    Address(usize),
    /// The object of a file, as [`crate::platform::object`] and
    /// [`crate::platform::capability_object`] read it.
    Object(crate::platform::Object),
}

impl Key {
    pub(crate) fn path(path: &Path) -> Self {
        Self::Path(path.to_path_buf())
    }

    /// The address of `value`; to watch a value in an [`Arc`] by it, use
    /// [`watch_of`].
    pub(crate) fn address<T>(value: &T) -> Self {
        Self::Address(std::ptr::from_ref(value).addr())
    }
}

/// A synchronous step of the library: on the blocking pool, or in a
/// synchronous function that returns [`io::Result`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BlockingStep {
    /// A read of a stored page and its metadata starts.
    ReadStarting,
    /// A read that found no publication lock opens the HTML of the page for
    /// the first time next.
    LocklessReadStarted,
    /// A read that found no publication lock opened the HTML of the page for
    /// the first time, and opens its metadata next.
    LocklessHtmlPinned,
    /// A read that holds the publication lock of the directory of its page
    /// opened the HTML of the page, and opens its metadata next.
    LockedHtmlPinned,
    /// A read opened the HTML of the page and found no metadata of it.
    LegacyClassified,
    /// A read that found no publication lock, and did not find the HTML
    /// without metadata, made its first attempt to open and parse the pair,
    /// whatever its outcome; it looks for the lock again next.
    LocklessSnapshotValidated,
    /// A publication is about to compute the digest of its HTML.
    DigestStarting,
    /// A publication committed its metadata and has not renamed its HTML.
    MetadataCommitted,
    /// A step of a publication starts; an error of the action is the error
    /// of the step, and [`crate::static_routes::PublicationStep`] says what
    /// the publication does with it.
    Publication(crate::static_routes::PublicationStep),
    /// A publication renamed both files of its pair, and opens them again
    /// next, to record the pair in the memory of verified pairs.
    PairRecording,
    /// [`FileLock::acquire`] found its file held by another holder in a
    /// mode that excludes its own, and waits for the release next; the key
    /// is the [`Key::Object`] of the file.
    ///
    /// [`FileLock::acquire`]: crate::fs_boundary::FileLock::acquire
    LockContended,
    /// A [`FileLock`] unlocks its file next, when it is dropped or gives its
    /// file up; the key is the [`Key::Object`] of the file. An error of the
    /// action is the error of the unlock, and the file stays locked.
    ///
    /// [`FileLock`]: crate::fs_boundary::FileLock
    LockReleasing,
    /// The open of a file of the site or of its package directory, for a
    /// request to the file fallback or to the package route, starts.
    AssetOpening,
    /// `Located::open` in `files::opened_for_response` opened a file, and
    /// `static_routes::pairing` of that file comes next; the key is the path
    /// of the file under the canonical path of the directory that the route
    /// serves.
    AssetChosen,
    /// The installation of a static policy took its site root and its
    /// installation lease, and opens the storage of the policy next.
    PolicyStorageOpening,
    /// A binding of a static policy takes the lock of the policy state of a
    /// runtime next; the key is the [`Key::address`] of the runtime.
    PolicyRuntimeLocking,
    /// `SiteRoot::of_with` found no root for its path and the directory of
    /// the path exists, or `Place::make` made the directory of its place;
    /// the directory is opened next.
    SiteRootOpening,
    /// The open of [`Opened::regular`] or [`Located::open`] failed, and its
    /// error is classified next; the key is the [`Key::address`] of the
    /// directory capability that the entry is opened through.
    ///
    /// [`Opened::regular`]: crate::fs_boundary::Opened::regular
    /// [`Located::open`]: crate::fs_boundary::Located::open
    OpenFailed,
    /// `Directory::locate` or `Directory::sibling` found a regular file and
    /// hands it on next; the key is the path that it was given, under the
    /// canonical path of the directory. An error of the action is one of
    /// the locate.
    EntryLocated,
    /// [`crate::platform::stored_entry_name`] looked its entry up, and lists
    /// the directory of the entry next; the key is the [`Key::Object`] of
    /// the directory.
    EntryLookedUp,
    /// [`crate::platform::stored_entry_name`] waits next for the listing of
    /// its directory that another call holds; the key is as above.
    ListingAwaited,
    /// A step of the inventory of a site root on an entry that the listing
    /// of its directory named starts; the key is the name of the entry as
    /// that listing gives it.
    Inventory(InventoryStep),
}

/// A step of the inventory of a site root on one entry, in the order of
/// the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InventoryStep {
    /// The status of the entry is looked up by its name.
    Status,
    /// The entry, whose status is a directory, is opened as a directory by
    /// its name.
    Open,
    /// The listing of the opened directory, whose control file the scan has
    /// probed, is opened.
    Listing,
}

/// What a [`BlockingStep`] does when it is passed.
pub(crate) enum BlockingAction {
    /// Blocks the calling thread until the gate of the pass opens.
    Hold(Pass),
    /// Returns the error that [`failure`] makes of this kind.
    Fail(io::ErrorKind),
    /// Runs once in place of the pause and returns what it returns.
    Run(Box<dyn FnOnce() -> io::Result<()> + Send>),
}

/// An await point of the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AsyncStep {
    /// A request found the stored page absent or damaged, and asks for
    /// its render next.
    CacheMissed,
    /// A caller started or joined the static work of its page, and awaits
    /// the outcome of the work next.
    Admitted,
    /// A request is about to read the page that its render published.
    ArtifactReopening,
    /// The render of a generation returned a page, and its task publishes
    /// the page next.
    RenderReturned,
}

/// What an [`AsyncStep`] does when it is passed.
pub(crate) enum AsyncAction {
    /// Waits until the gate of the pass opens.
    Hold(Pass),
    /// Waits until this many passes arrived, then lets them all go.
    Meet(usize),
    /// Runs once in place of the pause.
    Run(Box<dyn FnOnce() + Send>),
}

/// A place whose passes a [`Watch`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Observed {
    /// A read of a stored page parsed the metadata of its pair, which no
    /// entry of the cache of verified pairs answered, and checks the pair
    /// next.
    DigestVerified,
    /// A static runtime hands a report to [`crate::diag::report`] next; the
    /// line of the pass is the text of the report.
    Reported,
    /// The control file of static storage is looked for in a directory
    /// that is named by its path; the key is that path.
    ControlProbedByPath,
    /// A route of `file_and_error_handler*` or `site_pkg_dir_service` hands
    /// the report of a lookup of a file that failed to
    /// [`crate::diag::report`] next; the key is the directory that the route
    /// serves, as its options spell it, and the line of the pass is the text
    /// of the report.
    FileUnserved,
    /// A publication renamed both files of its page and hands the report
    /// that the sync of the directory of the page failed to
    /// [`crate::diag::report`] next; the key is the path of the page file.
    DirectoryUnsynced,
    /// An inventory of the entries below a site root starts; the key is the
    /// [`Key::Object`] of the directory of the site root.
    InventoryTaken,
    /// A listing of a directory, for its case rule or for the stored
    /// spelling of an entry of it, starts; the key is the [`Key::Object`] of
    /// the directory.
    DirectoryListed,
    /// The listing of a directory for its case rule hands out the name of
    /// an entry; the key is the [`Key::Object`] of the directory.
    CaseRuleNameRead,
    /// A reading of the case rule of a directory looks up an entry of it by
    /// name; the key is the [`Key::Object`] of the directory.
    CaseRuleEntryLookedUp,
    /// The registry of server functions hands the report that an entry of
    /// another function replaced an entry to [`crate::diag::report`] next;
    /// the key is the path of the entry, and the line of the pass is the
    /// text of the report.
    ServerFnDisplaced,
    /// A locate below a [`crate::fs_boundary::Directory`] opened the
    /// directory of its entry; the key is the [`Key::address`] of that
    /// `Directory`.
    DirectoryOpened,
    /// A read of a stored page opened the publication lock of the directory
    /// of its page by its name; the key is the [`Key::address`] of the
    /// [`crate::fs_boundary::Directory`] of the site root.
    LockEntryOpened,
    /// [`crate::fs_boundary::Anchor::entry`] looks an entry that the adapter
    /// names beside pages up by its name; the key is the [`Key::Object`] of
    /// the directory capability that it is looked up through, or the path of
    /// the directory that names it, and the line of the pass is the name.
    LockEntryLookedUp,
}

/// The error of a step that a fixture makes fail: of `kind`, with a text
/// that differs from the text of an error made of a kind alone, so that a
/// leaf tells this error from one rebuilt from its kind.
pub(crate) fn failure(kind: io::ErrorKind) -> io::Error {
    io::Error::new(kind, "a failure armed at a step")
}

/// Passes `step` for `key`: runs the first action armed there, if any.
///
/// # Errors
///
/// The error of a [`BlockingAction::Fail`] or [`BlockingAction::Run`].
pub(crate) fn blocking(step: BlockingStep, key: Key) -> io::Result<()> {
    match take(Place::Blocking(step), key) {
        None => Ok(()),
        Some(Action::Blocking(BlockingAction::Hold(pass))) => {
            pass.through_blocking();
            Ok(())
        }
        Some(Action::Blocking(BlockingAction::Fail(kind))) => Err(failure(kind)),
        Some(Action::Blocking(BlockingAction::Run(run))) => run(),
        Some(Action::Async(_)) => unreachable!("an async action is armed only at an async step"),
    }
}

/// [`blocking`] when `condition` holds; otherwise it returns `Ok(())` and
/// leaves the action armed there to a later pass.
///
/// # Errors
///
/// As [`blocking`].
pub(crate) fn blocking_when(condition: bool, step: BlockingStep, key: Key) -> io::Result<()> {
    if condition {
        blocking(step, key)
    } else {
        Ok(())
    }
}

/// Passes `step` for `key`: runs or awaits the first action armed there, if
/// any. Without an action, or with a [`AsyncAction::Run`], it completes in
/// its first poll.
pub(crate) async fn suspended(step: AsyncStep, key: Key) {
    match take(Place::Async(step), key) {
        None => {}
        Some(Action::Async(Armable::Hold(pass))) => pass.through().await,
        Some(Action::Async(Armable::Meeting(meeting))) => meeting.attend().await,
        Some(Action::Async(Armable::Run(run))) => run(),
        Some(Action::Blocking(_)) => {
            unreachable!("a blocking action is armed only at a blocking step")
        }
    }
}

/// Passes `point` for `key`; a [`Watch`] of them counts the pass.
pub(crate) fn observed(point: Observed, key: Key) {
    record(point, key, None::<fn() -> String>);
}

/// [`observed`] for the [`Key::Object`] of `dir`, when its status gives
/// one.
pub(crate) fn observed_directory(point: Observed, dir: &cap_std::fs::Dir) {
    if let Some(object) = dir
        .dir_metadata()
        .ok()
        .as_ref()
        .and_then(crate::platform::capability_object)
    {
        observed(point, Key::Object(object));
    }
}

/// [`observed`], with the line that `note` makes as the line of the pass.
pub(crate) fn noted(point: Observed, key: Key, note: impl FnOnce() -> String) {
    record(point, key, Some(note));
}

/// Counts the passes of one place and key from its creation on, and keeps
/// their lines.
pub(crate) struct Watch {
    id: u64,
    point: Observed,
    key: Key,
    passes: Passes,
    _allocation: Option<Box<dyn Any + Send + Sync>>,
}

/// Watches `point` for `key`.
pub(crate) fn watch(point: Observed, key: Key) -> Watch {
    let passes = Arc::default();
    let mut registry = registry();
    let id = registry.id();
    registry
        .watches
        .entry((point, key.clone()))
        .or_default()
        .push((id, Arc::clone(&passes)));
    Watch {
        id,
        point,
        key,
        passes,
        _allocation: None,
    }
}

/// Watches `point` for the [`Key::address`] of the value in `value`, and
/// holds a [`Weak`](std::sync::Weak) of `value` while the watch lives; the
/// documentation of `Weak` says what it keeps of the allocation.
pub(crate) fn watch_of<T: Send + Sync + 'static>(point: Observed, value: &Arc<T>) -> Watch {
    let mut watch = watch(point, Key::address(&**value));
    watch._allocation = Some(Box::new(Arc::downgrade(value)) as Box<dyn Any + Send + Sync>);
    watch
}

impl Watch {
    /// The passes recorded so far.
    pub(crate) fn passes(&self) -> u64 {
        lock(&self.passes).len() as u64
    }

    /// The lines of the passes recorded so far, in order.
    pub(crate) fn notes(&self) -> Vec<String> {
        lock(&self.passes).iter().flatten().cloned().collect()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut registry = registry();
        let place = (self.point, self.key.clone());
        if let Some(watches) = registry.watches.get_mut(&place) {
            watches.retain(|(id, _)| *id != self.id);
            if watches.is_empty() {
                registry.watches.remove(&place);
            }
        }
    }
}

/// An action armed at a place for a key. Dropping it removes the action
/// when no pass took it, also in a drop during an unwind; a meeting that
/// waits is let go.
#[must_use = "the action is disarmed when the guard drops"]
pub(crate) struct Armed {
    id: u64,
    place: Place,
    key: Key,
}

/// Arms `action` at `step` for `key`, after the actions armed there before.
pub(crate) fn arm_blocking(step: BlockingStep, key: Key, action: BlockingAction) -> Armed {
    arm(Place::Blocking(step), key, Action::Blocking(action))
}

/// Arms `action` at `step` for `key`, after the actions armed there before.
pub(crate) fn arm_async(step: AsyncStep, key: Key, action: AsyncAction) -> Armed {
    let action = match action {
        AsyncAction::Hold(pass) => Armable::Hold(pass),
        AsyncAction::Meet(count) => Armable::Meeting(Arc::new(Meeting::new(count))),
        AsyncAction::Run(run) => Armable::Run(run),
    };
    arm(Place::Async(step), key, Action::Async(action))
}

impl Drop for Armed {
    fn drop(&mut self) {
        let removed = {
            let mut registry = registry();
            let place = (self.place, self.key.clone());
            let removed = registry.actions.get_mut(&place).and_then(|queue| {
                let index = queue.iter().position(|(id, _)| *id == self.id)?;
                queue.remove(index)
            });
            if registry.actions.get(&place).is_some_and(VecDeque::is_empty) {
                registry.actions.remove(&place);
            }
            removed
        };
        if let Some((_, Action::Async(Armable::Meeting(meeting)))) = &removed {
            meeting.release();
        }
        drop(removed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Place {
    Blocking(BlockingStep),
    Async(AsyncStep),
}

enum Action {
    Blocking(BlockingAction),
    Async(Armable),
}

/// An [`AsyncAction`] as the registry keeps it.
enum Armable {
    Hold(Pass),
    Meeting(Arc<Meeting>),
    Run(Box<dyn FnOnce() + Send>),
}

/// The state of one [`AsyncAction::Meet`].
struct Meeting {
    count: usize,
    state: Mutex<MeetingState>,
}

#[derive(Default)]
struct MeetingState {
    arrived: usize,
    released: bool,
    waiting: Vec<Waker>,
}

impl Meeting {
    fn new(count: usize) -> Self {
        Self {
            count,
            state: Mutex::default(),
        }
    }

    /// Counts one participant; whether it is the last one.
    fn arrive(&self) -> bool {
        let mut state = lock(&self.state);
        state.arrived += 1;
        state.arrived >= self.count
    }

    /// Waits until the meeting lets its participants go.
    async fn attend(&self) {
        poll_fn(|cx| {
            let mut state = lock(&self.state);
            if state.released {
                Poll::Ready(())
            } else {
                state.waiting.push(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    fn release(&self) {
        let waiting = {
            let mut state = lock(&self.state);
            state.released = true;
            std::mem::take(&mut state.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }
}

/// The passes that one [`Watch`] recorded: the line of each, if it has one.
type Passes = Arc<Mutex<Vec<Option<String>>>>;

#[derive(Default)]
struct Registry {
    next: u64,
    actions: HashMap<(Place, Key), VecDeque<(u64, Action)>>,
    watches: HashMap<(Observed, Key), Vec<(u64, Passes)>>,
}

impl Registry {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);
    lock(&REGISTRY)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn arm(place: Place, key: Key, action: Action) -> Armed {
    let mut registry = registry();
    let id = registry.id();
    registry
        .actions
        .entry((place, key.clone()))
        .or_default()
        .push_back((id, action));
    Armed { id, place, key }
}

/// The action that a pass of `place` for `key` takes: the first armed one,
/// removed from the registry, except a meeting, which stays armed until its
/// last participant arrives.
fn take(place: Place, key: Key) -> Option<Action> {
    let mut registry = registry();
    let entry = (place, key);
    let queue = registry.actions.get_mut(&entry)?;
    let (action, complete) =
        if let Some((_, Action::Async(Armable::Meeting(meeting)))) = queue.front() {
            let meeting = Arc::clone(meeting);
            let complete = meeting.arrive();
            if complete {
                queue.pop_front();
            }
            (Action::Async(Armable::Meeting(meeting)), complete)
        } else {
            (queue.pop_front()?.1, false)
        };
    if queue.is_empty() {
        registry.actions.remove(&entry);
    }
    drop(registry);
    if let (Action::Async(Armable::Meeting(meeting)), true) = (&action, complete) {
        meeting.release();
    }
    Some(action)
}

fn record(point: Observed, key: Key, note: Option<impl FnOnce() -> String>) {
    let watches = registry().watches.get(&(point, key)).cloned();
    let Some(watches) = watches else {
        return;
    };
    let note = note.map(|note| note());
    for (_, passes) in watches {
        lock(&passes).push(note.clone());
    }
}

#[path = "checkpoint_specs.rs"]
mod specs;
