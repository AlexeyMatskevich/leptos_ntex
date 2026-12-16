#![allow(
    clippy::disallowed_macros,
    reason = "an allow on a function does not reach the use of an attribute macro on it; the System::build and block_on of each expansion stay disallowed, and the function under the macro allows them with a reason"
)]

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::{Request, RequestAccessError as AccessError, RequestRuntime, RequestScope};
use lets_expect::*;
use ntex::web::test::TestRequest;
use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    thread::{self, ThreadId},
};
use support::process;

/// `RequestScope` is not `Send`: if it were, both implementations would
/// apply to it and the marker could not be inferred.
const _: fn() = || {
    trait Probe<Marker> {
        fn probe() {}
    }
    impl<T> Probe<()> for T {}
    impl<T: Send> Probe<u8> for T {}
    <RequestScope as Probe<_>>::probe();
};

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<ThreadId>>>);
impl Seen {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    fn all_on(&self, origin: ThreadId) -> bool {
        self.0.lock().unwrap().iter().all(|id| *id == origin)
    }
}
struct NativeDrop {
    seen: Seen,
    panic: bool,
    read: Option<Request>,
}
impl Drop for NativeDrop {
    fn drop(&mut self) {
        if let Some(request) = &self.read {
            assert_eq!(
                request.with(|native| native.path().to_owned()),
                Ok("/managed".to_owned())
            );
        }
        self.seen.0.lock().unwrap().push(thread::current().id());
        assert!(!self.panic, "controlled native destructor panic");
    }
}
fn native(seen: &Seen) -> ntex::web::HttpRequest {
    let native = TestRequest::with_uri("/managed")
        .header("authorization", "secret-session-value")
        .to_http_request();
    native.extensions_mut().insert(NativeDrop {
        seen: seen.clone(),
        panic: false,
        read: None,
    });
    native
}
fn request(seen: &Seen) -> Request {
    let native = native(seen);
    Request::new(&native)
}
/// The request scope of the thread that creates a request.
#[derive(Clone, Copy)]
enum ScopeHere {
    /// A scope is open on this thread.
    Open,
    /// No scope was opened on this thread.
    NeverOpened,
    /// A scope was opened on this thread and has closed.
    Closed,
    /// A scope is open on another thread only.
    OnAnotherThread,
}
/// Creates a request with `Request::try_new` on this thread and reads its path.
fn created() -> Result<String, AccessError> {
    let native = TestRequest::with_uri("/managed").to_http_request();
    Request::try_new(&native).and_then(|request| request.with(|native| native.path().to_owned()))
}
fn creation(here: ScopeHere) -> Result<String, AccessError> {
    match here {
        ScopeHere::Open => {
            let _scope = RequestScope::new();
            created()
        }
        ScopeHere::NeverOpened => created(),
        ScopeHere::Closed => {
            drop(RequestScope::new());
            created()
        }
        ScopeHere::OnAnotherThread => {
            let _scope = RequestScope::new();
            assert_eq!(
                created(),
                Ok("/managed".to_owned()),
                "the scope of the leaf is open on its own thread"
            );
            thread::spawn(created).join().unwrap()
        }
    }
}
/// The text of a panic payload; a payload that is not text is described.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a payload that is not text".to_owned())
}
/// The text of the panic of `Request::new` on a thread without a scope;
/// `None` when it returned.
fn missing_convenience() -> Option<String> {
    let native = TestRequest::default().to_http_request();
    support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(Request::new(&native))))
    })
    .err()
    .map(|payload| panic_text(&*payload))
}
/// Passes when a panic happened and its text names `method`.
fn name_the_method(method: &'static str) -> impl Fn(&Option<String>) -> AssertionResult {
    move |text| match text {
        Some(text) if text.contains(method) => Ok(()),
        Some(text) => Err(AssertionError::new(vec![format!(
            "the panic {text:?} does not name {method}"
        )])),
        None => Err(AssertionError::new(vec![format!(
            "the call returned; expected a panic that names {method}"
        )])),
    }
}
fn access(closed: bool, foreign: bool) -> Result<String, AccessError> {
    let scope = RequestScope::new();
    let request = request(&Seen::default());
    let _scope = (!closed).then_some(scope);
    if foreign {
        thread::spawn(move || request.with(|native| native.path().to_owned()))
            .join()
            .unwrap()
    } else {
        request.with(|native| native.path().to_owned())
    }
}
/// What the last holder of a native request shows: a handle of the request,
/// or the native request that a transfer returned.
#[derive(Debug, PartialEq)]
struct LastHolder {
    /// The native requests destroyed before the last holder dropped.
    destroyed_before_its_drop: usize,
    /// The path that the last holder reads.
    path: String,
    /// The native requests destroyed after it dropped.
    destroyed_after_its_drop: usize,
    /// Whether each was destroyed on its origin.
    on_origin: bool,
}
fn clone_ownership(foreign: bool) -> LastHolder {
    let _scope = RequestScope::new();
    let seen = Seen::default();
    let origin = thread::current().id();
    let first = request(&seen);
    let last = if foreign {
        thread::spawn(move || first.clone()).join().unwrap()
    } else {
        let last = first.clone();
        drop(first);
        last
    };
    let before = seen.count();
    let value = last.with(|native| native.path().to_owned()).unwrap();
    drop(last);
    LastHolder {
        destroyed_before_its_drop: before,
        path: value,
        destroyed_after_its_drop: seen.count(),
        on_origin: seen.all_on(origin),
    }
}
#[derive(Clone, Copy)]
enum Retirement {
    Origin,
    Foreign,
    Closed,
    Repeated,
    /// The last handle drops on another thread, then the scope closes
    /// without a collection.
    ForeignThenClosed,
    /// Three requests drop on another thread before one collection.
    SeveralForeign,
    /// One request drops on another thread while another one is held.
    ForeignBesideAHeld,
    /// The scope closes, then the last handle drops on its origin.
    ClosedThenOrigin,
}
/// What the retirement of requests shows.
#[derive(Debug, PartialEq)]
struct Retired {
    /// The native requests destroyed before the last step of the case: a
    /// collection, the close of the scope after a drop on another thread, or
    /// the drop of the last handle after the close.
    destroyed_before_the_last_step: usize,
    /// What `RequestScope::collect` returned; 0 where the case makes no
    /// collection.
    collected: usize,
    /// The native requests destroyed at the end.
    destroyed: usize,
    /// Whether each was destroyed on its origin.
    on_origin: bool,
}
fn retirement(mode: Retirement) -> Retired {
    let scope = RequestScope::new();
    let seen = Seen::default();
    let origin = thread::current().id();
    match mode {
        Retirement::Origin => {
            drop(request(&seen));
            Retired {
                destroyed_before_the_last_step: seen.count(),
                collected: scope.collect(),
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::Foreign => {
            let request = request(&seen);
            thread::spawn(move || drop(request)).join().unwrap();
            let before = seen.count();
            Retired {
                destroyed_before_the_last_step: before,
                collected: scope.collect(),
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::Closed => {
            let request = request(&seen);
            drop(scope);
            let before = seen.count();
            thread::spawn(move || drop(request)).join().unwrap();
            Retired {
                destroyed_before_the_last_step: before,
                collected: 0,
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::Repeated => {
            for _ in 0..64 {
                drop(request(&seen));
            }
            Retired {
                destroyed_before_the_last_step: seen.count(),
                collected: scope.collect(),
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::ForeignThenClosed => {
            let request = request(&seen);
            thread::spawn(move || drop(request)).join().unwrap();
            let before = seen.count();
            drop(scope);
            Retired {
                destroyed_before_the_last_step: before,
                collected: 0,
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::SeveralForeign => {
            let requests: Vec<_> = (0..3).map(|_| request(&seen)).collect();
            thread::spawn(move || drop(requests)).join().unwrap();
            let before = seen.count();
            Retired {
                destroyed_before_the_last_step: before,
                collected: scope.collect(),
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
        Retirement::ForeignBesideAHeld => {
            let held = request(&seen);
            let retired = request(&seen);
            thread::spawn(move || drop(retired)).join().unwrap();
            let before = seen.count();
            let observed = Retired {
                destroyed_before_the_last_step: before,
                collected: scope.collect(),
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            };
            drop(held);
            observed
        }
        Retirement::ClosedThenOrigin => {
            let request = request(&seen);
            drop(scope);
            let before = seen.count();
            drop(request);
            Retired {
                destroyed_before_the_last_step: before,
                collected: 0,
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Transfer {
    Fallible,
    Convenience,
    Callback,
}
fn transfer(mode: Transfer) -> LastHolder {
    let scope = RequestScope::new();
    let seen = Seen::default();
    let origin = thread::current().id();
    let request = request(&seen);
    let native = match mode {
        Transfer::Fallible => request.try_into_inner().unwrap(),
        Transfer::Convenience => request.into_inner(),
        Transfer::Callback => request.with(ntex::web::HttpRequest::clone).unwrap(),
    };
    drop(scope);
    let before = seen.count();
    let path = native.path().to_owned();
    drop(native);
    LastHolder {
        destroyed_before_its_drop: before,
        path,
        destroyed_after_its_drop: seen.count(),
        on_origin: seen.all_on(origin),
    }
}
/// What each handle of a request reads when one clone is transferred
/// while another clone is held.
#[derive(Debug, PartialEq)]
struct BesideAnotherClone {
    /// The path of the native request that `try_into_inner` returned.
    transferred: Result<String, AccessError>,
    /// The path that the other clone reads after the transfer.
    other: Result<String, AccessError>,
}
/// Transfers one clone of a handle with `try_into_inner` while another clone
/// is held, and reports what both of them read.
fn transfer_beside_another_clone() -> BesideAnotherClone {
    let _scope = RequestScope::new();
    let request = request(&Seen::default());
    let other = request.clone();
    let transferred = request.try_into_inner();
    let other = other.with(|native| native.path().to_owned());
    BesideAnotherClone {
        transferred: transferred.map(|native| native.path().to_owned()),
        other,
    }
}
fn failed_transfer(closed: bool, foreign: bool) -> Result<(), AccessError> {
    let scope = RequestScope::new();
    let request = request(&Seen::default());
    let _scope = (!closed).then_some(scope);
    if foreign {
        thread::spawn(move || request.try_into_inner().map(drop))
            .join()
            .unwrap()
    } else {
        request.try_into_inner().map(drop)
    }
}
/// The text of the panic of `Request::into_inner` after the scope closed
/// when `closed`, on another thread when `foreign`; `None` when it returned.
fn refused_into_inner(closed: bool, foreign: bool) -> Option<String> {
    let scope = RequestScope::new();
    let request = request(&Seen::default());
    let _scope = (!closed).then_some(scope);
    let refused = if foreign {
        thread::spawn(move || {
            support::panics::quiet_until_the_thread_ends();
            drop(request.into_inner());
        })
        .join()
    } else {
        support::panics::quiet(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(request.into_inner())))
        })
    };
    refused.err().map(|payload| panic_text(&*payload))
}
/// What the close of one of two nested scopes shows.
#[derive(Debug, PartialEq)]
struct NestedClose {
    /// The native requests of the scope that closed first destroyed at the
    /// end.
    destroyed_of_the_first_to_close: usize,
    /// The native requests of the other scope destroyed at the end, with the
    /// one created between the two closes.
    destroyed_of_the_other: usize,
    /// Whether a request of the scope that closed first reports an error
    /// after that close.
    first_to_close_refuses: bool,
    /// Whether a request of the other scope still reads after that close.
    other_reads: bool,
}
fn nesting(parent_first: bool) -> NestedClose {
    let parent = RequestScope::new();
    let parent_seen = Seen::default();
    let parent_request = request(&parent_seen);
    let child = RequestScope::new();
    let child_seen = Seen::default();
    let child_request = request(&child_seen);
    if parent_first {
        drop(parent);
        let later = request(&child_seen);
        let parent_closed = parent_request.with(|_| ()).is_err();
        let child_open = child_request.with(|_| ()).is_ok();
        drop(child);
        drop(later);
        NestedClose {
            destroyed_of_the_first_to_close: parent_seen.count(),
            destroyed_of_the_other: child_seen.count(),
            first_to_close_refuses: parent_closed,
            other_reads: child_open,
        }
    } else {
        drop(child);
        let later = request(&parent_seen);
        let child_closed = child_request.with(|_| ()).is_err();
        let parent_open = parent_request.with(|_| ()).is_ok();
        drop(parent);
        drop(later);
        NestedClose {
            destroyed_of_the_first_to_close: child_seen.count(),
            destroyed_of_the_other: parent_seen.count(),
            first_to_close_refuses: child_closed,
            other_reads: parent_open,
        }
    }
}
fn recursive_read() -> Result<Result<String, AccessError>, AccessError> {
    let _scope = RequestScope::new();
    let request = request(&Seen::default());
    request.with(|_| request.with(|native| native.path().to_owned()))
}
/// What a callback of `with` that closes the scope of its request shows.
#[derive(Debug, PartialEq)]
struct ClosedInTheCallback {
    /// The path that the callback reads after the close.
    path: String,
    /// The native requests destroyed before the callback returned.
    destroyed_during_the_callback: usize,
    /// The native requests destroyed after it returned.
    destroyed_after_it: usize,
    /// What an access to the request gives after the callback.
    access_afterwards: Result<(), AccessError>,
}
fn close_in_callback() -> ClosedInTheCallback {
    let scope = RequestScope::new();
    let seen = Seen::default();
    let request = request(&seen);
    let (path, during) = request
        .with(|native| {
            drop(scope);
            (native.path().to_owned(), seen.count())
        })
        .unwrap();
    ClosedInTheCallback {
        path,
        destroyed_during_the_callback: during,
        destroyed_after_it: seen.count(),
        access_afterwards: request.with(|_| ()),
    }
}
/// What a request shows after a callback of `with` panicked.
#[derive(Debug, PartialEq)]
struct AfterACallbackPanic {
    /// Whether the panic reached the caller of `with`.
    panicked: bool,
    /// The path that the request reads afterwards.
    path: String,
    /// The native requests destroyed once its handle dropped.
    destroyed: usize,
}
fn callback_panic() -> AfterACallbackPanic {
    let _scope = RequestScope::new();
    let seen = Seen::default();
    let request = request(&seen);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        request.with(|_| panic!("controlled callback panic"))
    }))
    .is_err();
    let path = request.with(|native| native.path().to_owned()).unwrap();
    drop(request);
    AfterACallbackPanic {
        panicked: caught,
        path,
        destroyed: seen.count(),
    }
}
fn reentrant_destructor() -> (usize, String) {
    let _scope = RequestScope::new();
    let keeper = request(&Seen::default());
    let seen = Seen::default();
    let native = native(&seen);
    native
        .extensions_mut()
        .get_mut::<NativeDrop>()
        .unwrap()
        .read = Some(keeper.clone());
    let request = Request::new(&native);
    drop(native);
    drop(request);
    (
        seen.count(),
        keeper.with(|native| native.path().to_owned()).unwrap(),
    )
}
/// What the close of a scope whose first native destructor panics shows.
#[derive(Debug, PartialEq)]
struct AfterADestructorPanic {
    /// Whether a panic left the scope.
    panicked: bool,
    /// The native requests destroyed.
    destroyed: usize,
    /// Whether each handle of the scope reports it closed.
    every_handle_closed: bool,
}
fn destructor_panic(unwinding: bool) -> AfterADestructorPanic {
    let seen = Seen::default();
    let mut handles = Vec::new();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let scope = RequestScope::new();
        let first = native(&seen);
        first
            .extensions_mut()
            .get_mut::<NativeDrop>()
            .unwrap()
            .panic = true;
        handles.push(Request::new(&first));
        drop(first);
        handles.push(request(&seen));
        if unwinding {
            panic!("original unwind");
        }
        drop(scope);
    }))
    .is_err();
    AfterADestructorPanic {
        panicked: caught,
        destroyed: seen.count(),
        every_handle_closed: handles
            .iter()
            .all(|request| request.with(|_| ()) == Err(AccessError::Closed)),
    }
}
/// A native value whose destructor reads the path of another request and
/// records what it read.
struct ReadsWhenDropped {
    request: Request,
    read: Arc<Mutex<Vec<Result<String, AccessError>>>>,
}
impl Drop for ReadsWhenDropped {
    fn drop(&mut self) {
        let read = self.request.with(|native| native.path().to_owned());
        self.read.lock().unwrap().push(read);
    }
}
/// The cleanup of a scope that runs the destructors of native requests.
#[derive(Clone, Copy)]
enum ScopeCleanup {
    /// `RequestScope::collect` after the last handle dropped on another
    /// thread.
    Collection,
    /// The close of the scope.
    Close,
}
#[derive(Debug, PartialEq)]
struct Reads {
    /// What the destructors read, one entry per destructor that recorded.
    read: Vec<Result<String, AccessError>>,
    /// What the cleanup returned: the count of a collection, `None` for the
    /// close; `Err` with the text of a panic that left it.
    returned: Result<Option<usize>, String>,
}
/// Registers a request whose native destructor reads `other`.
fn reading(other: &Request, read: &Arc<Mutex<Vec<Result<String, AccessError>>>>) -> Request {
    let native = TestRequest::with_uri("/managed").to_http_request();
    native.extensions_mut().insert(ReadsWhenDropped {
        request: other.clone(),
        read: read.clone(),
    });
    Request::new(&native)
}
fn reading_destructor(cleanup: ScopeCleanup) -> Reads {
    let scope = RequestScope::new();
    let read = Arc::default();
    let returned = match cleanup {
        ScopeCleanup::Collection => {
            let keeper = request(&Seen::default());
            let reader = reading(&keeper, &read);
            thread::spawn(move || drop(reader)).join().unwrap();
            let collected = support::panics::quiet(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scope.collect()))
            });
            drop(keeper);
            collected.map(Some)
        }
        ScopeCleanup::Close => {
            let first = request(&Seen::default());
            let second = reading(&first, &read);
            // The native value of the first request reads the second; the
            // handles of both live on in the native values only.
            first
                .with(|native| {
                    native.extensions_mut().insert(ReadsWhenDropped {
                        request: second.clone(),
                        read: read.clone(),
                    })
                })
                .unwrap();
            drop((first, second));
            support::panics::quiet(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(scope)))
            })
            .map(|()| None)
        }
    };
    let read = std::mem::take(&mut *read.lock().unwrap());
    Reads {
        read,
        returned: returned.map_err(|payload| panic_text(&*payload)),
    }
}
/// The cleanup of a scope that runs a native destructor that panics.
#[derive(Clone, Copy)]
enum PanicCleanup {
    /// `RequestScope::collect` after the last handles dropped on another
    /// thread.
    Collection,
    /// The drop of the last handle on its origin.
    LastHandleOnOrigin,
}
#[derive(Debug, PartialEq)]
struct AfterAPanic {
    /// The text of the panic that left the cleanup; `None` when it returned.
    panic: Option<String>,
    aftermath: Aftermath,
}
#[derive(Debug, PartialEq)]
struct Aftermath {
    /// The native requests of the cleanup that were destroyed.
    destroyed: usize,
    /// Whether each was destroyed on the thread of the scope.
    on_origin: bool,
    /// What a request of the scope that is still held reads after the
    /// cleanup.
    kept: Result<String, AccessError>,
}
fn panicking_destructor(cleanup: PanicCleanup) -> AfterAPanic {
    let scope = RequestScope::new();
    let seen = Seen::default();
    let origin = thread::current().id();
    let keeper = request(&Seen::default());
    let native = TestRequest::with_uri("/managed").to_http_request();
    native
        .extensions_mut()
        .insert(PanicsWhenDropped(seen.clone()));
    let panicking = Request::new(&native);
    drop(native);
    let caught = match cleanup {
        PanicCleanup::Collection => {
            let plain = request(&seen);
            thread::spawn(move || drop((panicking, plain)))
                .join()
                .unwrap();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scope.collect())).err()
        }
        PanicCleanup::LastHandleOnOrigin => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(panicking))).err()
        }
    };
    AfterAPanic {
        panic: caught.map(|payload| panic_text(&*payload)),
        aftermath: Aftermath {
            destroyed: seen.count(),
            on_origin: seen.all_on(origin),
            kept: keeper.with(|native| native.path().to_owned()),
        },
    }
}
async fn yield_once() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}
/// How the application builds the System whose runner opens the request scope.
#[derive(Clone, Copy, Debug)]
enum Entry {
    /// `System::build().build(RequestRuntime::new(DefaultRuntime))`.
    Build,
    /// A function under `#[ntex::main(rt = leptos_ntex_unofficial::REQUEST_RUNTIME)]`.
    NtexMain,
}
/// What `fixture` gives for [`Entry::Build`] and then for
/// [`Entry::NtexMain`], or the first `Err`.
fn both<T>(fixture: impl Fn(Entry) -> Result<T, String>) -> Result<[T; 2], String> {
    Ok([fixture(Entry::Build)?, fixture(Entry::NtexMain)?])
}
/// Runs the future that `make` creates on a System that `entry` builds, on a
/// thread of its own, and returns what `then` makes on that thread of how the
/// run ended: the output of the future, or the panic that left it. `Err`
/// names `step` when that does not come within the step deadline; the leaf
/// waits for it outside the System, so the deadline does not depend on a
/// poll of the root future.
fn runtime<T, U, F>(
    step: &'static str,
    entry: Entry,
    make: impl FnOnce() -> F + Send + 'static,
    then: impl FnOnce(std::thread::Result<T>) -> U + Send + 'static,
) -> Result<U, String>
where
    T: 'static,
    U: Send + 'static,
    F: Future<Output = T> + 'static,
{
    support::blocking::answered(step, move || {
        then(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || match entry {
                Entry::Build => built(make()),
                Entry::NtexMain => under_ntex_main(make()),
            },
        )))
    })
}
/// The output of a run that returned; the panic of one that unwound,
/// resumed.
fn resumed<T>(ran: std::thread::Result<T>) -> T {
    ran.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
}
#[allow(
    clippy::disallowed_methods,
    reason = "the leaf observes the form Entry::Build in which the application builds its System, on the thread that runtime bounds"
)]
fn built<T: 'static>(future: impl Future<Output = T> + 'static) -> T {
    ntex::rt::System::build()
        .testing()
        .build(RequestRuntime::new(ntex::rt::DefaultRuntime))
        .block_on(future)
}
#[allow(
    clippy::disallowed_methods,
    reason = "the leaf observes the form Entry::NtexMain, which is this macro"
)]
#[ntex::main(rt = leptos_ntex_unofficial::REQUEST_RUNTIME)]
async fn under_ntex_main<T: 'static>(future: impl Future<Output = T> + 'static) -> T {
    future.await
}
/// [`request`] in the scope current on this thread, or `None` when no scope
/// is open there.
fn scoped(seen: &Seen) -> Option<Request> {
    Request::try_new(&native(seen)).ok()
}
/// Drops on another thread the last handle of a request while the root
/// future of a runtime runs; how many native requests were destroyed before
/// the root future returned and whether each on the thread of the runtime,
/// or `None` when no scope was open there. When the drop comes against a
/// `Pending` of the root future is not part of the case:
/// runtime_retirement_while_the_root_future_waits holds it.
/// The native requests destroyed under a runtime.
#[derive(Debug, PartialEq)]
struct Destructions {
    /// How many were destroyed.
    destroyed: usize,
    /// Whether each on the thread of the runtime.
    on_origin: bool,
}
fn runtime_retirement(entry: Entry) -> Result<Option<Destructions>, String> {
    runtime(
        "the runtime returns after its root future reads a drop on another thread",
        entry,
        || async move {
            let seen = Seen::default();
            let origin = thread::current().id();
            let request = scoped(&seen)?;
            let (sent, ready) = futures::channel::oneshot::channel();
            let foreign = thread::spawn(move || {
                drop(request);
                sent.send(()).unwrap();
            });
            ready.await.unwrap();
            yield_once().await;
            foreign.join().unwrap();
            Some(Destructions {
                destroyed: seen.count(),
                on_origin: seen.all_on(origin),
            })
        },
        resumed,
    )
}
/// A native value that records the thread of its destructor in `Seen`, and
/// then panics. The panic is resumed rather than raised, so it prints nothing
/// into the output of a leaf that fails.
struct PanicsWhenDropped(Seen);
impl Drop for PanicsWhenDropped {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().push(thread::current().id());
        std::panic::resume_unwind(Box::new("controlled native destructor panic"));
    }
}
/// Drops on another thread the last handle of a request whose native
/// destructor panics, while the root future of a runtime runs; whether the
/// native request was destroyed once, on the thread of the runtime, and
/// whether the runtime returned. When the drop comes against a `Pending` of
/// the root future is not part of the case, as in [`runtime_retirement`].
/// What the retirement of a native request whose destructor panics shows
/// under a runtime.
#[derive(Debug, PartialEq)]
struct RetiredWithAPanic {
    /// The native requests destroyed.
    destroyed: usize,
    /// Whether each on the thread of the runtime.
    on_origin: bool,
    /// Whether the runtime returned.
    runtime_returned: bool,
}
fn runtime_retirement_of_a_panicking_destructor(entry: Entry) -> Result<RetiredWithAPanic, String> {
    let seen = Seen::default();
    let observed = seen.clone();
    runtime(
        "the runtime returns after its root future reads a drop on another thread",
        entry,
        move || async move {
            let first = TestRequest::with_uri("/managed").to_http_request();
            first
                .extensions_mut()
                .insert(PanicsWhenDropped(observed.clone()));
            let Ok(request) = Request::try_new(&first) else {
                return;
            };
            drop(first);
            let (sent, ready) = futures::channel::oneshot::channel();
            let foreign = thread::spawn(move || {
                drop(request);
                sent.send(()).unwrap();
            });
            ready.await.unwrap();
            yield_once().await;
            foreign.join().unwrap();
        },
        move |ran| RetiredWithAPanic {
            destroyed: seen.count(),
            on_origin: seen.all_on(thread::current().id()),
            runtime_returned: ran.is_ok(),
        },
    )
}
/// What the end of a runtime shows of the request of its root future.
#[derive(Debug, PartialEq)]
struct RuntimeEnd {
    /// Whether the runtime unwound.
    unwound: bool,
    /// The native requests destroyed.
    destroyed: usize,
    /// Whether the handle that the root future kept reports its scope closed.
    handle_closed: bool,
}
fn runtime_close(entry: Entry, panic: bool) -> Result<RuntimeEnd, String> {
    let seen = Seen::default();
    let observed = seen.clone();
    let retained = Arc::new(Mutex::new(None));
    let retained_in_future = retained.clone();
    runtime(
        "the runtime returns or unwinds after its root future",
        entry,
        move || async move {
            let request = scoped(&observed);
            *retained_in_future.lock().unwrap() = request.clone();
            if panic {
                std::panic::resume_unwind(Box::new("controlled root panic"));
            }
            request
        },
        move |ran| {
            // The handle is read on its origin, the thread of the runtime.
            let closed = retained
                .lock()
                .unwrap()
                .take()
                .is_some_and(|retained| retained.with(|_| ()) == Err(AccessError::Closed));
            RuntimeEnd {
                unwound: ran.is_err(),
                destroyed: seen.count(),
                handle_closed: closed,
            }
        },
    )
}

