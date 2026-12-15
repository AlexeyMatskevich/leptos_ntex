//! A request for the page of a static route that meets a generation of that
//! page under way is answered with the stored page when one is stored, and
//! otherwise with the outcome of that generation or a refusal for capacity,
//! without a second render; a request after the generation ended is answered
//! with the stored page, or with a render of its own when none is stored. The
//! request arrives with the request that starts the work, while its render
//! runs, while it waits for a render slot, while it publishes, or after it
//! ended. A gate in the view holds a render; the publication lock of the
//! directory of the page, held shared as a reader holds it, holds a
//! publication; and a render of another page under a policy of one render
//! holds the slot.
//!
//! Not executed here, since the application cannot bring them about:
//!
//! - a second cache miss between the read of a first one and the registration
//!   of its work, and two first resolutions of the site root at once:
//!   `the_controlled_static_regeneration` in `src/tests/static_routes.rs` and
//!   `the_concurrently_resolved_site_root` in `src/fs_boundary_specs.rs`;
//! - a request between the two renames of a publication:
//!   `the_controlled_static_commit` in `src/static_routes.rs`;
//! - a request at a work to which the queue has handed a slot:
//!   `a_ticket_redeemed_or_refused` in `src/static_routes/policy_specs.rs`;
//!   and a request at a work that waits for a slot for `try_generate`, which
//!   is refused as at a refresh that waits for one:
//!   `a_caller_joining_a_refresh_that_waits_for_a_slot` in
//!   `src/static_routes/work_specs.rs`;
//! - a render stopped by the close of its request scope:
//!   `the_render_of_a_page_whose_request_scope_closes` in
//!   `src/static_routes/work_owner_specs.rs`.
//!
//! Not specified here: a client that leaves by resetting the connection or
//! without a body, which `the_work_of_the_routes_whose_client_leaves_while_they_wait`
//! in `src/tests/waiting_work.rs` holds for a request at its cache miss; and,
//! nowhere, a request answered with the page of a publication whose metadata
//! record exceeds 1 MiB, and HTTP/2.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
    future::LocalBoxFuture,
};
use leptos::prelude::*;
use leptos_ntex_unofficial::{
    ResponseOptions, StaticRouteGenerator, StaticRoutePolicy, StaticStorageLimits,
    StaticWorkLimits, generate_route_list_with_exclusions_and_ssg_and_context,
    register_leptos_routes,
};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::{
    http::{StatusCode, header},
    web::{App, HttpResponse, WebResponse, middleware::from_fn, test},
};
use std::{
    cell::Cell,
    collections::HashMap,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll},
};
use support::{
    gate::{Gate, Pass, gate},
    http::Call,
    root::TempRoot,
    runtime::{happened, within},
    wire::{self, Framing, TcpPeer, Version},
};

/// When a request arrives, as to the phases of the work of its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// With the request that starts the work: both enter their handlers
    /// before either reads the stored page.
    Together,
    WhileItRenders,
    /// The work waits in the queue for a render slot.
    WhileItWaitsForASlot,
    /// The render returned and its publication waits for the publication
    /// lock of the directory of the page.
    WhileItPublishes,
    AfterItEnded,
}

/// What started the generation that a request meets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    AnotherRequest,
    RegenerationEvent,
    TryGenerate,
}

/// Whether the page is stored when a request meets a generation that a
/// regeneration event or `try_generate` started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Stored,
    Removed,
}

/// Which request of a work that another request started leaves before the
/// work ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    Nobody,
    /// Nobody leaves; the request that joined declared a body of two bytes,
    /// sent one before it reached the work and the other after it.
    NobodyWhileTheRequestThatJoinedSendsItsBodyLate,
    TheRequestThatJoined,
    TheRequestThatStartedIt,
    Everybody,
}

/// How the work ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Published,
    ErrorPage,
    RenderPanics,
    /// The rename of the metadata record fails: a directory that is not
    /// empty is at its name.
    PublicationFails,
    /// The publication exceeds the logical bytes of the policy.
    StorageFull,
}

/// The status of an answer and the number of the render that its body names,
/// 0 when it names none; or the message of the step that did not read it.
type Answer = Result<(u16, u32), String>;

/// What the request that a scenario watches did when it reached the work
/// of its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watched {
    /// It declared no body, and the poll of its handler in which it gave
    /// up the render that it offered returned pending: it waits.
    Waits,
    /// Its handler ended with its answer: in that poll, or, held by the
    /// body that it declared, later and with a status other than 400.
    Answered,
    /// The view of `/page` was called for a render other than the held one.
    RendersAgain,
    /// It declared a body, the poll of its handler in which it gave up
    /// the render that it offered returned pending, and its handler ended
    /// with 400.
    EndsWith400AfterPending,
}

/// The answers of a scenario, the calls of the view of `/page` once the
/// last answer was read, and what the watched request did, `None` when the
/// scenario watches none.
#[derive(Debug, PartialEq)]
struct Met {
    answers: Vec<Answer>,
    renders: u32,
    watched: Option<Watched>,
}

/// The status of the `PanicResponse` of the application, which the adapter
/// sends for nothing else.
const PANIC_ANSWER: u16 = 555;

/// A limit of logical bytes that the installation of a policy fits and no
/// publication does: the metadata record of a page alone holds the 64 hex
/// digits of its digest.
const NO_PAGE_FITS: u64 = 64;

const PAGE: &str = "/page";
const OTHER: &str = "/other";

/// The application side of a scenario: the routes, the count of the calls of
/// the view of `/page`, the passes that hold a call, and the events that the
/// fixture awaits.
struct Stage {
    regenerates: bool,
    error_page: bool,
    render_panics: bool,
    /// Whether the routes have `/other`, whose view does not count.
    other: bool,
    /// The render of `/page` that the gate of the scenario holds.
    held: u32,
    renders: AtomicU32,
    passes: Mutex<HashMap<u32, Pass>>,
    other_pass: Mutex<Option<Pass>>,
    reached: Mutex<Option<oneshot::Sender<()>>>,
    watched: Mutex<Option<Watched>>,
    returned: Mutex<Option<oneshot::Sender<()>>>,
    left: Mutex<Option<oneshot::Sender<()>>>,
    entering: Mutex<Option<Entering>>,
    triggers: Mutex<Vec<mpsc::Sender<()>>>,
    taken: Mutex<Option<oneshot::Sender<()>>>,
    published: Mutex<Option<oneshot::Sender<()>>>,
    given_up: Mutex<Option<oneshot::Sender<()>>>,
}

/// The requests held before their handlers until `expected` have come.
struct Entering {
    expected: usize,
    waiting: Vec<oneshot::Sender<()>>,
}

impl Stage {
    /// Takes the pass of `render` of `/page`, if a gate holds it.
    fn pass(&self, render: u32) -> Option<Pass> {
        self.passes.lock().unwrap().remove(&render)
    }

