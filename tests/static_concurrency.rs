//! A request for the page of a static route that arrives while a generation
//! of that page renders is answered with the stored page when one is stored,
//! and otherwise with the outcome of that generation, without a second render.
//!
//! Not specified here: the application as a consumer, which only signals the
//! steps; every caller of a render of a route without regeneration leaving;
//! two cache misses that both arrive before either starts the work, and the
//! first resolution of the site root; a generation under a policy that waits
//! for a render slot; a request that arrives while a page is published; a
//! generation whose render or publication fails; a client that leaves by
//! resetting the connection or without a body; and HTTP/2.

mod support;

use leptos_ntex_unofficial as adapter;

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
    future::LocalBoxFuture,
};
use leptos::prelude::*;
use leptos_ntex_unofficial::{
    ResponseOptions, StaticRouteGenerator, generate_route_list_with_exclusions_and_ssg_and_context,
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
    http::StatusCode,
    web::{App, middleware::from_fn, test},
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};
use support::{
    gate::{Gate, Pass, gate},
    http::Call,
    root::TempRoot,
    runtime::within,
    wire::{self, Framing, TcpPeer, Version},
};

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

/// Which request of a render that another request started leaves before
/// the render ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    Nobody,
    TheRequestThatJoined,
    TheRequestThatStartedIt,
}

/// How the render ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Published,
    ErrorPage,
}

/// The status of an answer and the number of the render that its body names,
/// 0 when it names none; or the message of the step that did not read it.
type Answer = Result<(u16, u32), String>;

/// The application side of a scenario: the route, the count of the calls of
/// its view, the passes that hold a call, and the events that the fixture
/// awaits.
struct Stage {
    regenerates: bool,
    error_page: bool,
    renders: AtomicU32,
    passes: Mutex<HashMap<u32, Pass>>,
    marked: AtomicBool,
    reached: Mutex<Option<oneshot::Sender<()>>>,
    left: Mutex<Option<oneshot::Sender<()>>>,
    triggers: Mutex<Vec<mpsc::Sender<()>>>,
    published: Mutex<Option<oneshot::Sender<()>>>,
}

impl Stage {
    fn new(regenerates: bool, error_page: bool) -> Arc<Self> {
        Arc::new(Self {
            regenerates,
            error_page,
            renders: AtomicU32::new(0),
            passes: Mutex::default(),
            marked: AtomicBool::new(false),
            reached: Mutex::default(),
            left: Mutex::default(),
            triggers: Mutex::default(),
            published: Mutex::default(),
        })
    }

    /// The gate at which the call `render` of the view waits.
    fn hold(&self, render: u32) -> Gate {
        let (gate, pass) = gate();
        self.passes.lock().unwrap().insert(render, pass);
        gate
    }

    /// From now on, the drop of a [`Witness`] cloned after this call, or a
    /// call of the view, completes the returned receiver.
    fn mark(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.reached.lock().unwrap() = Some(sender);
        self.marked.store(true, Ordering::SeqCst);
        receiver
    }