/// What a request registered on a worker of a runtime shows.
#[derive(Debug, PartialEq)]
struct OnAWorker {
    /// The native requests destroyed once the worker stopped.
    destroyed: usize,
    /// Whether each on the thread of the worker.
    on_the_worker: bool,
    /// Whether the thread of the worker is another than that of the root
    /// future.
    worker_is_another_thread: bool,
}
fn worker_scope(entry: Entry) -> Result<Option<OnAWorker>, String> {
    runtime(
        "the runtime returns after its root future reads the request of a worker",
        entry,
        || async move {
            let seen = Seen::default();
            let observed = seen.clone();
            let parent = thread::current().id();
            let mut arbiter = ntex::rt::Arbiter::new();
            let (go, going) = futures::channel::oneshot::channel::<()>();
            let (sent, mut ready) = futures::channel::oneshot::channel();
            arbiter.handle().spawn(async move {
                let _ = going.await;
                let origin = thread::current().id();
                let request = scoped(&observed).map(|request| (request, origin));
                sent.send(request).unwrap();
                ntex::rt::Arbiter::current().stop();
            });
            // The worker answers once the root future has returned Pending
            // on its first wait for the answer.
            let mut go = Some(go);
            let request = poll_fn(|cx| {
                let answer = Pin::new(&mut ready).poll(cx);
                if let Some(go) = go.take() {
                    let _ = go.send(());
                }
                answer
            })
            .await
            .unwrap();
            arbiter.join().unwrap();
            let (request, origin) = request?;
            let result = OnAWorker {
                destroyed: seen.count(),
                on_the_worker: seen.all_on(origin),
                worker_is_another_thread: origin != parent,
            };
            drop(request);
            Some(result)
        },
        resumed,
    )
}
struct PendingToken {
    request: Request,
    started: Option<futures::channel::oneshot::Sender<()>>,
    external: futures::channel::oneshot::Receiver<()>,
}
impl Future for PendingToken {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        assert_eq!(
            self.request.with(|native| native.path().to_owned()),
            Ok("/managed".to_owned())
        );
        if let Some(started) = self.started.take() {
            started.send(()).unwrap();
        }
        Pin::new(&mut self.external).poll(cx).map(|_| ())
    }
}
fn pending_shutdown(entry: Entry) -> Result<Option<Destructions>, String> {
    let seen = Seen::default();
    let observed = seen.clone();
    let (external, receiver) = futures::channel::oneshot::channel();
    runtime(
        "the runtime returns after a task of its root future starts",
        entry,
        move || async move {
            let request = scoped(&observed)?;
            let (started, ready) = futures::channel::oneshot::channel();
            ntex::rt::spawn(PendingToken {
                request,
                started: Some(started),
                external: receiver,
            });
            ready.await.unwrap();
            Some(())
        },
        move |ran| {
            resumed(ran)?;
            drop(external);
            Some(Destructions {
                destroyed: seen.count(),
                on_origin: seen.all_on(thread::current().id()),
            })
        },
    )
}
/// When the last handle of the request of [`ControlledRoot`] drops on
/// another thread.
#[derive(Clone, Copy)]
enum DropWindow {
    /// Between the poll in which the root future gives out its request and
    /// the next poll.
    AfterPending,
    /// In the poll of the root future after that.
    DuringInnerPoll,
}
struct WakeCount(std::sync::atomic::AtomicUsize);
impl futures::task::ArcWake for WakeCount {
    fn wake_by_ref(arc: &Arc<Self>) {
        arc.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}
/// What [`ControlledRunner`] observed.
#[derive(Debug, PartialEq)]
struct Woken {
    /// The destructions before the last poll of the root future.
    destroyed_before_the_last_poll: usize,
    /// The wakes of the root before it.
    wakes_before_the_last_poll: usize,
    /// The destructions after it.
    destroyed_after_the_last_poll: usize,
    /// Whether each was on the thread of the runner.
    on_origin: bool,
}
struct WakeFixture {
    request: Mutex<Option<Request>>,
    seen: Seen,
    /// The root future gave out its request.
    given: AtomicBool,
    /// The handle of that request dropped on another thread.
    dropped: AtomicBool,
    result: Mutex<Option<Result<Woken, String>>>,
}
/// Drops on another thread the handle of the request that the root future
/// gave out.
fn drop_foreign(fixture: &WakeFixture) -> Result<(), String> {
    let request = fixture
        .request
        .lock()
        .unwrap()
        .take()
        .ok_or("the root future gave out no request")?;
    thread::spawn(move || drop(request))
        .join()
        .map_err(|_| "the handle drops on another thread")?;
    fixture.dropped.store(true, Ordering::SeqCst);
    Ok(())
}
struct ControlledRunner {
    fixture: Arc<WakeFixture>,
    window: DropWindow,
}
impl ControlledRunner {
    /// Polls the root future until it returns `Ready`, dropping the handle
    /// as the window says, and returns what it observed; `Err` names the
    /// poll that did not return what it should.
    fn run(&self, mut future: ntex::rt::BlockFuture) -> Result<Woken, String> {
        let origin = thread::current().id();
        let wake = Arc::new(WakeCount(std::sync::atomic::AtomicUsize::new(0)));
        let waker = futures::task::waker(wake.clone());
        let mut cx = Context::from_waker(&waker);
        let mut pending = |step: &str| match future.as_mut().poll(&mut cx) {
            Poll::Pending => Ok(()),
            Poll::Ready(()) => Err(step.to_owned()),
        };
        pending("the root future returns Pending after it gives out its request")?;
        match self.window {
            DropWindow::AfterPending => drop_foreign(&self.fixture)?,
            DropWindow::DuringInnerPoll => pending(
                "the root future returns Pending after its poll dropped the handle on another thread",
            )?,
        }
        let before = self.fixture.seen.count();
        let wakes = wake.0.load(std::sync::atomic::Ordering::SeqCst);
        if future.as_mut().poll(&mut cx).is_pending() {
            return Err("the root future returns Ready".to_owned());
        }
        Ok(Woken {
            destroyed_before_the_last_poll: before,
            wakes_before_the_last_poll: wakes,
            destroyed_after_the_last_poll: self.fixture.seen.count(),
            on_origin: self.fixture.seen.all_on(origin),
        })
    }
}
impl ntex::rt::Runner for ControlledRunner {
    fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        *self.fixture.result.lock().unwrap() = Some(self.run(future));
        Ok(())
    }
}
/// A root future that gives out its request, then drops its handle on
/// another thread unless that was done, then returns `Ready`, returning
/// `Pending` after each of the first two.
struct ControlledRoot {
    fixture: Arc<WakeFixture>,
}
impl Future for ControlledRoot {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        let fixture = &self.fixture;
        if !fixture.given.swap(true, Ordering::SeqCst) {
            *fixture.request.lock().unwrap() = Some(request(&fixture.seen));
            Poll::Pending
        } else if !fixture.dropped.load(Ordering::SeqCst) && drop_foreign(fixture).is_ok() {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}
fn wakeup(window: DropWindow) -> Result<Woken, String> {
    let fixture = Arc::new(WakeFixture {
        request: Mutex::new(None),
        seen: Seen::default(),
        given: AtomicBool::new(false),
        dropped: AtomicBool::new(false),
        result: Mutex::new(None),
    });
    let runner = RequestRuntime::new(ControlledRunner {
        fixture: fixture.clone(),
        window,
    });
    let future = Box::pin(ControlledRoot {
        fixture: fixture.clone(),
    });
    // The Runner is the subject of the leaf, so it runs the future without a System.
    ntex::rt::Runner::block_on(&runner, future).expect("controlled runtime completes successfully");
    fixture
        .result
        .lock()
        .unwrap()
        .take()
        .expect("the controlled runner runs the root future")
}
/// A native value that drops the last handle of another request on another
/// thread when it is dropped.
struct RetiresAnotherWhenDropped(Option<Request>);
impl Drop for RetiresAnotherWhenDropped {
    fn drop(&mut self) {
        let other = self.0.take();
        thread::spawn(move || drop(other)).join().unwrap();
    }
}
/// Sends on its channel when it is dropped.
struct SignalsWhenDropped(std::sync::mpsc::Sender<()>);
impl Drop for SignalsWhenDropped {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}
/// The step deadline of the suite.
fn step() -> std::time::Duration {
    std::time::Duration::from_millis(
        support::runtime::limits_from(
            std::env::var_os(support::runtime::DEADLINE_VARIABLE).as_deref(),
        )
        .step_ms,
    )
}
/// The waker that [`PollsWhenWoken`] gives its future: a wake marks the
/// future woken and wakes the runtime under that runner.
#[derive(Default)]
struct RootWake {
    woken: AtomicBool,
    runtime: Mutex<Option<std::task::Waker>>,
}
impl futures::task::ArcWake for RootWake {
    fn wake_by_ref(arc: &Arc<Self>) {
        arc.woken.store(true, Ordering::SeqCst);
        if let Some(runtime) = arc.runtime.lock().unwrap().as_ref() {
            runtime.wake_by_ref();
        }
    }
}
/// A runner over `ntex::rt::DefaultRuntime` that polls its future once and
/// then only after a wake of the waker that it gave the future, and sends on
/// `pending` after each poll of the future that returned `Pending`.
struct PollsWhenWoken {
    wake: Arc<RootWake>,
    pending: std::sync::mpsc::Sender<()>,
}
impl ntex::rt::Runner for PollsWhenWoken {
    fn block_on(&self, mut future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let wake = self.wake.clone();
        let pending = self.pending.clone();
        let waker = futures::task::waker(wake.clone());
        let mut first = true;
        let polled = poll_fn(move |cx| {
            // The waker of the runtime is kept before the mark is read, so a
            // wake between the two polls the future again.
            *wake.runtime.lock().unwrap() = Some(cx.waker().clone());
            let woken = wake.woken.swap(false, Ordering::SeqCst);
            if !std::mem::take(&mut first) && !woken {
                return Poll::Pending;
            }
            let poll = future.as_mut().poll(&mut Context::from_waker(&waker));
            if poll.is_pending() {
                let _ = pending.send(());
            }
            poll
        });
        ntex::rt::Runner::block_on(&ntex::rt::DefaultRuntime, Box::pin(polled))
    }
}
/// The retirement that the root future of [`retirement_while_the_root_waits`]
/// waits for.
#[derive(Clone, Copy)]
enum RootRetirement {
    /// The last handle of one request drops on another thread.
    OfOneRequest,
    /// The last handle of a request drops on another thread, and its native
    /// destructor drops the last handle of a second request on another
    /// thread while the root future collects the first.
    OfAnotherDuringTheCollection,
}
/// Drops on another thread, after the root future of a runtime returned
/// `Pending`, the last handle of a request, while that root future waits for
/// nothing but the outcome of the fixture: whether the native request that
/// `retirement` destroys last was destroyed within the step deadline. On
/// success, how many native requests were destroyed and whether each on the
/// thread of the runtime.
fn retirement_while_the_root_waits(retirement: RootRetirement) -> Result<(usize, bool), String> {
    let wake = Arc::new(RootWake::default());
    let (pending, parked) = std::sync::mpsc::channel();
    let (signal, destroyed) = std::sync::mpsc::channel();
    let held = Arc::new(Mutex::new(None::<Request>));
    let outcome = Arc::new(Mutex::new(None::<Result<(), String>>));
    let foreign = thread::spawn({
        let (wake, held, outcome) = (wake.clone(), held.clone(), outcome.clone());
        move || {
            let request = loop {
                parked
                    .recv_timeout(step())
                    .expect("the root future returns Pending after it gives out its request");
                if let Some(request) = held.lock().unwrap().take() {
                    break request;
                }
            };
            drop(request);
            let destroyed = destroyed.recv_timeout(step()).map_err(|_| {
                "the native request was not destroyed while the root future waited".to_owned()
            });
            *outcome.lock().unwrap() = Some(destroyed);
            futures::task::ArcWake::wake_by_ref(&wake);
        }
    });
    let runner = RequestRuntime::new(PollsWhenWoken { wake, pending });
    let result = support::runtime::run_with(runner, move || async move {
        let seen = Seen::default();
        let origin = thread::current().id();
        let last = native(&seen);
        last.extensions_mut().insert(SignalsWhenDropped(signal));
        let first = match retirement {
            RootRetirement::OfOneRequest => last,
            RootRetirement::OfAnotherDuringTheCollection => {
                let second = Request::new(&last);
                drop(last);
                let first = native(&seen);
                first
                    .extensions_mut()
                    .insert(RetiresAnotherWhenDropped(Some(second)));
                first
            }
        };
        *held.lock().unwrap() = Some(Request::new(&first));
        drop(first);
        // The wait registers no waker: only the fixture wakes the root for it.
        poll_fn(|_| {
            outcome
                .lock()
                .unwrap()
                .take()
                .map_or(Poll::Pending, Poll::Ready)
        })
        .await
        .map(|()| (seen.count(), seen.all_on(origin)))
    });
    foreign.join().unwrap();
    result
}
/// The cleanup of a scope that runs a native destructor that registers a
/// request.
#[derive(Clone, Copy)]
enum RegisteringCleanup {
    /// The drop of the last handle on its origin.
    LastHandleOnOrigin,
    /// `RequestScope::collect` after the last handle dropped on another
    /// thread.
    Collection,
    /// The close of the scope.
    Close,
}
#[derive(Debug, PartialEq)]
struct Registered {
    /// What each registration made by a destructor gave: the path read
    /// through the new handle, or the error of the registration.
    during: Vec<Result<String, AccessError>>,
    /// What the registered handle reads after the cleanup returned; `None`
    /// when no handle was registered.
    afterwards: Option<Result<String, AccessError>>,
    /// The text of a panic that left the cleanup; `None` when it returned.
    left: Option<String>,
}
/// A native value whose destructor registers a request for `/late` with
/// `Request::try_new`, records what the registration gave, and keeps the
/// handle that it got.
struct RegistersWhenDropped {
    during: Arc<Mutex<Vec<Result<String, AccessError>>>>,
    late: Arc<Mutex<Option<Request>>>,
}
impl Drop for RegistersWhenDropped {
    fn drop(&mut self) {
        let native = TestRequest::with_uri("/late").to_http_request();
        let registered = Request::try_new(&native);
        let read = registered
            .as_ref()
            .map_err(|error| *error)
            .and_then(|late| late.with(|native| native.path().to_owned()));
        self.during.lock().unwrap().push(read);
        *self.late.lock().unwrap() = registered.ok();
    }
}
/// Runs `cleanup` over a request whose native destructor registers a
/// request; with `beside`, a scope opened before the scope of the request
/// stays open until the fixture has read the registered handle.
fn registering_destructor(cleanup: RegisteringCleanup, beside: bool) -> Registered {
    let outer = beside.then(RequestScope::new);
    let mut scope = Some(RequestScope::new());
    let during = Arc::default();
    let late = Arc::default();
    let native = TestRequest::with_uri("/managed").to_http_request();
    native.extensions_mut().insert(RegistersWhenDropped {
        during: Arc::clone(&during),
        late: Arc::clone(&late),
    });
    let mut held = Some(Request::new(&native));
    drop(native);
    let caught = support::panics::quiet(|| match cleanup {
        RegisteringCleanup::LastHandleOnOrigin => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(held.take())))
        }
        RegisteringCleanup::Collection => {
            let request = held.take();
            thread::spawn(move || drop(request)).join().unwrap();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(scope) = &scope {
                    scope.collect();
                }
            }))
        }
        RegisteringCleanup::Close => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(scope.take())))
        }
    });
    let registered = Registered {
        during: std::mem::take(&mut *during.lock().unwrap()),
        afterwards: late
            .lock()
            .unwrap()
            .take()
            .map(|late: Request| late.with(|native| native.path().to_owned())),
        left: caught.err().map(|payload| panic_text(&*payload)),
    };
    drop((held, scope, outer));
    registered
}
/// What a runner of the root future observes of the waker that it gave the
/// root, after the scope of the runtime closed while a handle of one of its
/// requests is held.
#[derive(Debug, PartialEq)]
struct PastTheClose {
    /// Whether the one poll of the root future returned `Ready`.
    root_completed: bool,
    /// Whether nothing holds that waker any more.
    waker_released: bool,
    /// The wakes of that waker after the close, when the held handle drops
    /// on another thread.
    later_wakes: usize,
    /// What the call of the runtime gave: `Ok(Ok(()))` when it returned
    /// `Ok`, `Ok(Err(text))` when it returned an error, and `Err(text)` when
    /// it unwound, with the text of the error or of the panic.
    runner: Result<Result<(), String>, String>,
}
/// A waker that counts its wakes into a counter that outlives it.
struct CountsWakes(Arc<AtomicUsize>);
impl futures::task::ArcWake for CountsWakes {
    fn wake_by_ref(arc: &Arc<Self>) {
        arc.0.fetch_add(1, Ordering::SeqCst);
    }
}
/// How [`OnePollRunner`] ends after its poll.
#[derive(Clone, Copy)]
enum RunnerEnd {
    /// It returns `Ok(())`.
    Returns,
    /// It returns an error.
    ReturnsAnError,
    /// It unwinds.
    Panics,
}
/// What the root future of [`root_waker_past_the_close`] does after it
/// gives out the handle of its request.
#[derive(Clone, Copy)]
enum Root {
    /// It returns.
    Completes,
    /// It returns `Pending` on each poll and keeps no waker.
    StaysPending,
}
/// A runner that polls the root future once with a waker of [`CountsWakes`],
/// records in `completed` whether that poll returned `Ready`, keeps nothing
/// of that waker, and ends as `end` says.
struct OnePollRunner {
    waker: Arc<Mutex<Weak<CountsWakes>>>,
    wakes: Arc<AtomicUsize>,
    completed: Arc<AtomicBool>,
    end: RunnerEnd,
}
impl ntex::rt::Runner for OnePollRunner {
    fn block_on(&self, mut future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
        let counting = Arc::new(CountsWakes(self.wakes.clone()));
        *self.waker.lock().unwrap() = Arc::downgrade(&counting);
        let waker = futures::task::waker(counting);
        let polled = future.as_mut().poll(&mut Context::from_waker(&waker));
        self.completed.store(polled.is_ready(), Ordering::SeqCst);
        drop(waker);
        match self.end {
            RunnerEnd::Returns => Ok(()),
            RunnerEnd::ReturnsAnError => Err(Box::new("the runner fails")),
            RunnerEnd::Panics => std::panic::resume_unwind(Box::new("the runner fails")),
        }
    }
}
/// Runs a root future that registers a request, gives its handle out and
/// then does what `root` says, on a runner that ends as `end` says, and
/// drops that handle on another thread after the runtime returned or
/// unwound.
fn root_waker_past_the_close(end: RunnerEnd, root: Root) -> PastTheClose {
    let waker = Arc::new(Mutex::new(Weak::new()));
    let wakes = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicBool::new(false));
    let held = Arc::new(Mutex::new(None));
    let inside = held.clone();
    let runner = RequestRuntime::new(OnePollRunner {
        waker: waker.clone(),
        wakes: wakes.clone(),
        completed: completed.clone(),
        end,
    });
    // The Runner is the subject of the leaf, so it runs the future without a System.
    let ended = support::panics::quiet(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ntex::rt::Runner::block_on(
                &runner,
                Box::pin(async move {
                    *inside.lock().unwrap() = Some(request(&Seen::default()));
                    if let Root::StaysPending = root {
                        std::future::pending::<()>().await;
                    }
                }),
            )
        }))
    });
    let waker_released = waker.lock().unwrap().upgrade().is_none();
    let before = wakes.load(Ordering::SeqCst);
    let request = held.lock().unwrap().take();
    thread::spawn(move || drop(request)).join().unwrap();
    PastTheClose {
        root_completed: completed.load(Ordering::SeqCst),
        waker_released,
        later_wakes: wakes.load(Ordering::SeqCst) - before,
        runner: ended
            .map(|returned| returned.map_err(|error| panic_text(&*error)))
            .map_err(|payload| panic_text(&*payload)),
    }
}
fn debug_is_private() -> bool {
    let _scope = RequestScope::new();
    let request = request(&Seen::default());
    let text = format!("{request:?}");
    !text.contains("secret-session-value") && !text.contains("authorization")
}