    /// The gate at which the call `render` of the view of `/page` waits.
    fn hold(&self, render: u32) -> Gate {
        let (gate, pass) = gate();
        self.passes.lock().unwrap().insert(render, pass);
        gate
    }

    /// The gate at which the next call of the view of `/other` waits.
    fn hold_other(&self) -> Gate {
        let (gate, pass) = gate();
        *self.other_pass.lock().unwrap() = Some(pass);
        gate
    }

    /// From now on, the next poll of a handler in which a [`Witness`] drops,
    /// or call of the view of `/page` other than the held one, completes the
    /// returned receiver; what the watched request did is recorded then, or,
    /// for a request that declared a body, when its handler ends.
    fn mark(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.reached.lock().unwrap() = Some(sender);
        receiver
    }

    /// Completes the receiver of [`Stage::mark`], if it is pending: whether
    /// the caller is the watched request.
    fn reach(&self) -> bool {
        match self.reached.lock().unwrap().take() {
            Some(sender) => {
                let _ = sender.send(());
                true
            }
            None => false,
        }
    }

    fn record(&self, watched: Watched) {
        *self.watched.lock().unwrap() = Some(watched);
    }

    /// From now on, the next drop of a held render of `/page` before it
    /// passed its gate completes the returned receiver.
    fn giving_up(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.given_up.lock().unwrap() = Some(sender);
        receiver
    }

    fn held_render_dropped(&self) {
        if let Some(sender) = self.given_up.lock().unwrap().take() {
            let _ = sender.send(());
        }
    }

    /// From now on, the next drop of a [`Witness`] outside a handler
    /// completes the returned receiver.
    fn returning(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.returned.lock().unwrap() = Some(sender);
        receiver
    }

    fn render_returned(&self) {
        if let Some(sender) = self.returned.lock().unwrap().take() {
            let _ = sender.send(());
        }
    }

    /// The next end of the handler of a request completes the returned
    /// receiver.
    fn leaving(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.left.lock().unwrap() = Some(sender);
        receiver
    }

    fn ended(&self) {
        if let Some(sender) = self.left.lock().unwrap().take() {
            let _ = sender.send(());
        }
    }

    /// Holds the next requests before their handlers until `expected` of
    /// them have come.
    fn meet(&self, expected: usize) {
        *self.entering.lock().unwrap() = Some(Entering {
            expected,
            waiting: Vec::new(),
        });
    }

    async fn enter(&self) {
        let waiting = {
            let mut entering = self.entering.lock().unwrap();
            let Some(meeting) = entering.as_mut() else {
                return;
            };
            if meeting.waiting.len() + 1 == meeting.expected {
                for sender in entering.take().expect("met").waiting {
                    let _ = sender.send(());
                }
                return;
            }
            let (sender, receiver) = oneshot::channel();
            meeting.waiting.push(sender);
            receiver
        };
        let _ = waiting.await;
    }

    /// The events of the route. The adapter asking for the next event
    /// completes the receiver of [`Stage::published`]; it takes an event,
    /// which completes the receiver of [`Stage::taking`], and goes on to the
    /// turn that the event leads to before it yields.
    fn subscribe(self: &Arc<Self>) -> impl futures::Stream<Item = ()> + Send + use<> {
        let (sender, receiver) = mpsc::channel(1);
        self.triggers.lock().unwrap().push(sender);
        let stage = self.clone();
        futures::stream::unfold(receiver, move |mut receiver| {
            if let Some(published) = stage.published.lock().unwrap().take() {
                let _ = published.send(());
            }
            let stage = stage.clone();
            async move {
                let event = receiver.next().await;
                if event.is_some()
                    && let Some(taken) = stage.taken.lock().unwrap().take()
                {
                    let _ = taken.send(());
                }
                event.map(|()| ((), receiver))
            }
        })
    }

    fn published(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.published.lock().unwrap() = Some(sender);
        receiver
    }

    fn taking(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.taken.lock().unwrap() = Some(sender);
        receiver
    }

    fn trigger(&self) {
        let mut triggers = self.triggers.lock().unwrap();
        assert!(!triggers.is_empty(), "the route subscribed to its events");
        for trigger in triggers.iter_mut() {
            trigger.try_send(()).expect("one event at a time");
        }
    }
}

thread_local! {
    /// Whether the middleware of the application polls a handler on this
    /// thread.
    static IN_HANDLER: Cell<bool> = const { Cell::new(false) };
    /// Whether a [`Witness`] dropped in the poll of a handler under way.
    static WITNESS_DROPPED: Cell<bool> = const { Cell::new(false) };
}

/// A handler that sets [`IN_HANDLER`] while it is polled, and reaches its
/// stage after a poll in which a [`Witness`] dropped.
struct InHandler<F> {
    stage: Arc<Stage>,
    handler: F,
    /// Whether the request has a `content-length`, which the fixture sends
    /// only with a body.
    declares_a_body: bool,
    /// Whether it reached the stage with its answer pending and a body
    /// declared, so that the end of its handler says what it did.
    undecided: bool,
}

impl<F, E> Future for InHandler<F>
where
    F: Future<Output = Result<WebResponse, E>> + Unpin,
{
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let outer = WITNESS_DROPPED.replace(false);
        let polled = {
            let _polled = Polled(IN_HANDLER.replace(true));
            Pin::new(&mut self.handler).poll(cx)
        };
        if WITNESS_DROPPED.replace(outer) && self.stage.reach() {
            // The handler of a request with a body reads that body once its
            // answer is ready, so pending does not tell that it waits.
            match (&polled, self.declares_a_body) {
                (Poll::Ready(_), _) => self.stage.record(Watched::Answered),
                (Poll::Pending, false) => self.stage.record(Watched::Waits),
                (Poll::Pending, true) => self.undecided = true,
            }
        } else if self.undecided
            && let Poll::Ready(result) = &polled
        {
            self.stage.record(match result {
                Ok(response) if response.status() == StatusCode::BAD_REQUEST => {
                    Watched::EndsWith400AfterPending
                }
                Ok(_) | Err(_) => Watched::Answered,
            });
            self.undecided = false;
        }
        polled
    }
}

/// Restores [`IN_HANDLER`] when a poll of [`InHandler`] ends.
struct Polled(bool);

impl Drop for Polled {
    fn drop(&mut self) {
        IN_HANDLER.set(self.0);
    }
}

/// Carried by the app functions of the routes and of the generator. Dropped
/// while a handler is polled, it is the end of the part of a request: the
/// render that it offered dropped as it joins a work or is refused, or its
/// handler ending. Dropped
/// elsewhere, it is an app function that a work holds: the one of a render,
/// dropped as the render returns or is given up, or the one of the work,
/// dropped as the work ends.
#[derive(Clone)]
struct Witness(Arc<Stage>);