    fn reach(&self) {
        if let Some(sender) = self.reached.lock().unwrap().take() {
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

    /// The events of the route. The adapter asks for the next event once it
    /// published the render of the previous one, which completes the receiver
    /// of [`Stage::published`].
    fn subscribe(self: &Arc<Self>) -> impl futures::Stream<Item = ()> + Send + use<> {
        let (sender, receiver) = mpsc::channel(1);
        self.triggers.lock().unwrap().push(sender);
        let stage = self.clone();
        futures::stream::unfold(receiver, move |mut receiver| {
            if let Some(published) = stage.published.lock().unwrap().take() {
                let _ = published.send(());
            }
            async move { receiver.next().await.map(|()| ((), receiver)) }
        })
    }

    fn published(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        *self.published.lock().unwrap() = Some(sender);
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

/// Carried by the app function of the routes. The handler of a request
/// clones that function and drops a clone when the request joins a
/// generation, when it starts a render of its own, and when the handler
/// ends; the drop does not tell which.
struct Witness {
    stage: Arc<Stage>,
    after_the_mark: bool,
}

impl Clone for Witness {
    fn clone(&self) -> Self {
        Self {
            stage: self.stage.clone(),
            after_the_mark: self.stage.marked.load(Ordering::SeqCst),
        }
    }
}

impl Drop for Witness {
    fn drop(&mut self) {
        if self.after_the_mark {
            self.stage.reach();
        }
    }
}

/// Held by the middleware of the application while the handler of a request
/// runs. The handler of a request that waits for a generation does not end
/// before the generation does, so an end while the render is held is a
/// request that left the work.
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
    view! { <Router><Routes fallback=|| "missing">
        <Route path=path!("/page") ssr=SsrMode::Static(route) view=move || numbered_page(&stage)/>
    </Routes></Router> }
}

fn numbered_page(stage: &Stage) -> impl IntoView + use<> {
    let render = stage.renders.fetch_add(1, Ordering::SeqCst) + 1;
    if stage.marked.load(Ordering::SeqCst) {
        stage.reach();
    }
    if stage.error_page {
        expect_context::<ResponseOptions>().set_status(StatusCode::NOT_FOUND);
    }
    let pass = stage.passes.lock().unwrap().remove(&render);
    view! { <Suspense fallback=|| "pending">{Suspend::new(async move {
        if let Some(pass) = pass {
            pass.through().await;
        }
        format!("render {render}")
    })}</Suspense> }
}

/// A client of the server on its own connection.
struct Participant {
    peer: TcpPeer,
    call: Call,
}

impl Participant {
    /// Sends `GET /page`; with `stalled`, the request declares a body of two
    /// bytes and sends one.
    fn send(address: SocketAddr, stalled: bool) -> Self {
        let call = Call::get("/page").header("host", address.to_string());
        let bytes = if stalled {
            let mut bytes = wire::request(
                &call.clone().body([vec![b'a'; 2]]),
                Version::Http11,
                Framing::ContentLength,
            );
            bytes.pop();
            bytes
        } else {
            wire::request(&call, Version::Http11, Framing::ContentLength)
        };
        let mut peer = TcpPeer::connect(address);
        peer.send(&bytes).expect("the server takes the request");
        Self { peer, call }
    }

    /// A step that does not read the answer within its deadline, or that
    /// sees the connection end before the answer, is an `Err` with the
    /// message of the stand.
    fn answer(mut self) -> Answer {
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

    /// Ends the request before its body does.
    fn stop_sending(&mut self) {
        self.peer.finish_writing();
    }
}

/// Ends the request of `participant` before its body does and awaits the end
/// of its handler.
async fn leave(stage: &Stage, mut participant: Participant) {
    let left = stage.leaving();
    participant.stop_sending();
    within("the handler of the request that left ending", left)
        .await
        .expect("the stage keeps the sender until the event");
    drop(participant);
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
    late: Gate,
    generator: StaticRouteGenerator,
}

fn serve(start: Start, ending: Ending) -> (Served, Held) {
    let root = TempRoot::new("static_concurrency");
    let options = LeptosOptions::builder()
        .output_name("static_concurrency")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let stage = Stage::new(
        start == Start::RegenerationEvent,
        ending == Ending::ErrorPage,
    );
    let held = if start == Start::AnotherRequest { 1 } else { 2 };
    let gate = stage.hold(held);
    // A render after the held one waits until the generation under way has
    // ended, so that its page, if it starts, is the page stored last.
    let late = stage.hold(held + 1);
    let generator_app = {
        let stage = stage.clone();
        move || shell(stage.clone())
    };
    let (routes, generator) =
        generate_route_list_with_exclusions_and_ssg_and_context(generator_app, None, || {});
    let witness = Witness {
        stage: stage.clone(),
        after_the_mark: false,
    };
    let routes_app = move || shell(witness.stage.clone());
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
                        next.call(req).await
                    }))
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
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

/// A second request while the render that a first request started is held.
async fn beside_a_request(served: &Served, held: Held, leaving: Leaving) -> Vec<Answer> {
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    drop(generator);
    let address = served.server.addr();
    let first = Participant::send(address, leaving == Leaving::TheRequestThatStartedIt);
    gate.reached("the render that the first request started")
        .await;
    let arrived = served.stage.mark();
    let second = Participant::send(address, leaving == Leaving::TheRequestThatJoined);
    within("the second request reaching the generation", arrived)
        .await
        .expect("the stage keeps the sender until the event");
    match leaving {
        Leaving::Nobody => {
            gate.open();
            let first = first.answer();
            late.open();
            vec![first, second.answer()]
        }
        Leaving::TheRequestThatJoined => {
            leave(&served.stage, second).await;
            gate.open();
            vec![first.answer()]
        }
        Leaving::TheRequestThatStartedIt => {
            leave(&served.stage, first).await;
            gate.open();
            late.open();
            vec![second.answer()]
        }
    }
}

/// A request while the render of a generation that a regeneration event or
/// `try_generate` started is held, after a first request published the page.
async fn beside_a_generation(served: &Served, held: Held, start: Start, page: Page) -> Vec<Answer> {
    let Held {
        mut gate,
        late,
        generator,
    } = held;
    let address = served.server.addr();
    let published = Participant::send(address, false).answer();
    assert_eq!(
        published,
        Ok((200, 1)),
        "the first request publishes the page"
    );
    if page == Page::Removed {
        std::fs::remove_file(served.root.join("page.html")).expect("the published page is removed");
    }
    let generation: LocalBoxFuture<'static, ()> = if start == Start::RegenerationEvent {
        drop(generator);
        served.stage.trigger();
        let published = served.stage.published();
        Box::pin(async move {
            within("the publication of the refresh", published)
                .await
                .expect("the stage keeps the sender until the event");
        })
    } else {
        let options = served.options.clone();
        let task = ntex::rt::spawn(async move { generator.try_generate(&options).await });
        Box::pin(async move {
            within("the end of try_generate", task)
                .await
                .expect("the task of try_generate ends")
                .expect("try_generate generates the page");
        })
    };
    gate.reached("the render that the generation started").await;
    let answer = match page {
        Page::Stored => {
            // The answer is read while the render is held.
            let answer = Participant::send(address, false).answer();
            gate.open();
            generation.await;
            answer
        }
        Page::Removed => {
            let arrived = served.stage.mark();
            let second = Participant::send(address, false);
            within("the request reaching the generation", arrived)
                .await
                .expect("the stage keeps the sender until the event");
            gate.open();
            generation.await;
            late.open();
            second.answer()
        }
    };
    vec![answer]
}

async fn scenario(start: Start, page: Page, leaving: Leaving, ending: Ending) -> Vec<Answer> {
    let (served, held) = serve(start, ending);
    let answers = if start == Start::AnotherRequest {
        beside_a_request(&served, held, leaving).await
    } else {
        beside_a_generation(&served, held, start, page).await
    };
    served.server.stop().await;
    answers
}

fn answers(start: Start, page: Page, leaving: Leaving, ending: Ending) -> Vec<Answer> {
    support::runtime::run(move || scenario(start, page, leaving, ending))
}

lets_expect! {
    expect(answers(start, page, leaving, ending)) as the_requests_for_a_static_page_that_arrive_while_its_generation_is_under_way {
        let start = Start::AnotherRequest;
        let page = Page::Stored;
        let leaving = Leaving::Nobody;
        let ending = Ending::Published;

        to are_each_answered_with_the_page_of_that_one_render { equal(vec![Ok((200, 1)), Ok((200, 1))]) }

        when the_render_gives_an_error_page {
            let ending = Ending::ErrorPage;
            to are_each_answered_with_that_one_error_page { equal(vec![Ok((404, 1)), Ok((404, 1))]) }
        }

        when the_request_that_joined_leaves_before_the_render_ends {
            let leaving = Leaving::TheRequestThatJoined;
            to answers_the_request_that_started_it_with_the_page_of_that_render { equal(vec![Ok((200, 1))]) }
        }

        when the_request_that_started_it_leaves_before_the_render_ends {
            let leaving = Leaving::TheRequestThatStartedIt;
            to answers_the_request_that_joined_with_the_page_of_that_render { equal(vec![Ok((200, 1))]) }
        }

        // The page is not stored while a render that a request started runs:
        // that render publishes it at its end.

        when a_regeneration_event_started_it {
            // No request started it, so none leaves it; how it ends is the
            // same for every caller as above.
            let start = Start::RegenerationEvent;
            to is_answered_with_the_stored_page_while_the_refresh_goes_on { equal(vec![Ok((200, 1))]) }

            when the_stored_page_was_removed {
                let page = Page::Removed;
                to is_answered_with_the_page_of_that_refresh { equal(vec![Ok((200, 2))]) }
            }
        }

        when try_generate_started_it {
            // As for a regeneration event.
            let start = Start::TryGenerate;
            to is_answered_with_the_stored_page_while_that_render_goes_on { equal(vec![Ok((200, 1))]) }

            when the_stored_page_was_removed {
                let page = Page::Removed;
                to is_answered_with_the_page_of_that_render { equal(vec![Ok((200, 2))]) }
            }
        }
    }
}