// The managed handle of a request, for an application that holds a Request in its server code: it reads the
// native ntex request on its origin thread while its scope is open, refuses that access elsewhere and later,
// and destroys the native request once, on that thread.
lets_expect! {
    expect(creation(here)) as creation {
        let here = ScopeHere::Open;
        to reads_owned_value { equal(Ok("/managed".to_owned())) }
        when no_scope {
            let here = ScopeHere::NeverOpened;
            to reports_missing_scope { equal(Err(AccessError::MissingScope)) }
            when the_scope_of_the_thread_has_closed { let here = ScopeHere::Closed; to reports_missing_scope { equal(Err(AccessError::MissingScope)) } }
            when a_scope_is_open_only_on_another_thread { let here = ScopeHere::OnAnotherThread; to reports_missing_scope { equal(Err(AccessError::MissingScope)) } }
        }
    }
    expect(missing_convenience()) as creation_without_scope {
        when convenience_constructor_has_no_scope { to panics_naming_the_constructor { name_the_method("Request::new") } }
    }
    expect(access(closed, foreign)) as request_access {
        let closed = false; let foreign = false;
        to reads_on_origin { equal(Ok("/managed".to_owned())) }
        when access_is_foreign { let foreign = true; to reports_wrong_thread { equal(Err(AccessError::WrongThread)) } }
        when scope_is_closed {
            let closed = true;
            to reports_closed { equal(Err(AccessError::Closed)) }
            when access_is_foreign { let foreign = true; to reports_wrong_thread { equal(Err(AccessError::WrongThread)) } }
        }
    }
    expect(clone_ownership(foreign)) as token_ownership {
        let foreign = false;
        to releases_after_last_clone { equal(LastHolder { destroyed_before_its_drop: 0, path: "/managed".to_owned(), destroyed_after_its_drop: 1, on_origin: true }) }
        when clone_is_made_on_foreign_thread { let foreign = true; to preserves_origin_access { equal(LastHolder { destroyed_before_its_drop: 0, path: "/managed".to_owned(), destroyed_after_its_drop: 1, on_origin: true }) } }
    }
    expect(retirement(mode)) as request_retirement {
        let mode = Retirement::Origin;
        to releases_on_origin { equal(Retired { destroyed_before_the_last_step: 1, collected: 0, destroyed: 1, on_origin: true }) }
        when final_drop_is_foreign {
            let mode = Retirement::Foreign;
            to releases_after_explicit_collection { equal(Retired { destroyed_before_the_last_step: 0, collected: 1, destroyed: 1, on_origin: true }) }
            when the_scope_closes_without_a_collection { let mode = Retirement::ForeignThenClosed; to releases_when_the_scope_closes { equal(Retired { destroyed_before_the_last_step: 0, collected: 0, destroyed: 1, on_origin: true }) } }
            when several_requests_retire { let mode = Retirement::SeveralForeign; to counts_each_collected_request { equal(Retired { destroyed_before_the_last_step: 0, collected: 3, destroyed: 3, on_origin: true }) } }
            when another_request_is_still_held { let mode = Retirement::ForeignBesideAHeld; to collects_only_the_retired_request { equal(Retired { destroyed_before_the_last_step: 0, collected: 1, destroyed: 1, on_origin: true }) } }
        }
        when scope_closes_first {
            let mode = Retirement::Closed;
            to releases_before_foreign_drop { equal(Retired { destroyed_before_the_last_step: 1, collected: 0, destroyed: 1, on_origin: true }) }
            when final_drop_is_on_origin { let mode = Retirement::ClosedThenOrigin; to releases_before_the_drop { equal(Retired { destroyed_before_the_last_step: 1, collected: 0, destroyed: 1, on_origin: true }) } }
        }
        when requests_complete_repeatedly { let mode = Retirement::Repeated; to retains_no_completed_graphs { equal(Retired { destroyed_before_the_last_step: 64, collected: 0, destroyed: 64, on_origin: true }) } }
    }
    expect(transfer(mode)) as native_transfer {
        let mode = Transfer::Fallible;
        to transfers_with_try_into_inner { equal(LastHolder { destroyed_before_its_drop: 0, path: "/managed".to_owned(), destroyed_after_its_drop: 1, on_origin: true }) }
        when convenience_method_is_used { let mode = Transfer::Convenience; to transfers_with_into_inner { equal(LastHolder { destroyed_before_its_drop: 0, path: "/managed".to_owned(), destroyed_after_its_drop: 1, on_origin: true }) } }
        when callback_clones_native { let mode = Transfer::Callback; to preserves_external_native_owner { equal(LastHolder { destroyed_before_its_drop: 0, path: "/managed".to_owned(), destroyed_after_its_drop: 1, on_origin: true }) } }
    }
    expect(transfer_beside_another_clone()) as native_transfer_beside_another_clone {
        to returns_the_native_request { have(transferred) equal(Ok("/managed".to_owned())) }
        to keeps_the_access_of_the_other_clone { have(other) equal(Ok("/managed".to_owned())) }
    }
    expect(failed_transfer(closed, foreign)) as native_transfer_failure {
        let closed = false; let foreign = false;
        // No leaf of the default: on the origin thread in an open scope the transfer succeeds, as native_transfer says.
        when access_is_foreign { let foreign = true; to reports_wrong_thread { equal(Err(AccessError::WrongThread)) } }
        when scope_is_closed {
            let closed = true;
            to reports_closed { equal(Err(AccessError::Closed)) }
            when access_is_foreign { let foreign = true; to reports_wrong_thread { equal(Err(AccessError::WrongThread)) } }
        }
    }
    expect(refused_into_inner(closed, foreign)) as convenience_transfer_failure {
        let closed = false; let foreign = false;
        // No leaf of the default: native_transfer::when_convenience_method_is_used. Another thread after the
        // close is not opened: request_access and native_transfer_failure hold which refusal comes first.
        when access_is_foreign { let foreign = true; to panics_naming_the_method { name_the_method("Request::into_inner") } }
        when scope_is_closed { let closed = true; to panics_naming_the_method { name_the_method("Request::into_inner") } }
    }
    expect(nesting(parent_first)) as nested_scopes {
        let parent_first = false;
        to restores_parent_after_inner_close { equal(NestedClose { destroyed_of_the_first_to_close: 1, destroyed_of_the_other: 2, first_to_close_refuses: true, other_reads: true }) }
        when parent_closes_first { let parent_first = true; to preserves_child_current_scope { equal(NestedClose { destroyed_of_the_first_to_close: 1, destroyed_of_the_other: 2, first_to_close_refuses: true, other_reads: true }) } }
    }
    expect(recursive_read()) as callback_scope { to allows_reentrant_access { equal(Ok(Ok("/managed".to_owned()))) } }
    expect(close_in_callback()) as callback_closes_scope { to pins_native_until_callback_returns { equal(ClosedInTheCallback { path: "/managed".to_owned(), destroyed_during_the_callback: 0, destroyed_after_it: 1, access_afterwards: Err(AccessError::Closed) }) } }
    expect(callback_panic()) as callback_panics { to preserves_registry { equal(AfterACallbackPanic { panicked: true, path: "/managed".to_owned(), destroyed: 1 }) } }
    expect(reentrant_destructor()) as destructor_scope { to permits_reentrant_native_drop { equal((1, "/managed".to_owned())) } }
    expect(reading_destructor(cleanup)) as reading_destructor_outside_a_handle_drop {
        let cleanup = ScopeCleanup::Collection;
        to reads_the_other_request_during_a_collection {
            equal(Reads { read: vec![Ok("/managed".to_owned())], returned: Ok(Some(1)) })
        }
        when the_scope_closes {
            let cleanup = ScopeCleanup::Close;
            to finds_the_requests_of_the_scope_closed {
                equal(Reads { read: vec![Err(AccessError::Closed), Err(AccessError::Closed)], returned: Ok(None) })
            }
        }
    }
    expect(destructor_panic(unwinding)) as destructor_panic {
        let unwinding = false;
        to closes_all_entries_before_resuming { equal(AfterADestructorPanic { panicked: true, destroyed: 2, every_handle_closed: true }) }
        when scope_unwinds { let unwinding = true; to avoids_a_second_panic { equal(AfterADestructorPanic { panicked: true, destroyed: 2, every_handle_closed: true }) } }
    }
    expect(panicking_destructor(cleanup)) as panicking_destructor_outside_a_close {
        let cleanup = PanicCleanup::Collection;
        to resumes_the_panic_from_the_collection_after_destroying_every_retired_request {
            equal(AfterAPanic {
                panic: Some("controlled native destructor panic".to_owned()),
                aftermath: Aftermath { destroyed: 2, on_origin: true, kept: Ok("/managed".to_owned()) },
            })
        }
        when the_last_handle_drops_on_its_origin {
            let cleanup = PanicCleanup::LastHandleOnOrigin;
            to resumes_the_panic_from_the_drop_after_destroying_the_request_and_keeps_the_scope_serving {
                equal(AfterAPanic {
                    panic: Some("controlled native destructor panic".to_owned()),
                    aftermath: Aftermath { destroyed: 1, on_origin: true, kept: Ok("/managed".to_owned()) },
                })
            }
        }
        // The collection of the root future of RequestRuntime: runtime_retirement_of_a_native_request_whose_destructor_panics.
    }
    expect(registering_destructor(cleanup, beside)) as a_native_destructor_that_registers_a_request {
        let cleanup = RegisteringCleanup::LastHandleOnOrigin;
        let beside = false;
        to registers_the_request_in_the_open_scope {
            equal(Registered { during: vec![Ok("/late".to_owned())], afterwards: Some(Ok("/late".to_owned())), left: None })
        }
        when a_collection_runs_it {
            let cleanup = RegisteringCleanup::Collection;
            to registers_the_request_in_the_open_scope {
                equal(Registered { during: vec![Ok("/late".to_owned())], afterwards: Some(Ok("/late".to_owned())), left: None })
            }
        }
        // The collection of the root future of RequestRuntime runs the same collection in the same open scope; its
        // panic policy: runtime_retirement_of_a_native_request_whose_destructor_panics.
        when the_close_of_its_scope_runs_it {
            let cleanup = RegisteringCleanup::Close;
            to reports_missing_scope {
                equal(Registered { during: vec![Err(AccessError::MissingScope)], afterwards: None, left: None })
            }
            when a_scope_opened_before_it_is_open_on_the_thread {
                let beside = true;
                to registers_the_request_in_that_scope {
                    equal(Registered { during: vec![Ok("/late".to_owned())], afterwards: Some(Ok("/late".to_owned())), left: None })
                }
            }
            // A scope opened after it was the current scope before the close and stays it: nested_scopes.
        }
    }
    expect(both(runtime_retirement)) as runtime_retirement { to collects_foreign_drop_before_next_poll { equal(Ok([Some(Destructions { destroyed: 1, on_origin: true }), Some(Destructions { destroyed: 1, on_origin: true })])) } }
    expect(retirement_while_the_root_waits(retirement)) as runtime_retirement_while_the_root_future_waits {
        let retirement = RootRetirement::OfOneRequest;
        to destroys_the_request_on_its_origin_without_another_wake { equal(Ok((1, true))) }
        when its_native_destructor_retires_another_request_during_the_collection {
            let retirement = RootRetirement::OfAnotherDuringTheCollection;
            to destroys_both_requests_on_their_origin { equal(Ok((2, true))) }
        }
        // The forms of starting the System: runtime_retirement.
    }
    expect(both(runtime_retirement_of_a_panicking_destructor)) as runtime_retirement_of_a_native_request_whose_destructor_panics {
        to keeps_the_panic_out_of_the_runtime { equal(Ok([RetiredWithAPanic { destroyed: 1, on_origin: true, runtime_returned: true }, RetiredWithAPanic { destroyed: 1, on_origin: true, runtime_returned: true }])) }
    }
    expect(both(|entry| runtime_close(entry, panic))) as runtime_close {
        let panic = false;
        to closes_native_before_return { equal(Ok([RuntimeEnd { unwound: false, destroyed: 1, handle_closed: true }, RuntimeEnd { unwound: false, destroyed: 1, handle_closed: true }])) }
        when root_panics { let panic = true; to closes_native_during_unwind { equal(Ok([RuntimeEnd { unwound: true, destroyed: 1, handle_closed: true }, RuntimeEnd { unwound: true, destroyed: 1, handle_closed: true }])) } }
    }
    expect(both(worker_scope)) as worker_scope { to installs_scope_on_worker { equal(Ok([Some(OnAWorker { destroyed: 1, on_the_worker: true, worker_is_another_thread: true }), Some(OnAWorker { destroyed: 1, on_the_worker: true, worker_is_another_thread: true })])) } }
    expect(both(pending_shutdown)) as pending_shutdown { to closes_native_without_task_drop { equal(Ok([Some(Destructions { destroyed: 1, on_origin: true }), Some(Destructions { destroyed: 1, on_origin: true })])) } }
    expect(wakeup(window)) as retirement_wakeup {
        let window = DropWindow::AfterPending;
        to wakes_the_root_after_pending { equal(Ok(Woken { destroyed_before_the_last_poll: 0, wakes_before_the_last_poll: 1, destroyed_after_the_last_poll: 1, on_origin: true })) }
        when drop_occurs_during_inner_poll { let window = DropWindow::DuringInnerPoll; to wakes_the_next_collection { equal(Ok(Woken { destroyed_before_the_last_poll: 0, wakes_before_the_last_poll: 1, destroyed_after_the_last_poll: 1, on_origin: true })) } }
        // A drop during the collection that the root makes: runtime_retirement_while_the_root_future_waits.
    }
    expect(root_waker_past_the_close(end, root)) as a_handle_held_past_the_close_of_the_scope_of_a_runtime {
        let end = RunnerEnd::Returns;
        let root = Root::Completes;
        to releases_the_waker_of_the_root_and_does_not_wake_it_later {
            equal(PastTheClose { root_completed: true, waker_released: true, later_wakes: 0, runner: Ok(Ok(())) })
        }
        when the_runner_returns_an_error {
            let end = RunnerEnd::ReturnsAnError;
            to releases_the_waker_of_the_root_and_does_not_wake_it_later {
                equal(PastTheClose { root_completed: true, waker_released: true, later_wakes: 0, runner: Ok(Err("the runner fails".to_owned())) })
            }
        }
        when the_runner_panics {
            let end = RunnerEnd::Panics;
            to releases_the_waker_of_the_root_and_does_not_wake_it_later {
                equal(PastTheClose { root_completed: true, waker_released: true, later_wakes: 0, runner: Err("the runner fails".to_owned()) })
            }
        }
        when the_root_future_is_still_pending {
            let root = Root::StaysPending;
            // No leaf of a runner that returns Ok: a Runner of ntex-rt returns Ok only after its future completes.
            when the_runner_returns_an_error {
                let end = RunnerEnd::ReturnsAnError;
                to releases_the_waker_of_the_root_and_does_not_wake_it_later {
                    equal(PastTheClose { root_completed: false, waker_released: true, later_wakes: 0, runner: Ok(Err("the runner fails".to_owned())) })
                }
            }
            when the_runner_panics {
                let end = RunnerEnd::Panics;
                to releases_the_waker_of_the_root_and_does_not_wake_it_later {
                    equal(PastTheClose { root_completed: false, waker_released: true, later_wakes: 0, runner: Err("the runner fails".to_owned()) })
                }
            }
        }
    }
    expect(debug_is_private()) as request_debug { to omits_sensitive_headers { be_true } }
}