impl Drop for Witness {
    fn drop(&mut self) {
        if IN_HANDLER.try_with(Cell::get).unwrap_or(false) {
            WITNESS_DROPPED.set(true);
        } else {
            self.0.render_returned();
        }
    }
}

/// Moved into the held render of `/page`: dropped before that render passed
/// its gate, it tells that the render was destroyed.
struct HeldRender {
    stage: Arc<Stage>,
    passed: bool,
}

impl Drop for HeldRender {
    fn drop(&mut self) {
        if !self.passed {
            self.stage.held_render_dropped();
        }
    }
}

/// Held by the middleware of the application while the handler of a request
/// runs.
struct HandlerEnd(Arc<Stage>);

impl Drop for HandlerEnd {
    fn drop(&mut self) {
        self.0.ended();
    }
}

fn shell(stage: Arc<Stage>) -> impl IntoView {
    let route = if stage.regenerates {
        let subscribed = stage.clone();
        StaticRoute::new().regenerate(move |_| subscribed.subscribe())
    } else {
        StaticRoute::new()
    };
    let page = {
        let stage = stage.clone();
        move || numbered_page(&stage)
    };
    if stage.other {
        view! { <Router><Routes fallback=|| "missing">
            <Route path=path!("/page") ssr=SsrMode::Static(route) view=page/>
            <Route path=path!("/other") ssr=SsrMode::Static(StaticRoute::new()) view=move || other_page(&stage)/>
        </Routes></Router> }
        .into_any()
    } else {
        view! { <Router><Routes fallback=|| "missing">
            <Route path=path!("/page") ssr=SsrMode::Static(route) view=page/>
        </Routes></Router> }
        .into_any()
    }
}

fn numbered_page(stage: &Arc<Stage>) -> impl IntoView + use<> {
    let render = stage.renders.fetch_add(1, Ordering::SeqCst) + 1;
    if render != stage.held && stage.reach() {
        stage.record(Watched::RendersAgain);
    }
    if stage.error_page {
        expect_context::<ResponseOptions>().set_status(StatusCode::NOT_FOUND);
    }
    let pass = stage.pass(render).map(|pass| {
        let held = HeldRender {
            stage: stage.clone(),
            passed: false,
        };
        (pass, held)
    });
    let panics = stage.render_panics;
    view! { <Suspense fallback=|| "pending">{Suspend::new(async move {
        if let Some((pass, mut held)) = pass {
            pass.through().await;
            held.passed = true;
        }
        if panics {
            // Without the panic hook, so that the leaf prints nothing for it.
            std::panic::resume_unwind(Box::new("the render panics"));
        }
        format!("render {render}")
    })}</Suspense> }
}

fn other_page(stage: &Stage) -> impl IntoView + use<> {
    let pass = stage.other_pass.lock().unwrap().take();
    view! { <Suspense fallback=|| "pending">{Suspend::new(async move {
        if let Some(pass) = pass {
            pass.through().await;
        }
        "other"
    })}</Suspense> }
}

/// The gate of the render after the held one, and the proof that a scenario
/// opened it.
mod late_render {
    use super::support::gate::Gate;

    /// The gate of the render after the held one.
    pub struct Late(Gate);

    /// Made only by [`Late::open`].
    pub struct Released(());

    impl Late {
        pub fn of(gate: Gate) -> Self {
            Self(gate)
        }

        pub fn open(self) -> Released {
            self.0.open();
            Released(())
        }
    }
}

use late_render::{Late, Released};

/// A client of the server on its own connection.
struct Participant {
    peer: TcpPeer,
    call: Call,
}

impl Participant {
    /// Sends `GET` of `path` without a body.
    fn send(address: SocketAddr, path: &str) -> Self {
        let call = Call::get(path).header("host", address.to_string());
        let bytes = wire::request(&call, Version::Http11, Framing::ContentLength);
        Self::sent(address, call, &bytes)
    }

    fn sent(address: SocketAddr, call: Call, bytes: &[u8]) -> Self {
        let mut peer = TcpPeer::connect(address);
        peer.send(bytes).expect("the server takes the request");
        Self { peer, call }
    }

    /// Reads the answer once the render after the held one may run.
    fn answer(self, _: &Released) -> Answer {
        self.read()
    }

    /// Reads the answer while the gates of the scenario still hold renders:
    /// for a leaf that states that the answer waits for none of them.
    fn answer_beside_the_held_renders(self) -> Answer {
        self.read()
    }

    /// A step that does not read the answer within its deadline, or that
    /// sees the connection end before the answer, is an `Err` with the
    /// message of the stand.
    fn read(mut self) -> Answer {
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.peer.response(&self.call)
        }));
        let wire::Framed { head, body } = match read {
            Ok(framed) => framed,
            Err(payload) => match payload.downcast::<String>() {
                Ok(message) => return Err(*message),
                Err(payload) => std::panic::resume_unwind(payload),
            },
        };
        let body = match body {
            wire::Body::Complete(body) => String::from_utf8_lossy(&body).into_owned(),
            wire::Body::Forbidden => String::new(),
        };
        let render = body
            .split_once("render ")
            .map(|(_, rest)| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0);
        Ok((head.status, render))
    }
}

/// A request that declared a body of two bytes and sent one: it either
/// leaves or sends the other, so a request that leaves and one that stays
/// have sent the same bytes when they reach the work.
struct Stalled(Participant);

impl Stalled {
    /// Sends `GET` of `path` with the first byte of its body.
    fn send(address: SocketAddr, path: &str) -> Self {
        let call = Call::get(path).header("host", address.to_string());
        let mut bytes = wire::request(
            &call.clone().body([vec![b'a'; 2]]),
            Version::Http11,
            Framing::ContentLength,
        );
        bytes.pop();
        Self(Participant::sent(address, call, &bytes))
    }

    /// Ends the request before its body does and awaits the end of its
    /// handler.
    async fn leave(self, stage: &Stage) {
        let Self(mut participant) = self;
        let left = stage.leaving();
        participant.peer.finish_writing();
        within("the handler of the request that left ending", left)
            .await
            .expect("the stage keeps the sender until the event");
        drop(participant);
    }

    /// Sends the byte of the body that it held back.
    fn send_the_rest(self) -> Participant {
        let Self(mut participant) = self;
        participant
            .peer
            .send(b"a")
            .expect("the server takes the rest of the body");
        participant
    }
}

/// Sends a request with `send` and awaits the event of [`Stage::mark`],
/// which it watches from before the send: the request reached the work.
async fn arrive<R>(served: &Served, send: impl FnOnce() -> R) -> R {
    let arrived = served.stage.mark();
    let request = send();
    within("the request reaching the generation", arrived)
        .await
        .expect("the stage keeps the sender until the event");
    request
}

/// The publication lock of the directory of `/page`, held shared as a reader
/// of a stored page holds it: a publication waits for it, a reader does not.
/// Dropping it releases the lock.
fn hold_the_publication(root: &TempRoot) -> std::fs::File {
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".leptos-static-publish.lock"))
        .expect("the publication lock opens");
    lock.lock_shared()
        .expect("the publication lock is taken shared");
    lock
}