mod fallible_runner {
    use super::*;

    struct ResultRunner(bool);
    impl ntex::rt::Runner for ResultRunner {
        fn block_on(&self, future: ntex::rt::BlockFuture) -> std::thread::Result<()> {
            futures::executor::block_on(future);
            if self.0 {
                Err(Box::new("controlled runner error"))
            } else {
                Ok(())
            }
        }
    }
    /// What a run of `RequestRuntime` over a runner that returns a result
    /// shows.
    #[derive(Debug, PartialEq)]
    struct Completion {
        /// What the runtime returned, with the payload of an error as text.
        runner: Result<(), &'static str>,
        /// The native requests destroyed.
        destroyed: usize,
        /// Whether each on the thread of the run.
        on_origin: bool,
        /// What an access to the request of the run gives afterwards.
        access_afterwards: Result<(), AccessError>,
    }
    fn completion(fails: bool) -> Completion {
        let retained = Arc::new(Mutex::new(None));
        let inside = retained.clone();
        let seen = Seen::default();
        let inner_seen = seen.clone();
        let origin = thread::current().id();
        // The Runner is the subject of the leaf, so it runs the future without a System.
        let result = ntex::rt::Runner::block_on(
            &RequestRuntime::new(ResultRunner(fails)),
            Box::pin(async move {
                *inside.lock().unwrap() = Some(request(&inner_seen));
            }),
        )
        .map_err(|payload| {
            *payload
                .downcast::<&'static str>()
                .expect("original runner payload type")
        });
        let request = retained.lock().unwrap().take().unwrap();
        Completion {
            runner: result,
            destroyed: seen.count(),
            on_origin: seen.all_on(origin),
            access_afterwards: request.with(|_| ()),
        }
    }
    lets_expect! {
        expect(completion(fails)) as runner_result {
            let fails = false;
            to closes_scope_before_returning_success { equal(Completion { runner: Ok(()), destroyed: 1, on_origin: true, access_afterwards: Err(AccessError::Closed) }) }
            when inner_runner_returns_error {
                let fails = true;
                to closes_scope_and_preserves_the_error { equal(Completion { runner: Err("controlled runner error"), destroyed: 1, on_origin: true, access_afterwards: Err(AccessError::Closed) }) }
            }
        }
    }
}

/// The values of a server function that hold values of a request scope: its
/// request and response, the futures and the stream of its input, the future
/// of `extract`, and the futures of its service and of the service inside its
/// middleware.
///
/// The space: each value with each operation that applies to it, before its
/// first poll or while a poll on its origin waits, at each place, in a
/// `RequestScope` that is open or closed, and in the open scope that the
/// adapter opens on the thread of an ntex System, which is collected when the
/// next `NtexRequest` is created there. That scope does not close inside the
/// System, so it has no closed cells. The places where a dropped value would
/// end the process, a drop while another thread unwinds and a drop in a
/// thread-local destructor of another thread, run in a fresh child process
/// each: the parent re-executes this binary with the role [`process_role`]
/// and the name of the case.
mod server_fn_values {
    use super::*;
    use futures::{FutureExt, Stream};
    use leptos::prelude::{Owner, provide_context};
    use leptos_ntex_unofficial::{NtexRequest, NtexServerResponse, generate_request_and_parts};
    use ntex::http::{Payload, error::PayloadError, header};
    use ntex::util::Bytes as NBytes;
    use server_fn::{
        ServerFn,
        error::{FromServerFnError, ServerFnError, ServerFnErrorErr},
        middleware::{BoxedService, Layer, Service},
        request::Req,
        response::{Res, TryRes},
    };
    use std::{cell::RefCell, panic::AssertUnwindSafe};