/// The application on a TCP server.
struct Served {
    root: TempRoot,
    options: LeptosOptions,
    stage: Arc<Stage>,
    server: test::TestServer,
}

/// What a scenario holds or starts: the gate of the render that it holds,
/// the gate of the render after it, and the generator of the routes.
struct Held {
    gate: Gate,
    late: Late,
    generator: StaticRouteGenerator,
}

async fn serve(arrival: Arrival, start: Start, ending: Ending) -> (Served, Held) {
    let root = TempRoot::new("static_concurrency");
    if ending == Ending::PublicationFails {
        let record = root.join(".leptos-static-metadata").join("page.html");
        std::fs::create_dir_all(&record).expect("a directory is made at the name of the record");
        std::fs::write(record.join("kept"), "kept").expect("the directory is not empty");
    }
    let options = LeptosOptions::builder()
        .output_name("static_concurrency")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let held = if start == Start::AnotherRequest { 1 } else { 2 };
    let stage = Arc::new(Stage {
        regenerates: start == Start::RegenerationEvent,
        error_page: ending == Ending::ErrorPage,
        render_panics: ending == Ending::RenderPanics,
        other: arrival == Arrival::WhileItWaitsForASlot,
        held,
        renders: AtomicU32::new(0),
        passes: Mutex::default(),
        other_pass: Mutex::default(),
        reached: Mutex::default(),
        watched: Mutex::default(),
        returned: Mutex::default(),
        left: Mutex::default(),
        entering: Mutex::default(),
        triggers: Mutex::default(),
        taken: Mutex::default(),
        published: Mutex::default(),
        given_up: Mutex::default(),
    });
    let gate = stage.hold(held);
    // A render after the held one waits at a gate that a scenario opens
    // before it reads an answer: while a generation is under way, no such
    // render starts, and a defect that starts one shows in the count of
    // renders rather than in a step that runs out of time.
    let late = Late::of(stage.hold(held + 1));
    let generator_app = {
        let witness = Witness(stage.clone());
        move || shell(witness.0.clone())
    };
    let (routes, generator) =
        generate_route_list_with_exclusions_and_ssg_and_context(generator_app, None, || {});
    let work = match arrival {
        Arrival::WhileItWaitsForASlot => Some(StaticWorkLimits::new().with_renders(1)),
        Arrival::Together
        | Arrival::WhileItRenders
        | Arrival::WhileItPublishes
        | Arrival::AfterItEnded => None,
    };
    let storage = match ending {
        Ending::StorageFull => {
            Some(StaticStorageLimits::new().with_logical_file_bytes(NO_PAGE_FITS))
        }
        Ending::Published | Ending::ErrorPage | Ending::RenderPanics | Ending::PublicationFails => {
            None
        }
    };
    if work.is_some() || storage.is_some() {
        let policy = StaticRoutePolicy::open(
            &*root,
            storage.unwrap_or_default(),
            work.unwrap_or_default(),
        )
        .await
        .expect("the policy installs into the empty site root");
        policy
            .configure_routes(&routes)
            .expect("the policy binds before the first generation");
    }
    let witness = Witness(stage.clone());
    let routes_app = move || shell(witness.0.clone());
    let server = {
        let options = options.clone();
        let stage = stage.clone();
        wire::server(move |_: &()| {
            let options = options.clone();
            let routes = routes.clone();
            let app = routes_app.clone();
            let stage = stage.clone();
            async move {
                App::new()
                    .middleware(from_fn(async move |req, next| {
                        let _end = HandlerEnd(stage.clone());
                        stage.enter().await;
                        let declares_a_body = req.headers().contains_key(header::CONTENT_LENGTH);
                        InHandler {
                            stage: stage.clone(),
                            handler: Box::pin(next.call(req)),
                            declares_a_body,
                            undecided: false,
                        }
                        .await
                    }))
                    .with_config(ntex::web::WebAppConfig::new().set_value(options).set_value(
                        adapter::PanicResponse::new(|_| {
                            HttpResponse::builder(
                                StatusCode::from_u16(PANIC_ANSWER).expect("a valid status"),
                            )
                            .build()
                        }),
                    ))
                    .configure(move |cfg| register_leptos_routes(cfg, routes.clone(), app.clone()))
            }
        })
    };
    let served = Served {
        root,
        options,
        stage,
        server,
    };
    (
        served,
        Held {
            gate,
            late,
            generator,
        },
    )
}

/// Fails the leaf for a combination of the dimensions that is not a cell:
/// `why` says why.
fn no_such_cell(cell: impl std::fmt::Debug, why: &str) -> ! {
    panic!("{cell:?} is not a cell of this binary: {why}")
}

/// Two requests that enter their handlers together; one of them starts the
/// work, whose render is held, and the other meets it.
async fn together(served: &Served, held: Held, page: Page, leaving: Leaving) -> Vec<Answer> {
    match page {
        Page::Stored => {}
        Page::Removed => no_such_cell(page, "no page is stored before the first request"),
    }
    match leaving {
        Leaving::Nobody => {}
        Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate
        | Leaving::TheRequestThatJoined
        | Leaving::TheRequestThatStartedIt
        | Leaving::Everybody => no_such_cell(
            leaving,
            "a request that holds back its body or leaves does it at a render under way",
        ),
    }
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    drop(generator);
    let address = served.server.addr();
    let arrived = served.stage.mark();
    served.stage.meet(2);
    let first = Participant::send(address, PAGE);
    let second = Participant::send(address, PAGE);
    gate.reached("the render of the work that one of them started")
        .await;
    within("the other request reaching that work", arrived)
        .await
        .expect("the stage keeps the sender until the event");
    gate.open();
    let released = late.open();
    vec![first.answer(&released), second.answer(&released)]
}

/// Sends a first request with `first`, and a second with `second` once the
/// render that the first started reached `gate`; returns both once the
/// second reached that work.
async fn at_the_render<A, B>(
    served: &Served,
    gate: &mut Gate,
    first: impl FnOnce() -> A,
    second: impl FnOnce() -> B,
) -> (A, B) {
    let first = first();
    gate.reached("the render that the first request started")
        .await;
    (first, arrive(served, second).await)
}

/// A second request while the render that a first request started is held.
async fn beside_a_request(
    served: &Served,
    held: Held,
    page: Page,
    leaving: Leaving,
) -> Vec<Answer> {
    match page {
        Page::Stored => {}
        Page::Removed => no_such_cell(page, "no page is stored before the first request"),
    }
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    drop(generator);
    let address = served.server.addr();
    let whole = || Participant::send(address, PAGE);
    let stalled = || Stalled::send(address, PAGE);
    match leaving {
        Leaving::Nobody => {
            let (first, second) = at_the_render(served, &mut gate, whole, whole).await;
            gate.open();
            let released = late.open();
            vec![first.answer(&released), second.answer(&released)]
        }
        Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate => {
            let (first, second) = at_the_render(served, &mut gate, whole, stalled).await;
            let second = second.send_the_rest();
            gate.open();
            let released = late.open();
            vec![first.answer(&released), second.answer(&released)]
        }
        Leaving::TheRequestThatJoined => {
            let (first, second) = at_the_render(served, &mut gate, whole, stalled).await;
            second.leave(&served.stage).await;
            gate.open();
            let released = late.open();
            vec![first.answer(&released)]
        }
        Leaving::TheRequestThatStartedIt => {
            let (first, second) = at_the_render(served, &mut gate, stalled, whole).await;
            first.leave(&served.stage).await;
            gate.open();
            let released = late.open();
            vec![second.answer(&released)]
        }
        Leaving::Everybody => {
            let (first, second) = at_the_render(served, &mut gate, stalled, stalled).await;
            // The held render is never let through: a third request gets a
            // page only from a render of its own.
            let given_up = served.stage.giving_up();
            first.leave(&served.stage).await;
            second.leave(&served.stage).await;
            if let Err(message) =
                happened("the render that every request left given up", given_up).await
            {
                return vec![Err(message)];
            }
            let third = Participant::send(address, PAGE);
            let released = late.open();
            vec![third.answer(&released)]
        }
    }
}

/// Starts the generation of `start` after a first request published the
/// page; the returned future ends with it, with the message of the step
/// that did not end or of the error of `try_generate`.
fn generation(
    served: &Served,
    generator: StaticRouteGenerator,
    start: Start,
) -> LocalBoxFuture<'static, Result<(), String>> {
    match start {
        Start::RegenerationEvent => {
            drop(generator);
            let published = served.stage.published();
            served.stage.trigger();
            Box::pin(async move {
                happened("the publication of the refresh", published)
                    .await
                    .map(|sent| sent.expect("the stage keeps the sender until the event"))
            })
        }
        Start::TryGenerate => {
            let options = served.options.clone();
            let task = ntex::rt::spawn(async move { generator.try_generate(&options).await });
            Box::pin(async move {
                happened("the end of try_generate", task)
                    .await?
                    .expect("the task of try_generate ends")
                    .map(drop)
                    .map_err(|error| format!("try_generate did not generate the page: {error}"))
            })
        }
        Start::AnotherRequest => no_such_cell(start, "a request publishes the page first"),
    }
}

/// The first request, which publishes render 1 of the page.
fn publish_the_page(served: &Served) {
    let published = Participant::send(served.server.addr(), PAGE).answer_beside_the_held_renders();
    assert_eq!(
        published,
        Ok((200, 1)),
        "the first request publishes the page"
    );
}

fn remove_the_page(served: &Served, page: Page) {
    match page {
        Page::Stored => {}
        Page::Removed => {
            std::fs::remove_file(served.root.join("page.html"))
                .expect("the published page is removed");
        }
    }
}

/// How the request that meets a generation that no request started
/// reaches it.
#[derive(Clone, Copy)]
enum Joining {
    WithoutABody,
    /// It holds back its body and sends the rest once it reached the work.
    SendsItsBodyLate,
    /// It holds back its body and leaves once it reached the work.
    Leaves,
}

/// How the request that meets a generation that no request started reaches
/// it: it can hold back its body, and leave, where it waits for it.
fn joining(page: Page, leaving: Leaving) -> Joining {
    match (leaving, page) {
        (Leaving::Nobody, _) => Joining::WithoutABody,
        (Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate, Page::Removed) => {
            Joining::SendsItsBodyLate
        }
        (Leaving::TheRequestThatJoined, Page::Removed) => Joining::Leaves,
        (
            Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate
            | Leaving::TheRequestThatJoined,
            Page::Stored,
        ) => no_such_cell(
            (leaving, page),
            "the request is answered with the stored page and waits for no generation",
        ),
        (Leaving::TheRequestThatStartedIt, _) => {
            no_such_cell(leaving, "no request started the generation")
        }
        (Leaving::Everybody, _) => no_such_cell(
            leaving,
            "the request that joined is the only request of the generation",
        ),
    }
}

fn no_request_leaves(start: Start, leaving: Leaving) {
    match leaving {
        Leaving::Nobody => {}
        Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate
        | Leaving::TheRequestThatJoined
        | Leaving::TheRequestThatStartedIt
        | Leaving::Everybody => {
            no_such_cell((start, leaving), "the fixture holds no request that waits")
        }
    }
}

/// A request while the render of a generation that a regeneration event or
/// `try_generate` started is held, after a first request published the page.
async fn beside_a_generation(
    served: &Served,
    held: Held,
    start: Start,
    page: Page,
    leaving: Leaving,
) -> Vec<Answer> {
    let joining = joining(page, leaving);
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    let address = served.server.addr();
    publish_the_page(served);
    remove_the_page(served, page);
    let generation = generation(served, generator, start);
    gate.reached("the render that the generation started").await;
    let answer = match page {
        Page::Stored => {
            // The answer is read while the render is held.
            let answer = Participant::send(address, PAGE).answer_beside_the_held_renders();
            gate.open();
            if let Err(message) = generation.await {
                return vec![answer, Err(message)];
            }
            answer
        }
        Page::Removed => {
            let waiting = joined(served, joining).await;
            gate.open();
            if let Err(message) = generation.await {
                return vec![Err(message)];
            }
            let released = late.open();
            waiting
                .unwrap_or_else(|| Participant::send(address, PAGE))
                .answer(&released)
        }
    };
    vec![answer]
}

/// A request that reaches the generation of the removed page as `joining`
/// says and waits for it; `None` when it leaves it then.
async fn joined(served: &Served, joining: Joining) -> Option<Participant> {
    let address = served.server.addr();
    match joining {
        Joining::WithoutABody => Some(arrive(served, || Participant::send(address, PAGE)).await),
        Joining::SendsItsBodyLate => Some(
            arrive(served, || Stalled::send(address, PAGE))
                .await
                .send_the_rest(),
        ),
        Joining::Leaves => {
            arrive(served, || Stalled::send(address, PAGE))
                .await
                .leave(&served.stage)
                .await;
            None
        }
    }
}