    const _: fn() = || {
        fn transferable<T: Send + Sync>() {}
        fn sendable<T: Send>(_: &T) {}
        transferable::<NtexRequest>();
        transferable::<NtexServerResponse>();
        sendable(&adapter::extract::<PathAfterAWait>());
    };

    /// A value of the native request, of its body or of the response that
    /// records the thread of its destructor.
    struct Recorded(Seen);
    impl Drop for Recorded {
        fn drop(&mut self) {
            self.0.0.lock().unwrap().push(thread::current().id());
        }
    }

    /// The body of a request: it waits once, then gives `body` and ends.
    struct Body {
        _recorded: Recorded,
        polls: u8,
    }
    impl Stream for Body {
        type Item = Result<NBytes, PayloadError>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.polls += 1;
            match self.polls {
                1 => {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
                2 => Poll::Ready(Some(Ok(NBytes::from_static(b"body")))),
                _ => Poll::Ready(None),
            }
        }
    }

    /// A future that waits once.
    #[derive(Default)]
    struct YieldOnce(bool);
    impl Future for YieldOnce {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if std::mem::replace(&mut self.0, true) {
                Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    /// An extractor that waits once and gives the path of the request.
    struct PathAfterAWait(String);
    impl<St> ntex::web::FromRequest<St> for PathAfterAWait {
        type Error = std::convert::Infallible;
        async fn from_request(
            _: &St,
            req: &ntex::web::HttpRequest,
            _: &mut Payload,
        ) -> Result<Self, Self::Error> {
            let path = req.path().to_owned();
            YieldOnce::default().await;
            Ok(Self(path))
        }
    }

    type Answer = Pin<Box<dyn Future<Output = NtexServerResponse> + Send>>;

    thread_local! {
        static STASHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    static STASHED: Mutex<Option<Answer>> = Mutex::new(None);

    /// The middleware of [`function::Answers`]: while [`STASHING`] is set on
    /// the thread of a run, it puts the future of the service inside it into
    /// [`STASHED`] and returns a future that never completes.
    struct Stash;
    struct Stashing(BoxedService<NtexRequest, NtexServerResponse>);
    impl Layer<NtexRequest, NtexServerResponse> for Stash {
        fn layer(
            &self,
            inner: BoxedService<NtexRequest, NtexServerResponse>,
        ) -> BoxedService<NtexRequest, NtexServerResponse> {
            BoxedService::new(inner.ser, Stashing(inner))
        }
    }
    impl Service<NtexRequest, NtexServerResponse> for Stashing {
        fn run(&mut self, req: NtexRequest, _: fn(ServerFnErrorErr) -> bytes::Bytes) -> Answer {
            let inner = self.0.run(req);
            if STASHING.with(std::cell::Cell::get) {
                *STASHED.lock().unwrap() = Some(inner);
                Box::pin(std::future::pending())
            } else {
                inner
            }
        }
    }

    mod function {
        use super::{Stash, YieldOnce};
        use leptos::prelude::*;
        use leptos_ntex_unofficial as adapter;
        use server_fn::codec::GetUrl;

        #[server(name = Answers, prefix = "/managed", endpoint = "answers", input = GetUrl, server = adapter::NtexServerFnBackend)]
        #[middleware(Stash)]
        pub async fn answers() -> Result<String, ServerFnError> {
            YieldOnce::default().await;
            Ok("answer".to_owned())
        }
    }

    /// The service of [`function::Answers`].
    fn service() -> BoxedService<NtexRequest, NtexServerResponse> {
        adapter::get_server_fn_service(function::Answers::PATH, &ntex::http::Method::GET)
            .expect("the function is registered")
    }

    /// The value of a request scope that a cell works on.
    #[derive(Clone, Copy, Debug)]
    enum Value {
        Request,
        Response,
        /// The future of `try_into_bytes`.
        InputBytes,
        /// The future of `try_into_string`.
        InputString,
        /// The stream of `try_into_stream`.
        InputStream,
        /// The future of `try_into_websocket`, for a request without a
        /// handshake.
        WebSocketUpgrade,
        /// The future of `extract` of [`PathAfterAWait`], in an Owner whose
        /// context holds the `Request`.
        Extract,
        /// The future of the service of `get_server_fn_service`.
        Service,
        /// The future of the service that the middleware of the function gets.
        InnerService,
    }

    /// A value made for a cell.
    enum Made {
        Request(NtexRequest),
        Response(NtexServerResponse),
        /// A future whose output is described where it completes.
        Future(Pin<Box<dyn Future<Output = String> + Send>>),
        /// A future whose response is taken on the origin thread.
        Answer(Answer),
        Stream(Pin<Box<dyn Stream<Item = Result<bytes::Bytes, bytes::Bytes>> + Send>>),
    }

    /// The marker of a successful upgrade.
    #[derive(Debug)]
    struct Upgraded;

    /// `result` as text.
    fn described<T: std::fmt::Debug, E: std::fmt::Debug>(result: Result<T, E>) -> String {
        match result {
            Ok(value) => format!("Ok({value:?})"),
            Err(error) => format!("Err({error:?})"),
        }
    }

    /// A request to `uri` whose native request and body record their
    /// destructors in `seen`.
    fn with_body(uri: &str, seen: &Seen) -> NtexRequest {
        let (native, _, ()) = TestRequest::with_uri(uri).to_http_parts();
        native.extensions_mut().insert(Recorded(seen.clone()));
        let body = Payload::from_stream(Body {
            _recorded: Recorded(seen.clone()),
            polls: 0,
        });
        NtexRequest::try_new(native, body).unwrap()
    }

    type E = ServerFnError;

    impl Made {
        /// A value of `value` whose native values record their destructors
        /// in `seen`, registered in the scope current on this thread.
        fn of(value: Value, seen: &Seen) -> Self {
            match value {
                Value::Request => {
                    let (native, payload, ()) = TestRequest::with_uri("/managed?q=1")
                        .header(header::CONTENT_TYPE, "text/plain")
                        .header(header::ACCEPT, "text/html")
                        .header(header::REFERER, "/form")
                        .to_http_parts();
                    native.extensions_mut().insert(Recorded(seen.clone()));
                    Self::Request(NtexRequest::try_new(native, payload).unwrap())
                }
                Value::Response => {
                    let native = ntex::web::HttpResponse::Ok().build();
                    native.extensions_mut().insert(Recorded(seen.clone()));
                    Self::Response(NtexServerResponse::try_new(native).unwrap())
                }
                Value::InputBytes => {
                    let read = <NtexRequest as Req<E>>::try_into_bytes(with_body("/managed", seen));
                    Self::Future(Box::pin(read.map(|read| {
                        described(read.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
                    })))
                }
                Value::InputString => {
                    let read =
                        <NtexRequest as Req<E>>::try_into_string(with_body("/managed", seen));
                    Self::Future(Box::pin(read.map(described)))
                }
                Value::InputStream => Self::Stream(Box::pin(
                    <NtexRequest as Req<E>>::try_into_stream(with_body("/managed", seen))
                        .expect("the stream of a request on its origin"),
                )),
                Value::WebSocketUpgrade => {
                    let upgrade =
                        <NtexRequest as Req<E>>::try_into_websocket(with_body("/managed", seen));
                    Self::Future(Box::pin(
                        upgrade.map(|upgrade| described(upgrade.map(|_| Upgraded))),
                    ))
                }
                Value::Extract => Self::Future(Box::pin(
                    adapter::extract::<PathAfterAWait>()
                        .map(|extracted| described(extracted.map(|path| path.0))),
                )),
                Value::Service => {
                    Self::Answer(service().run(with_body(function::Answers::PATH, seen)))
                }
                Value::InnerService => {
                    STASHING.with(|stashing| stashing.set(true));
                    drop(service().run(with_body(function::Answers::PATH, seen)));
                    STASHING.with(|stashing| stashing.set(false));
                    Self::Answer(STASHED.lock().unwrap().take().expect("the middleware ran"))
                }
            }
        }

        /// Polls a future or a stream once, and returns whether it waits.
        fn wait(&mut self) -> bool {
            let mut cx = Context::from_waker(std::task::Waker::noop());
            match self {
                Self::Future(future) => future.as_mut().poll(&mut cx).is_pending(),
                Self::Answer(future) => future.as_mut().poll(&mut cx).is_pending(),
                Self::Stream(stream) => stream.as_mut().poll_next(&mut cx).is_pending(),
                Self::Request(_) | Self::Response(_) => false,
            }
        }
    }

    /// The Owner of a value of `value` whose context holds the `Request` of
    /// a native request that records its destructor in `seen`, when it needs
    /// one.
    fn fixture(value: Value, seen: &Seen) -> Option<Owner> {
        matches!(value, Value::Extract).then(|| {
            let native = TestRequest::with_uri("/managed").to_http_request();
            native.extensions_mut().insert(Recorded(seen.clone()));
            let owner = Owner::new();
            owner.with(|| provide_context(Request::new(&native)));
            owner
        })
    }

    /// The number of the values that [`Made::of`] and [`fixture`] give a
    /// [`Recorded`] for `value`.
    fn planted(value: Value) -> usize {
        match value {
            Value::Request | Value::Response | Value::Extract => 1,
            Value::InputBytes
            | Value::InputString
            | Value::InputStream
            | Value::WebSocketUpgrade
            | Value::Service
            | Value::InnerService => 2,
        }
    }

    /// What a cell does to the value at its place.
    #[derive(Clone, Copy, Debug)]
    enum Operation {
        /// Reads the query, `Content-Type`, `Accept` and `Referer` through
        /// `Req`.
        Read,
        /// `try_take`.
        TryTake,
        /// `Res::redirect` to `/next`, then `try_take` on the origin thread.
        RedirectThenTake,
        /// `Res::content_type` of `text/html`, then `try_take` on the origin
        /// thread.
        ContentTypeThenTake,
        /// Polls a future to its end, a response of a service then taken on
        /// the origin thread, or reads a stream to its end.
        Poll,
        /// Reads the `size_hint` of a stream, then drops it.
        SizeHint,
        /// Drops it.
        Drop,
    }

    /// How far the value has come on its origin before the operation.
    #[derive(Clone, Copy, Debug)]
    enum Progress {
        /// Not polled.
        Fresh,
        /// Polled once on its origin, where it waits.
        Waiting,
    }

    /// The thread of the operation.
    #[derive(Clone, Copy, Debug)]
    enum Place {
        Origin,
        Foreign,
    }

    /// The state of the scope of the value when the operation runs.
    #[derive(Clone, Copy, Debug)]
    enum ScopeState {
        Open,
        Closed,
    }

    /// The scope that holds the value.
    #[derive(Clone, Copy, Debug)]
    enum ScopeKind {
        /// A `RequestScope`, collected by `RequestScope::collect`.
        Manual,
        /// The scope that the adapter opens on the thread of an ntex System,
        /// collected when the next `NtexRequest` is created there.
        Adapter,
    }

    #[derive(Clone, Copy, Debug)]
    struct Cell {
        value: Value,
        progress: Progress,
        operation: Operation,
        place: Place,
        scope: ScopeState,
        kind: ScopeKind,
    }

    /// The value with each operation that applies to it, and each progress
    /// it can have then: a request, a response and an upgrade future do not
    /// wait on their origin.
    const OPERATIONS: [(Value, Operation, Progress); 35] = [
        (Value::Request, Operation::Read, Progress::Fresh),
        (Value::Request, Operation::TryTake, Progress::Fresh),
        (Value::Request, Operation::Drop, Progress::Fresh),
        (Value::Response, Operation::TryTake, Progress::Fresh),
        (
            Value::Response,
            Operation::RedirectThenTake,
            Progress::Fresh,
        ),
        (
            Value::Response,
            Operation::ContentTypeThenTake,
            Progress::Fresh,
        ),
        (Value::Response, Operation::Drop, Progress::Fresh),
        (Value::InputBytes, Operation::Poll, Progress::Fresh),
        (Value::InputBytes, Operation::Poll, Progress::Waiting),
        (Value::InputBytes, Operation::Drop, Progress::Fresh),
        (Value::InputBytes, Operation::Drop, Progress::Waiting),
        (Value::InputString, Operation::Poll, Progress::Fresh),
        (Value::InputString, Operation::Poll, Progress::Waiting),
        (Value::InputString, Operation::Drop, Progress::Fresh),
        (Value::InputString, Operation::Drop, Progress::Waiting),
        (Value::InputStream, Operation::Poll, Progress::Fresh),
        (Value::InputStream, Operation::Poll, Progress::Waiting),
        (Value::InputStream, Operation::SizeHint, Progress::Fresh),
        (Value::InputStream, Operation::SizeHint, Progress::Waiting),
        (Value::InputStream, Operation::Drop, Progress::Fresh),
        (Value::InputStream, Operation::Drop, Progress::Waiting),
        (Value::WebSocketUpgrade, Operation::Poll, Progress::Fresh),
        (Value::WebSocketUpgrade, Operation::Drop, Progress::Fresh),
        (Value::Extract, Operation::Poll, Progress::Fresh),
        (Value::Extract, Operation::Poll, Progress::Waiting),
        (Value::Extract, Operation::Drop, Progress::Fresh),
        (Value::Extract, Operation::Drop, Progress::Waiting),
        (Value::Service, Operation::Poll, Progress::Fresh),
        (Value::Service, Operation::Poll, Progress::Waiting),
        (Value::Service, Operation::Drop, Progress::Fresh),
        (Value::Service, Operation::Drop, Progress::Waiting),
        (Value::InnerService, Operation::Poll, Progress::Fresh),
        (Value::InnerService, Operation::Poll, Progress::Waiting),
        (Value::InnerService, Operation::Drop, Progress::Fresh),
        (Value::InnerService, Operation::Drop, Progress::Waiting),
    ];

    /// The scopes of a cell: the scope of the adapter is open inside its
    /// System.
    const SCOPES: [(ScopeKind, ScopeState); 3] = [
        (ScopeKind::Manual, ScopeState::Open),
        (ScopeKind::Manual, ScopeState::Closed),
        (ScopeKind::Adapter, ScopeState::Open),
    ];

    fn cells() -> Vec<Cell> {
        OPERATIONS
            .into_iter()
            .flat_map(|(value, operation, progress)| {
                [Place::Origin, Place::Foreign]
                    .into_iter()
                    .flat_map(move |place| {
                        SCOPES.into_iter().map(move |(kind, scope)| Cell {
                            value,
                            progress,
                            operation,
                            place,
                            scope,
                            kind,
                        })
                    })
            })
            .collect()
    }

    /// What a cell observed: what the operation gave, whether it panicked,
    /// how many times a native value was destroyed before a collection of
    /// the scope on the origin thread, and, after that collection, how many
    /// times and whether each time on the origin thread.
    #[derive(Debug, PartialEq, Eq)]
    struct Observed {
        outcome: String,
        panicked: bool,
        destroyed_before_collection: usize,
        destroyed: usize,
        on_origin: bool,
    }

    /// What the operation leaves for the origin thread.
    enum Step {
        Done(String),
        TakeOnOrigin(NtexServerResponse),
    }

    fn describe_response(taken: Result<ntex::web::HttpResponse, AccessError>) -> String {
        match taken {
            Ok(response) => format!(
                "Ok({} {:?} {:?})",
                response.status().as_u16(),
                support::http::field(response.headers(), header::LOCATION),
                support::http::field(response.headers(), header::CONTENT_TYPE)
            ),
            Err(error) => format!("Err({error:?})"),
        }
    }

    /// The polls that a cell gives a future or a stream.
    const POLLS: usize = 16;

    /// The output of `future` within [`POLLS`] polls.
    fn drive<F: Future + ?Sized>(mut future: Pin<&mut F>) -> Option<F::Output> {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        (0..POLLS).find_map(|_| match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => Some(output),
            Poll::Pending => None,
        })
    }

    /// The items of `stream` up to its end within [`POLLS`] polls, as text.
    fn read_to_end<S>(mut stream: Pin<&mut S>) -> String
    where
        S: Stream<Item = Result<bytes::Bytes, bytes::Bytes>> + ?Sized,
    {
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut items = Vec::new();
        for _ in 0..POLLS {
            match stream.as_mut().poll_next(&mut cx) {
                Poll::Ready(Some(Ok(bytes))) => {
                    items.push(format!("Ok({:?})", String::from_utf8_lossy(&bytes)));
                }
                Poll::Ready(Some(Err(error))) => items.push(format!("Err({:?})", E::de(error))),
                Poll::Ready(None) => return format!("[{}]", items.join(", ")),
                Poll::Pending => {}
            }
        }
        format!("[{}] pending", items.join(", "))
    }

    fn operate(operation: Operation, made: Made) -> Step {
        match (operation, made) {
            (Operation::Read, Made::Request(request)) => Step::Done(format!(
                "{:?} {:?} {:?} {:?}",
                <NtexRequest as Req<E>>::as_query(&request),
                <NtexRequest as Req<E>>::to_content_type(&request),
                <NtexRequest as Req<E>>::accepts(&request),
                <NtexRequest as Req<E>>::referer(&request),
            )),
            (Operation::TryTake, Made::Request(request)) => Step::Done(match request.try_take() {
                Ok((native, _)) => format!("Ok({})", native.path()),
                Err(error) => format!("Err({error:?})"),
            }),
            (Operation::TryTake, Made::Response(response)) => {
                Step::Done(describe_response(response.try_take()))
            }
            (Operation::RedirectThenTake, Made::Response(mut response)) => {
                response.redirect("/next");
                Step::TakeOnOrigin(response)
            }
            (Operation::ContentTypeThenTake, Made::Response(mut response)) => {
                response.content_type("text/html");
                Step::TakeOnOrigin(response)
            }
            (Operation::Poll, Made::Future(mut future)) => {
                Step::Done(drive(future.as_mut()).unwrap_or_else(|| "pending".to_owned()))
            }
            (Operation::Poll, Made::Answer(mut future)) => match drive(future.as_mut()) {
                Some(response) => Step::TakeOnOrigin(response),
                None => Step::Done("pending".to_owned()),
            },
            (Operation::Poll, Made::Stream(mut stream)) => Step::Done(read_to_end(stream.as_mut())),
            (Operation::SizeHint, Made::Stream(stream)) => {
                Step::Done(format!("{:?}", stream.size_hint()))
            }
            (Operation::Drop, made) => {
                drop(made);
                Step::Done("dropped".to_owned())
            }
            (operation, _) => Step::Done(format!("{operation:?} does not apply")),
        }
    }

    /// [`operate`] under `owner`, and whether it panicked.
    fn attempt(operation: Operation, made: Made, owner: Option<Owner>) -> (Option<Step>, bool) {
        let attempted = support::panics::quiet(|| {
            let run =
                move || std::panic::catch_unwind(AssertUnwindSafe(|| operate(operation, made)));
            match &owner {
                Some(owner) => owner.with(run),
                None => run(),
            }
        });
        match attempted {
            Ok(step) => (Some(step), false),
            Err(_) => (None, true),
        }
    }

    /// Creates an `NtexRequest` on this thread and drops it, which opens the
    /// scope of the adapter on the thread of an ntex System and collects it.
    fn create_a_request() {
        let (native, payload, ()) = TestRequest::default().to_http_parts();
        drop(NtexRequest::try_new(native, payload));
    }

    /// A value made on its origin thread, with what it needs there.
    struct Setup {
        seen: Seen,
        origin: ThreadId,
        /// The `RequestScope` while it is open.
        scope: Option<RequestScope>,
        owner: Option<Owner>,
        /// The value; `None` when it does not wait after its first poll.
        made: Option<Made>,
    }

    fn set_up(value: Value, progress: Progress, kind: ScopeKind, state: ScopeState) -> Setup {
        let seen = Seen::default();
        let scope = match kind {
            ScopeKind::Manual => Some(RequestScope::new()),
            ScopeKind::Adapter => {
                create_a_request();
                None
            }
        };
        let owner = fixture(value, &seen);
        let mut made = Made::of(value, &seen);
        let waits = match progress {
            Progress::Fresh => true,
            Progress::Waiting => match &owner {
                Some(owner) => owner.with(|| made.wait()),
                None => made.wait(),
            },
        };
        let scope = match state {
            ScopeState::Open => scope,
            ScopeState::Closed => {
                drop(scope);
                None
            }
        };
        Setup {
            seen,
            origin: thread::current().id(),
            scope,
            owner,
            made: waits.then_some(made),
        }
    }

    /// Collects the scope of a value on its origin thread, as `kind` says.
    fn collect(scope: Option<&RequestScope>, kind: ScopeKind) {
        match (scope, kind) {
            (Some(scope), _) => {
                scope.collect();
            }
            (None, ScopeKind::Adapter) => create_a_request(),
            (None, ScopeKind::Manual) => {}
        }
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "the leaf observes the thread of this System as the origin thread of the cell"
    )]
    fn observe(cell: Cell) -> Observed {
        match cell.kind {
            ScopeKind::Manual => observe_here(cell),
            ScopeKind::Adapter => ntex::rt::System::new("cell", ntex::rt::DefaultRuntime)
                .block_on(async move { observe_here(cell) }),
        }
    }

    fn observe_here(cell: Cell) -> Observed {
        let Setup {
            seen,
            origin,
            scope,
            owner,
            made,
        } = set_up(cell.value, cell.progress, cell.kind, cell.scope);
        let (step, panicked) = match (made, cell.place) {
            (None, _) => (
                Some(Step::Done("ready before the operation".to_owned())),
                false,
            ),
            (Some(made), Place::Origin) => attempt(cell.operation, made, owner.clone()),
            (Some(made), Place::Foreign) => {
                let owner = owner.clone();
                thread::spawn(move || {
                    let (step, panicked) = attempt(cell.operation, made, owner);
                    // A response comes back for its take on the origin thread.
                    let back = match step {
                        Some(Step::TakeOnOrigin(response)) => Ok(response),
                        Some(Step::Done(outcome)) => Err(Some(outcome)),
                        None => Err(None),
                    };
                    (back, panicked)
                })
                .join()
                .map(|(back, panicked)| {
                    let step = match back {
                        Ok(response) => Some(Step::TakeOnOrigin(response)),
                        Err(outcome) => outcome.map(Step::Done),
                    };
                    (step, panicked)
                })
                .unwrap_or((None, true))
            }
        };
        let outcome = match step {
            Some(Step::Done(outcome)) => outcome,
            Some(Step::TakeOnOrigin(response)) => describe_response(response.try_take()),
            None => "panicked".to_owned(),
        };
        drop(owner);
        let destroyed_before_collection = seen.count();
        collect(scope.as_ref(), cell.kind);
        let observed = Observed {
            outcome,
            panicked,
            destroyed_before_collection,
            destroyed: seen.count(),
            on_origin: seen.all_on(origin),
        };
        drop(scope);
        observed
    }

    /// The texts of the errors of an access on another thread and after the
    /// scope closed.
    const WRONG_THREAD: &str = "request access requires its origin thread";
    const CLOSED: &str = "request scope is closed";