/// A regeneration event while the one render slot of the policy is held by
/// a render of `/other`, after a first request published the page: the
/// refresh waits in the queue, a request meets it there, and once the slot
/// returns the refresh publishes and a last request reads its page.
async fn beside_a_queued_refresh(
    served: &Served,
    held: Held,
    page: Page,
    leaving: Leaving,
) -> Vec<Answer> {
    no_request_leaves(Start::RegenerationEvent, leaving);
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    let released = late.open();
    drop(generator);
    let address = served.server.addr();
    let mut other = served.stage.hold_other();
    publish_the_page(served);
    remove_the_page(served, page);
    let other_request = Participant::send(address, OTHER);
    other
        .reached("the render of /other, which holds the slot")
        .await;
    let taken = served.stage.taking();
    served.stage.trigger();
    within("the generation taking the event", taken)
        .await
        .expect("the stage keeps the sender until the event");
    let met = Participant::send(address, PAGE).answer(&released);
    let refreshed = served.stage.published();
    other.open();
    let _ = other_request.answer(&released);
    if let Err(message) = gate
        .arrived("the render of the refresh, which no request started")
        .await
    {
        return vec![met, Err(message)];
    }
    gate.open();
    within("the publication of the refresh", refreshed)
        .await
        .expect("the stage keeps the sender until the event");
    vec![met, Participant::send(address, PAGE).answer(&released)]
}

/// Fails the leaf for an ending whose render does not wait for the
/// publication lock.
fn publishes(ending: Ending) {
    match ending {
        Ending::Published | Ending::PublicationFails => {}
        Ending::ErrorPage | Ending::RenderPanics => {
            no_such_cell(ending, "the render publishes nothing")
        }
        Ending::StorageFull => no_such_cell(
            ending,
            "the publication is refused before it takes the lock",
        ),
    }
}

/// Sends a first request with `first`, lets the render that it started
/// return to its publication, and sends a second with `second`; returns
/// both once the second reached that work.
async fn at_the_publication<A, B>(
    served: &Served,
    mut gate: Gate,
    first: impl FnOnce() -> A,
    second: impl FnOnce() -> B,
) -> (A, B) {
    let first = first();
    gate.reached("the render that the first request started")
        .await;
    let returned = served.stage.returning();
    gate.open();
    within("the render returning to its publication", returned)
        .await
        .expect("the stage keeps the sender until the event");
    (first, arrive(served, second).await)
}

/// A second request once the render that a first request started returned
/// and its publication waits for the publication lock.
async fn while_a_request_publishes(
    served: &Served,
    held: Held,
    page: Page,
    leaving: Leaving,
    ending: Ending,
) -> Vec<Answer> {
    publishes(ending);
    match page {
        Page::Stored => {}
        Page::Removed => no_such_cell(page, "no page is stored before the first request"),
    }
    let Held {
        gate,
        late,
        generator,
    } = held;
    drop(generator);
    let address = served.server.addr();
    let whole = || Participant::send(address, PAGE);
    let stalled = || Stalled::send(address, PAGE);
    let lock = hold_the_publication(&served.root);
    match leaving {
        Leaving::Nobody => {
            let (first, second) = at_the_publication(served, gate, whole, whole).await;
            drop(lock);
            let released = late.open();
            vec![first.answer(&released), second.answer(&released)]
        }
        Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate => {
            let (first, second) = at_the_publication(served, gate, whole, stalled).await;
            let second = second.send_the_rest();
            drop(lock);
            let released = late.open();
            vec![first.answer(&released), second.answer(&released)]
        }
        Leaving::TheRequestThatJoined => {
            let (first, second) = at_the_publication(served, gate, whole, stalled).await;
            second.leave(&served.stage).await;
            drop(lock);
            let released = late.open();
            vec![first.answer(&released)]
        }
        Leaving::TheRequestThatStartedIt => {
            let (first, second) = at_the_publication(served, gate, stalled, whole).await;
            first.leave(&served.stage).await;
            drop(lock);
            let released = late.open();
            vec![second.answer(&released)]
        }
        Leaving::Everybody => {
            let (first, second) = at_the_publication(served, gate, stalled, stalled).await;
            first.leave(&served.stage).await;
            second.leave(&served.stage).await;
            // The work ends once it published and drops the app function of
            // its renders; a request that read the page before then could
            // miss it and render it again after the work ended.
            let ended = served.stage.returning();
            drop(lock);
            within("the end of the work that every request left", ended)
                .await
                .expect("the stage keeps the sender until the event");
            let third = Participant::send(address, PAGE);
            let released = late.open();
            vec![third.answer(&released)]
        }
    }
}

/// A request once the render of a generation that a regeneration event or
/// `try_generate` started returned and its publication waits for the
/// publication lock, after a first request published the page.
async fn while_a_generation_publishes(
    served: &Served,
    held: Held,
    start: Start,
    page: Page,
    leaving: Leaving,
    ending: Ending,
) -> Vec<Answer> {
    publishes(ending);
    let joining = joining(page, leaving);
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    let address = served.server.addr();
    publish_the_page(served);
    let lock = hold_the_publication(&served.root);
    remove_the_page(served, page);
    let generation = generation(served, generator, start);
    gate.reached("the render that the generation started").await;
    let returned = served.stage.returning();
    gate.open();
    within("the render returning to its publication", returned)
        .await
        .expect("the stage keeps the sender until the event");
    let answer = match page {
        Page::Stored => {
            // The answer is read while the publication waits.
            let answer = Participant::send(address, PAGE).answer_beside_the_held_renders();
            drop(lock);
            if let Err(message) = generation.await {
                return vec![answer, Err(message)];
            }
            answer
        }
        Page::Removed => {
            let waiting = joined(served, joining).await;
            drop(lock);
            if let Err(message) = generation.await {
                return vec![Err(message)];
            }
            let released = late.open();
            waiting
                .unwrap_or_else(|| Participant::send(address, PAGE))
                .answer(&released)
        }
    };
    vec![answer]
}

/// Two requests, each sent once the answer to the one before it was read.
fn after_a_request(held: Held, served: &Served, page: Page, leaving: Leaving) -> Vec<Answer> {
    match page {
        Page::Stored => {}
        Page::Removed => no_such_cell(page, "no page is stored before the first request"),
    }
    no_request_leaves(Start::AnotherRequest, leaving);
    let Held {
        gate,
        late,
        generator,
    } = held;
    drop((gate, generator));
    let released = late.open();
    let address = served.server.addr();
    let first = Participant::send(address, PAGE).answer(&released);
    vec![first, Participant::send(address, PAGE).answer(&released)]
}

/// A request once the generation that a regeneration event or
/// `try_generate` started ended, after a first request published the page.
async fn after_a_generation(
    served: &Served,
    held: Held,
    start: Start,
    page: Page,
    leaving: Leaving,
) -> Vec<Answer> {
    no_request_leaves(start, leaving);
    let Held {
        gate,
        late,
        generator,
    } = held;
    drop(gate);
    let released = late.open();
    publish_the_page(served);
    remove_the_page(served, page);
    if let Err(message) = generation(served, generator, start).await {
        return vec![Err(message)];
    }
    vec![Participant::send(served.server.addr(), PAGE).answer(&released)]
}