    /// What an operation that `value` refuses with the error `variant`,
    /// whose text is `text`, gives.
    fn refused(value: Value, variant: &str, text: &str) -> String {
        match value {
            Value::Request | Value::Response | Value::Service | Value::InnerService => {
                format!("Err({variant})")
            }
            Value::InputBytes | Value::InputString | Value::WebSocketUpgrade => {
                format!("Err(Request({text:?}))")
            }
            Value::InputStream => format!("[Err(Request({text:?}))]"),
            Value::Extract => format!(
                "Err(ServerError({:?}))",
                format!("Cannot access the request for extraction: {text}")
            ),
        }
    }

    /// What `operation` on `value` gives on its origin while its scope is
    /// open.
    fn answered(value: Value, operation: Operation) -> &'static str {
        match (value, operation) {
            (Value::Request, _) => "Ok(/managed)",
            (Value::Response, Operation::TryTake) => "Ok(200 None None)",
            (Value::Response, Operation::ContentTypeThenTake) => {
                r#"Ok(200 None Some("text/html"))"#
            }
            (Value::Response, _) => r#"Ok(302 Some("/next") None)"#,
            (Value::InputBytes | Value::InputString, _) => r#"Ok("body")"#,
            (Value::InputStream, _) => r#"[Ok("body")]"#,
            (Value::WebSocketUpgrade, _) => UPGRADE_WITHOUT_A_HANDSHAKE,
            (Value::Extract, _) => r#"Ok("/managed")"#,
            (Value::Service | Value::InnerService, _) => ANSWER,
        }
    }

    /// What the upgrade future of a request without a handshake gives.
    const UPGRADE_WITHOUT_A_HANDSHAKE: &str =
        r#"Err(Request("No WebSocket UPGRADE header found"))"#;
    /// The response of the service of [`function::Answers`].
    const ANSWER: &str = r#"Ok(200 None Some("application/json"))"#;

    /// What `cell` observes by the rule of the values of a request scope.
    fn expected(cell: Cell) -> Observed {
        let outcome = match (cell.operation, cell.place, cell.scope) {
            (Operation::Read, _, _) => {
                r#"Some("q=1") Some("text/plain") Some("text/html") Some("/form")"#.to_owned()
            }
            (Operation::Drop, _, _) => "dropped".to_owned(),
            (Operation::SizeHint, _, _) => "(0, None)".to_owned(),
            (_, Place::Foreign, _) => refused(cell.value, "WrongThread", WRONG_THREAD),
            (_, Place::Origin, ScopeState::Closed) => refused(cell.value, "Closed", CLOSED),
            (operation, Place::Origin, ScopeState::Open) => {
                answered(cell.value, operation).to_owned()
            }
        };
        Observed {
            outcome,
            panicked: false,
            destroyed_before_collection: destroyed_without_collection(cell),
            destroyed: planted(cell.value),
            on_origin: true,
        }
    }

    /// How many native values of `cell` are destroyed without a collection:
    /// all when its scope has closed or its last handle ends on the origin
    /// thread, where a response comes back for its take and where the Owner
    /// of an `extract` future that was never polled holds the only handle;
    /// the body when the function of a service took its request in the poll
    /// on the origin; none otherwise.
    fn destroyed_without_collection(cell: Cell) -> usize {
        let all = matches!(cell.scope, ScopeState::Closed)
            || matches!(cell.place, Place::Origin)
            || matches!(
                cell.operation,
                Operation::RedirectThenTake | Operation::ContentTypeThenTake
            )
            || matches!(
                (cell.value, cell.progress),
                (Value::Extract, Progress::Fresh)
            );
        match (all, cell.value, cell.progress) {
            (true, value, _) => planted(value),
            (false, Value::Service | Value::InnerService, Progress::Waiting) => 1,
            (false, _, _) => 0,
        }
    }

    /// Each cell whose observation differs from [`expected`], with both.
    fn cells_against_the_rule() -> Vec<String> {
        cells()
            .into_iter()
            .filter_map(|cell| {
                let observed = observe(cell);
                let expected = expected(cell);
                (observed != expected)
                    .then(|| format!("{cell:?}: observed {observed:?}, expected {expected:?}"))
            })
            .collect()
    }

    /// What a stream of a request read to its end on its origin gives, and
    /// the destructions of the native request and its body while it lives.
    fn destroyed_while_a_stream_read_to_its_end_lives() -> (String, usize) {
        let seen = Seen::default();
        let scope = RequestScope::new();
        let mut stream = Box::pin(
            <NtexRequest as Req<E>>::try_into_stream(with_body("/managed", &seen))
                .expect("the stream of a request on its origin"),
        );
        let read = read_to_end(stream.as_mut());
        let destroyed = seen.count();
        drop(stream);
        drop(scope);
        (read, destroyed)
    }

    /// How a value leaves another thread in a child process.
    #[derive(Clone, Copy, Debug)]
    enum Departure {
        /// Dropped while that thread unwinds.
        WhileUnwinding,
        /// Dropped by the destructor of a thread-local value of that thread.
        InAThreadLocal,
    }

    thread_local! {
        static HELD: RefCell<Option<Made>> = const { RefCell::new(None) };
    }

    /// Each value with each progress that it can have.
    const HELD_VALUES: [(Value, Progress); 15] = [
        (Value::Request, Progress::Fresh),
        (Value::Response, Progress::Fresh),
        (Value::InputBytes, Progress::Fresh),
        (Value::InputBytes, Progress::Waiting),
        (Value::InputString, Progress::Fresh),
        (Value::InputString, Progress::Waiting),
        (Value::InputStream, Progress::Fresh),
        (Value::InputStream, Progress::Waiting),
        (Value::WebSocketUpgrade, Progress::Fresh),
        (Value::Extract, Progress::Fresh),
        (Value::Extract, Progress::Waiting),
        (Value::Service, Progress::Fresh),
        (Value::Service, Progress::Waiting),
        (Value::InnerService, Progress::Fresh),
        (Value::InnerService, Progress::Waiting),
    ];

    /// The cases of the child processes.
    fn departures() -> Vec<(Value, Progress, Departure, ScopeState)> {
        HELD_VALUES
            .into_iter()
            .flat_map(|(value, progress)| {
                [Departure::WhileUnwinding, Departure::InAThreadLocal]
                    .into_iter()
                    .flat_map(move |departure| {
                        [ScopeState::Open, ScopeState::Closed]
                            .into_iter()
                            .map(move |scope| (value, progress, departure, scope))
                    })
            })
            .collect()
    }

    /// In the child: the destructions of the native values of `case` after a
    /// collection of its scope on the origin thread, and whether each ran
    /// there.
    fn depart(case: &str) -> (usize, bool) {
        let (value, progress, departure, state) = departures()
            .into_iter()
            .find(|case_of| format!("{case_of:?}") == case)
            .expect("the parent names a case");
        let Setup {
            seen,
            origin,
            scope,
            owner,
            made,
        } = set_up(value, progress, ScopeKind::Manual, state);
        let made = made.expect("the value waits after its first poll");
        let foreign = thread::spawn(move || match departure {
            Departure::WhileUnwinding => {
                let _held = made;
                std::panic::resume_unwind(Box::new("controlled unwind"));
            }
            Departure::InAThreadLocal => HELD.with(|held| *held.borrow_mut() = Some(made)),
        });
        let _ = foreign.join();
        drop(owner);
        collect(scope.as_ref(), ScopeKind::Manual);
        (seen.count(), seen.all_on(origin))
    }

    /// The role of a child process.
    #[test]
    fn process_role() {
        process::play(|case| process::observed(depart(case)));
    }

    /// Each case of the child processes whose child did not observe each
    /// native value destroyed once on the origin thread.
    fn departures_against_the_rule() -> Vec<String> {
        departures()
            .into_iter()
            .filter_map(|case| {
                let report = process::fresh("server_fn_values::process_role", &format!("{case:?}"));
                let expected = format!("({}, true)", planted(case.0));
                (report.observation != expected).then(|| {
                    format!(
                        "{case:?}: observation {:?}, stderr {:?}",
                        report.observation, report.stderr_lines
                    )
                })
            })
            .collect()
    }

    /// What `attempt` gives, as text: `panicked`, `Ok`, or the error.
    fn outcome<T, E: std::fmt::Debug>(attempt: impl FnOnce() -> Result<T, E>) -> String {
        match support::panics::quiet(|| std::panic::catch_unwind(AssertUnwindSafe(attempt))) {
            Ok(Ok(_)) => "Ok".to_owned(),
            Ok(Err(error)) => format!("Err({error:?})"),
            Err(_) => "panicked".to_owned(),
        }
    }

    fn request_parts() -> (ntex::web::HttpRequest, ntex::http::Payload) {
        let (req, payload, ()) = TestRequest::with_uri("/managed").to_http_parts();
        (req, payload)
    }

    fn request_try_new() -> Result<NtexRequest, AccessError> {
        let (req, payload) = request_parts();
        NtexRequest::try_new(req, payload)
    }

    fn request_from() -> Result<NtexRequest, ()> {
        Ok(NtexRequest::from(request_parts()))
    }

    fn parts() -> Result<(NtexRequest, ntex::web::HttpRequest), AccessError> {
        let (req, payload) = request_parts();
        generate_request_and_parts(req, payload)
    }

    fn response_try_new() -> Result<NtexServerResponse, AccessError> {
        NtexServerResponse::try_new(ntex::web::HttpResponse::Ok().build())
    }

    fn response_from() -> Result<NtexServerResponse, ()> {
        let response = ntex::web::HttpResponse::Ok().build();
        Ok(NtexServerResponse::from(response))
    }

    type Text = Result<NtexServerResponse, ServerFnError>;

    fn from_string() -> Text {
        <NtexServerResponse as TryRes<ServerFnError>>::try_from_string("text/plain", String::new())
    }

    fn from_bytes() -> Text {
        let bytes = bytes::Bytes::new();
        <NtexServerResponse as TryRes<ServerFnError>>::try_from_bytes("text/plain", bytes)
    }

    fn from_stream() -> Text {
        let stream = futures::stream::empty::<Result<bytes::Bytes, bytes::Bytes>>();
        <NtexServerResponse as TryRes<ServerFnError>>::try_from_stream("text/plain", stream)
    }

    fn error_taken() -> Result<ntex::web::HttpResponse, AccessError> {
        <NtexServerResponse as Res>::error_response("/f", bytes::Bytes::new()).try_take()
    }

    /// Each way to create a value without a request scope and without an
    /// ntex System on this thread, with what it gives.
    fn created_without_a_scope() -> Vec<String> {
        vec![
            format!("NtexRequest::try_new {}", outcome(request_try_new)),
            format!("NtexRequest::from {}", outcome(request_from)),
            format!("generate_request_and_parts {}", outcome(parts)),
            format!("NtexServerResponse::try_new {}", outcome(response_try_new)),
            format!("NtexServerResponse::from {}", outcome(response_from)),
            format!("TryRes::try_from_string {}", outcome(from_string)),
            format!("TryRes::try_from_bytes {}", outcome(from_bytes)),
            format!("TryRes::try_from_stream {}", outcome(from_stream)),
            format!("Res::error_response, take {}", outcome(error_taken)),
        ]
    }

    fn take_unavailable() {
        drop(<NtexServerResponse as Res>::error_response("/f", bytes::Bytes::new()).take());
    }

    lets_expect! {
        expect(cells_against_the_rule()) as each_operation_on_a_value_of_a_server_function {
            to gives_the_value_on_its_origin_while_its_scope_is_open_and_otherwise_the_error_without_a_panic_destroying_it_once_on_its_origin {
                equal(Vec::<String>::new())
            }
        }

        expect(destroyed_while_a_stream_read_to_its_end_lives()) as a_stream_of_a_request_read_to_its_end_on_its_origin {
            to releases_the_request_and_its_body_while_it_lives {
                equal((r#"[Ok("body")]"#.to_owned(), 2))
            }
        }

        expect(departures_against_the_rule()) as a_value_of_a_server_function_dropped_on_another_thread_that_ends {
            to leaves_the_process_running_and_is_destroyed_once_on_its_origin {
                equal(Vec::<String>::new())
            }
        }

        expect(created_without_a_scope()) as a_value_of_a_server_function_created_without_a_scope_or_a_system {
            to is_refused_with_missing_scope_and_from_panics {
                equal(vec![
                    "NtexRequest::try_new Err(MissingScope)".to_owned(),
                    "NtexRequest::from panicked".to_owned(),
                    "generate_request_and_parts Err(MissingScope)".to_owned(),
                    "NtexServerResponse::try_new Err(MissingScope)".to_owned(),
                    "NtexServerResponse::from panicked".to_owned(),
                    r#"TryRes::try_from_string Err(Response("no active RequestScope on this thread"))"#.to_owned(),
                    r#"TryRes::try_from_bytes Err(Response("no active RequestScope on this thread"))"#.to_owned(),
                    r#"TryRes::try_from_stream Err(Response("no active RequestScope on this thread"))"#.to_owned(),
                    "Res::error_response, take Err(MissingScope)".to_owned(),
                ])
            }
        }

        expect(take_unavailable()) as take_of_an_unavailable_response {
            to panic
        }
    }
}