async fn scenario(
    arrival: Arrival,
    start: Start,
    page: Page,
    leaving: Leaving,
    ending: Ending,
) -> Met {
    let (served, held) = serve(arrival, start, ending).await;
    let answers = match (arrival, start) {
        (Arrival::Together, Start::AnotherRequest) => together(&served, held, page, leaving).await,
        (Arrival::WhileItRenders, Start::AnotherRequest) => {
            beside_a_request(&served, held, page, leaving).await
        }
        (Arrival::WhileItRenders, Start::RegenerationEvent | Start::TryGenerate) => {
            beside_a_generation(&served, held, start, page, leaving).await
        }
        (Arrival::WhileItWaitsForASlot, Start::RegenerationEvent) => {
            beside_a_queued_refresh(&served, held, page, leaving).await
        }
        (Arrival::WhileItPublishes, Start::AnotherRequest) => {
            while_a_request_publishes(&served, held, page, leaving, ending).await
        }
        (Arrival::WhileItPublishes, Start::RegenerationEvent | Start::TryGenerate) => {
            while_a_generation_publishes(&served, held, start, page, leaving, ending).await
        }
        (Arrival::AfterItEnded, Start::AnotherRequest) => {
            after_a_request(held, &served, page, leaving)
        }
        (Arrival::AfterItEnded, Start::RegenerationEvent | Start::TryGenerate) => {
            after_a_generation(&served, held, start, page, leaving).await
        }
        (Arrival::Together, Start::RegenerationEvent | Start::TryGenerate) => {
            no_such_cell((arrival, start), "only requests enter a handler")
        }
        (Arrival::WhileItWaitsForASlot, Start::AnotherRequest | Start::TryGenerate) => {
            no_such_cell(
                (arrival, start),
                "a work that a request started does not wait for a slot, and the application has no event while try_generate waits for one",
            )
        }
    };
    let renders = served.stage.renders.load(Ordering::SeqCst);
    let watched = *served.stage.watched.lock().unwrap();
    served.server.stop().await;
    Met {
        answers,
        renders,
        watched,
    }
}

fn met(arrival: Arrival, start: Start, page: Page, leaving: Leaving, ending: Ending) -> Met {
    support::runtime::run(move || scenario(arrival, start, page, leaving, ending))
}

lets_expect! {
    // The leaves cover each pair of dimensions that one function of the
    // adapter reads: the phase, what started the work and whether the page
    // is stored, for a request that joins; the phase and who leaves, for a
    // caller that leaves; and the outcome, for the starter and the joiner.
    expect(met(arrival, start, page, leaving, ending)) as the_requests_for_a_static_page_that_arrive_while_its_generation_is_under_way {
        let arrival = Arrival::WhileItRenders;
        let start = Start::AnotherRequest;
        let page = Page::Stored;
        let leaving = Leaving::Nobody;
        let ending = Ending::Published;

        to are_each_answered_with_the_page_of_that_one_render {
            equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: Some(Watched::Waits) })
        }

        when the_render_gives_an_error_page {
            let ending = Ending::ErrorPage;
            to are_each_answered_with_that_one_error_page {
                equal(Met { answers: vec![Ok((404, 1)), Ok((404, 1))], renders: 1, watched: Some(Watched::Waits) })
            }
        }

        when the_render_panics {
            let ending = Ending::RenderPanics;
            to are_each_answered_with_the_panic_of_that_one_render {
                equal(Met { answers: vec![Ok((PANIC_ANSWER, 0)), Ok((PANIC_ANSWER, 0))], renders: 1, watched: Some(Watched::Waits) })
            }
        }

        when the_publication_fails {
            let ending = Ending::PublicationFails;
            to are_each_answered_with_the_failure_of_that_one_publication {
                equal(Met { answers: vec![Ok((500, 0)), Ok((500, 0))], renders: 1, watched: Some(Watched::Waits) })
            }
        }

        when the_publication_exceeds_the_storage_of_the_policy {
            let ending = Ending::StorageFull;
            to are_each_refused_for_capacity_after_that_one_render {
                equal(Met { answers: vec![Ok((503, 0)), Ok((503, 0))], renders: 1, watched: Some(Watched::Waits) })
            }
        }

        when the_request_that_joined_sends_its_body_once_it_waits {
            let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
            to answers_it_with_the_page_of_that_render {
                equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: Some(Watched::Answered) })
            }
        }

        when the_request_that_joined_leaves_before_the_render_ends {
            let leaving = Leaving::TheRequestThatJoined;
            to answers_the_request_that_started_it_with_the_page_of_that_render {
                equal(Met { answers: vec![Ok((200, 1))], renders: 1, watched: Some(Watched::EndsWith400AfterPending) })
            }
        }

        when the_request_that_started_it_leaves_before_the_render_ends {
            let leaving = Leaving::TheRequestThatStartedIt;
            to answers_the_request_that_joined_with_the_page_of_that_render {
                equal(Met { answers: vec![Ok((200, 1))], renders: 1, watched: Some(Watched::Waits) })
            }
        }

        when every_request_leaves_before_the_render_ends {
            let leaving = Leaving::Everybody;
            to gives_the_render_up_and_answers_the_next_request_with_a_render_of_its_own {
                equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::EndsWith400AfterPending) })
            }
        }

        // The page is not stored while a render that a request started runs:
        // that render publishes it at its end.

        when a_regeneration_event_started_it {
            // No request started it, so only a request that waits for it can
            // leave it: one that found no stored page. How it ends is the
            // same for every caller as above.
            let start = Start::RegenerationEvent;
            to is_answered_with_the_stored_page_while_the_refresh_goes_on {
                equal(Met { answers: vec![Ok((200, 1))], renders: 2, watched: None })
            }

            when the_stored_page_was_removed {
                let page = Page::Removed;
                to is_answered_with_the_page_of_that_refresh {
                    equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Waits) })
                }

                when the_request_sends_its_body_once_it_waits {
                    let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
                    to is_answered_with_the_page_of_that_refresh {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Answered) })
                    }
                }

                when the_request_leaves_before_the_generation_ends {
                    let leaving = Leaving::TheRequestThatJoined;
                    to goes_on_and_publishes_the_page_for_the_next_request {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::EndsWith400AfterPending) })
                    }
                }
            }
        }

        when try_generate_started_it {
            // As for a regeneration event.
            let start = Start::TryGenerate;
            to is_answered_with_the_stored_page_while_that_render_goes_on {
                equal(Met { answers: vec![Ok((200, 1))], renders: 2, watched: None })
            }

            when the_stored_page_was_removed {
                let page = Page::Removed;
                to is_answered_with_the_page_of_that_render {
                    equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Waits) })
                }

                when the_request_sends_its_body_once_it_waits {
                    let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
                    to is_answered_with_the_page_of_that_render {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Answered) })
                    }
                }

                when the_request_leaves_before_the_generation_ends {
                    let leaving = Leaving::TheRequestThatJoined;
                    to goes_on_and_publishes_the_page_for_the_next_request {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::EndsWith400AfterPending) })
                    }
                }
            }
        }

        when they_enter_together_before_the_work_starts {
            // Once both entered, a request that leaves leaves a render under
            // way, as above.
            let arrival = Arrival::Together;
            to are_each_answered_with_the_page_of_one_render {
                equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: Some(Watched::Waits) })
            }

            when the_render_gives_an_error_page {
                let ending = Ending::ErrorPage;
                to are_each_answered_with_that_one_error_page {
                    equal(Met { answers: vec![Ok((404, 1)), Ok((404, 1))], renders: 1, watched: Some(Watched::Waits) })
                }
            }

            when the_render_panics {
                let ending = Ending::RenderPanics;
                to are_each_answered_with_the_panic_of_that_one_render {
                    equal(Met { answers: vec![Ok((PANIC_ANSWER, 0)), Ok((PANIC_ANSWER, 0))], renders: 1, watched: Some(Watched::Waits) })
                }
            }

            when the_publication_fails {
                let ending = Ending::PublicationFails;
                to are_each_answered_with_the_failure_of_that_one_publication {
                    equal(Met { answers: vec![Ok((500, 0)), Ok((500, 0))], renders: 1, watched: Some(Watched::Waits) })
                }
            }
        }

        when it_arrives_while_the_render_is_published {
            // A render that panics or gives an error page publishes nothing,
            // and a publication beyond the storage is refused before it waits
            // for the lock.
            let arrival = Arrival::WhileItPublishes;
            to shares_that_publication {
                equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: Some(Watched::Waits) })
            }

            when the_publication_fails {
                let ending = Ending::PublicationFails;
                to are_each_answered_with_the_failure_of_that_one_publication {
                    equal(Met { answers: vec![Ok((500, 0)), Ok((500, 0))], renders: 1, watched: Some(Watched::Waits) })
                }
            }

            when the_request_that_joined_sends_its_body_once_it_waits {
                let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
                to answers_it_with_the_published_page {
                    equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: Some(Watched::Answered) })
                }
            }

            when the_request_that_joined_leaves_before_the_publication_ends {
                let leaving = Leaving::TheRequestThatJoined;
                to answers_the_request_that_started_it_with_the_published_page {
                    equal(Met { answers: vec![Ok((200, 1))], renders: 1, watched: Some(Watched::EndsWith400AfterPending) })
                }
            }

            when the_request_that_started_it_leaves_before_the_publication_ends {
                let leaving = Leaving::TheRequestThatStartedIt;
                to answers_the_request_that_joined_with_the_published_page {
                    equal(Met { answers: vec![Ok((200, 1))], renders: 1, watched: Some(Watched::Waits) })
                }
            }

            when every_request_leaves_before_the_publication_ends {
                let leaving = Leaving::Everybody;
                to publishes_the_page_for_the_next_request {
                    equal(Met { answers: vec![Ok((200, 1))], renders: 1, watched: Some(Watched::EndsWith400AfterPending) })
                }
            }

            when a_regeneration_event_started_it {
                let start = Start::RegenerationEvent;
                to is_answered_with_the_stored_page_while_the_publication_waits {
                    equal(Met { answers: vec![Ok((200, 1))], renders: 2, watched: None })
                }

                when the_stored_page_was_removed {
                    let page = Page::Removed;
                    to is_answered_with_the_page_of_that_refresh {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Waits) })
                    }

                    when the_request_sends_its_body_once_it_waits {
                        let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
                        to is_answered_with_the_page_of_that_refresh {
                            equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Answered) })
                        }
                    }

                    when the_request_leaves_before_the_generation_ends {
                        let leaving = Leaving::TheRequestThatJoined;
                        to goes_on_and_publishes_the_page_for_the_next_request {
                            equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::EndsWith400AfterPending) })
                        }
                    }
                }
            }

            when try_generate_started_it {
                let start = Start::TryGenerate;
                to is_answered_with_the_stored_page_while_the_publication_waits {
                    equal(Met { answers: vec![Ok((200, 1))], renders: 2, watched: None })
                }

                when the_stored_page_was_removed {
                    let page = Page::Removed;
                    to is_answered_with_the_page_of_that_render {
                        equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Waits) })
                    }

                    when the_request_sends_its_body_once_it_waits {
                        let leaving = Leaving::NobodyWhileTheRequestThatJoinedSendsItsBodyLate;
                        to is_answered_with_the_page_of_that_render {
                            equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::Answered) })
                        }
                    }

                    when the_request_leaves_before_the_generation_ends {
                        let leaving = Leaving::TheRequestThatJoined;
                        to goes_on_and_publishes_the_page_for_the_next_request {
                            equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: Some(Watched::EndsWith400AfterPending) })
                        }
                    }
                }
            }
        }

        when it_arrives_while_a_refresh_waits_for_a_render_slot {
            // The request gets the stored page or the refusal before the work
            // has an outcome, so it waits for nothing and leaves nothing.
            let arrival = Arrival::WhileItWaitsForASlot;
            let start = Start::RegenerationEvent;
            to is_answered_with_the_stored_page_before_the_refresh_publishes {
                equal(Met { answers: vec![Ok((200, 1)), Ok((200, 2))], renders: 2, watched: None })
            }

            when the_stored_page_was_removed {
                let page = Page::Removed;
                to is_refused_for_capacity_and_the_refresh_goes_on {
                    equal(Met { answers: vec![Ok((503, 0)), Ok((200, 2))], renders: 2, watched: None })
                }
            }
        }

        when it_arrives_after_the_work_ended {
            let arrival = Arrival::AfterItEnded;
            to is_answered_with_the_stored_page_without_a_render {
                equal(Met { answers: vec![Ok((200, 1)), Ok((200, 1))], renders: 1, watched: None })
            }

            when the_render_gave_an_error_page {
                let ending = Ending::ErrorPage;
                to is_answered_with_an_error_page_of_its_own {
                    equal(Met { answers: vec![Ok((404, 1)), Ok((404, 2))], renders: 2, watched: None })
                }
            }

            when the_render_panicked {
                let ending = Ending::RenderPanics;
                to is_answered_with_the_panic_of_a_render_of_its_own {
                    equal(Met { answers: vec![Ok((PANIC_ANSWER, 0)), Ok((PANIC_ANSWER, 0))], renders: 2, watched: None })
                }
            }

            when the_publication_failed {
                let ending = Ending::PublicationFails;
                to is_answered_with_the_failure_of_a_publication_of_its_own {
                    equal(Met { answers: vec![Ok((500, 0)), Ok((500, 0))], renders: 2, watched: None })
                }
            }

            when a_regeneration_event_started_it {
                let start = Start::RegenerationEvent;
                to is_answered_with_the_page_of_that_refresh {
                    equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: None })
                }
            }

            when try_generate_started_it {
                let start = Start::TryGenerate;
                to is_answered_with_the_page_of_that_render {
                    equal(Met { answers: vec![Ok((200, 2))], renders: 2, watched: None })
                }
            }
        }
    }
}
