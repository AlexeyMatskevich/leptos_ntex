use super::*;
use crate::LeptosRoutes;
use lets_expect::*;
use ntex::http::{Method as HttpMethod, StatusCode, header};
use ntex::util::Bytes;
use ntex::web::{App as NtexApp, test};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct Page {
    answered: Answered,
    content_type: Option<String>,
    html: String,
}

fn render_page(marker: &'static str) -> impl Fn(&Page) -> AssertionResult {
    move |page| {
        let mut errors = Vec::new();
        if page.answered != Answered::without_fields(200) {
            errors.push(format!(
                "expected the answer of a page, got {:?}",
                page.answered
            ));
        }
        if page.content_type.as_deref() != Some("text/html; charset=utf-8") {
            errors.push(format!(
                "expected HTML content type, got {:?}",
                page.content_type
            ));
        }
        if !page.html.contains(marker) {
            errors.push(format!("missing {marker:?} in body {:?}", page.html));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(errors))
        }
    }
}

async fn registered_page<A: IntoView + 'static, V: IntoView + 'static>(
    app_fn: fn() -> A,
    shell: fn() -> V,
    uri: &'static str,
    method: HttpMethod,
) -> Page {
    let routes = crate::generate_route_list(app_fn);
    let app = test::init_service(NtexApp::new().leptos_routes(routes, shell)).await;
    let response = test::call_service(
        &app,
        test::TestRequest::default()
            .method(method)
            .uri(uri)
            .to_request(),
    )
    .await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let content_type = support::http::field(response.headers(), header::CONTENT_TYPE);
    let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    Page {
        answered,
        content_type,
        html,
    }
}

lets_expect! {
    expect(support::runtime::run(move || registered_page(UnitApp, unit_shell, uri, HttpMethod::GET))) as registered_pages {
        let uri = "/";
        to renders_the_root { render_page("Leptos over ntex") }
        when requesting_about {
            let uri = "/about";
            to renders_the_about_page { render_page("This route is generated from the Leptos router") }
        }
        when requesting_an_unregistered_path {
            let uri = "/missing";
            to falls_through_to_the_app_default { have(answered) equal(Answered::without_fields(404)), have(html.clone()) equal(String::new()) }
        }
    }
    expect(support::runtime::run(move || registered_page(SplatApp, splat_shell, uri, HttpMethod::GET))) as parameter_route_matching {
        let uri = "/users/42";
        to matches_one_segment { render_page("User Param") }
        when the_parameter_is_absent {
            let uri = "/users/";
            to rejects_the_missing_parameter { have(answered) equal(Answered::without_fields(404)), have(html.clone()) equal(String::new()) }
        }
        when the_parameter_has_an_extra_segment {
            let uri = "/users/42/extra";
            to rejects_more_than_one_segment { have(answered) equal(Answered::without_fields(404)), have(html.clone()) equal(String::new()) }
        }
    }
    expect(support::runtime::run(move || registered_page(SplatApp, splat_shell, uri, HttpMethod::GET))) as splat_route_matching {
        let uri = "/files/report.txt";
        to matches_one_segment { render_page("Splat Files") }
        when the_tail_has_nested_segments {
            let uri = "/files/a/b/report.txt";
            to matches_the_complete_tail { render_page("Splat Files") }
        }
    }
}

#[component]
fn PartiallyBlockedApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router><main><Routes fallback=|| ()>
            <Route path=path!("/partial") ssr=SsrMode::PartiallyBlocked view=|| view! { <h1>"PartiallyBlocked"</h1> }/>
        </Routes></main></Router>
    }
}
fn partially_blocked_shell() -> impl IntoView {
    view! { <!DOCTYPE html><html><head><MetaTags/></head><body><PartiallyBlockedApp/></body></html> }
}

// A page that reads no resource is the same page in each mode; the delivery of
// a page whose resource is loading below tells the modes apart.
lets_expect! {
    expect(support::runtime::run(move || registered_page(MixedApp, mixed_shell, uri, HttpMethod::GET))) as ready_ssr_modes {
        let uri = "/out";
        to renders_out_of_order { render_page("OutOfOrder") }
        when configured_in_order {
            let uri = "/in";
            to renders_in_order { render_page("InOrder") }
        }
        when configured_async {
            let uri = "/async";
            to renders_async { render_page("Async") }
        }
    }
    expect(support::runtime::run(move || registered_page(PartiallyBlockedApp, partially_blocked_shell, "/partial", HttpMethod::GET))) as partially_blocked_dispatch {
        to reaches_the_renderer { render_page("PartiallyBlocked") }
    }
}

const BEFORE_SUSPENSE: &str = "BEFORE-SUSPENSE";
const FALLBACK_MARKER: &str = "FALLBACK-MARKER";
const AFTER_SUSPENSE: &str = "AFTER-SUSPENSE";
const LOADED_CONTENT: &str = "LOADED-CONTENT";
const LATE_CONTENT: &str = "LATE-CONTENT";
const TITLE_BY_DATA: &str = "TITLE-BY-DATA";
const TITLE_ELEMENT: &str = "<title>TITLE-BY-DATA</title>";
const PAGE_CONTENT_TYPE: &str = "text/html; charset=utf-8";

/// Whether the resource of the page holds back the whole response until it
/// loads.
#[derive(Clone, Copy)]
enum Loads {
    WithoutBlocking,
    Blocking,
    /// A resource that does not block, whose loaded content creates a
    /// blocking resource that a nested `Suspense` waits for.
    BlockingOnceAnotherIsLoaded,
}

/// When the specification lets the first resource of the page load; it
/// lets a late resource load once the page waits for it.
#[derive(Clone, Copy)]
enum LoadsOnce {
    /// Once the client has the head of the answer and these parts of its
    /// body, or once the step deadline passed without them.
    TheClientHas(&'static [&'static str]),
    /// Once the page waits for the resource and the stand settled; the
    /// client is not awaited.
    ThePageWaits,
}

/// The parts of the shell of the page with the fallback of its `Suspense`.
const SHELL_WITH_THE_FALLBACK: &[&str] = &[BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE];

/// The part of the page up to its `Suspense`.
const UP_TO_THE_SUSPENSE: &[&str] = &[BEFORE_SUSPENSE];

/// The slot from which a resource of the page takes the pass that the
/// specification holds its load at.
type PassSlot = Arc<Mutex<Option<support::gate::Pass>>>;

/// The slots of the passes of the first resource of the page and of the
/// resource that its loaded content creates.
#[derive(Clone, Default)]
struct Passes {
    first: PassSlot,
    late: PassSlot,
}

/// The gates at which the specification holds the loads of the resources
/// of the page.
struct Gates {
    first: support::gate::Gate,
    late: Option<support::gate::Gate>,
}

impl Passes {
    /// Hands a pass to each resource that a page of `loads` reads, and
    /// returns the gates of those passes.
    fn hand(&self, loads: Loads) -> Gates {
        let (first, pass) = support::gate::gate();
        *self.first.lock().unwrap() = Some(pass);
        let late = match loads {
            Loads::WithoutBlocking | Loads::Blocking => None,
            Loads::BlockingOnceAnotherIsLoaded => {
                let (late, pass) = support::gate::gate();
                *self.late.lock().unwrap() = Some(pass);
                Some(late)
            }
        };
        Gates { first, late }
    }
}

/// The loader of a resource that takes its pass from `slot` and waits at
/// the gate of that pass.
fn load_through(slot: PassSlot) -> impl Fn(()) -> futures::future::BoxFuture<'static, ()> {
    move |()| {
        let slot = Arc::clone(&slot);
        Box::pin(async move {
            let pass = slot
                .lock()
                .unwrap()
                .take()
                .expect("the specification hands each resource of the page one pass");
            pass.through().await;
        })
    }
}

/// What the client of the page got while its resource loaded, and once the
/// body ended.
#[derive(Debug, PartialEq)]
struct Delivery {
    /// What the client had when the specification let each resource that
    /// it holds load, in the order of the resources: `None` when the
    /// response had not begun; otherwise the parts of the body, in the order
    /// of their first occurrence.
    while_loading: Vec<Option<Vec<&'static str>>>,
    /// The bytes of the body that the client received from the moment the
    /// stand settled while the first resource was still held until the
    /// specification let the late resource load; `None` when the page has
    /// no late resource.
    received_between_the_loads: Option<Bytes>,
    /// The status of the answer; the page sets 404 once its resource is loaded.
    status: StatusCode,
    content_type: Option<String>,
    /// The parts of the whole body, in the order of their first occurrence.
    loaded: Vec<&'static str>,
    /// Whether the title that the page sets from its data is in `<head>`.
    titled: bool,
}

/// The view of `/page`: a part before a `Suspense` whose content waits for
/// the resource, and a part after it. The content of the `Suspense` sets the
/// title of the page and the status 404 from the loaded data.
fn loading_page(loads: Loads, passes: Passes) -> AnyView {
    let data = match loads {
        Loads::WithoutBlocking => Resource::new(|| (), load_through(passes.first)),
        Loads::Blocking => Resource::new_blocking(|| (), load_through(passes.first)),
        Loads::BlockingOnceAnotherIsLoaded => return page_with_a_late_resource(passes),
    };
    view! {
        <p>{BEFORE_SUSPENSE}</p>
        <Suspense fallback=|| view! { <span>{FALLBACK_MARKER}</span> }>
            {move || Suspend::new(async move {
                data.await;
                expect_context::<crate::ResponseOptions>().set_status(StatusCode::NOT_FOUND);
                view! { <leptos_meta::Title text=TITLE_BY_DATA/><span>{LOADED_CONTENT}</span> }
            })}
        </Suspense>
        <p>{AFTER_SUSPENSE}</p>
    }
    .into_any()
}

/// The view of `/page` whose `Suspense` waits for a resource that does not
/// block; its loaded content creates a blocking resource, which a nested
/// `Suspense` waits for. The page sets neither the status nor the title.
fn page_with_a_late_resource(passes: Passes) -> AnyView {
    let Passes { first, late } = passes;
    let data = Resource::new(|| (), load_through(first));
    view! {
        <p>{BEFORE_SUSPENSE}</p>
        <Suspense fallback=|| view! { <span>{FALLBACK_MARKER}</span> }>
            // A value rather than a closure, so that the content runs, and
            // creates the late resource, once.
            {Suspend::new(async move {
                data.await;
                let late = Resource::new_blocking(|| (), load_through(late));
                view! {
                    <span>{LOADED_CONTENT}</span>
                    <Suspense>
                        {Suspend::new(async move {
                            late.await;
                            view! { <span>{LATE_CONTENT}</span> }
                        })}
                    </Suspense>
                }
            })}
        </Suspense>
        <p>{AFTER_SUSPENSE}</p>
    }
    .into_any()
}

fn loading_app(mode: SsrMode, loads: Loads, passes: Passes) -> impl IntoView {
    provide_meta_context();
    view! {
        <Router><main><Routes fallback=|| ()>
            <Route path=path!("/page") ssr=mode view=move || loading_page(loads, passes.clone())/>
        </Routes></main></Router>
    }
}

fn loading_shell(mode: SsrMode, loads: Loads, passes: Passes) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html>
            <head><MetaTags/></head>
            <body>{loading_app(mode, loads, passes)}</body>
        </html>
    }
}

/// The parts of the page in `body`, in the order of their first occurrence.
fn parts_of(body: &[u8]) -> Vec<&'static str> {
    let mut found: Vec<(usize, &'static str)> = [
        BEFORE_SUSPENSE,
        FALLBACK_MARKER,
        AFTER_SUSPENSE,
        LOADED_CONTENT,
        LATE_CONTENT,
    ]
    .into_iter()
    .filter_map(|part| {
        body.windows(part.len())
            .position(|window| window == part.as_bytes())
            .map(|at| (at, part))
    })
    .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, part)| part).collect()
}

/// Whether the title that the page sets from its data stands in `<head>`.
fn titled(html: &str) -> bool {
    matches!(
        (html.find(TITLE_ELEMENT), html.find("</head>")),
        (Some(title), Some(head_end)) if title < head_end
    )
}

/// Whether `parts` include `part`.
fn include_the_part(part: &'static str) -> impl Fn(&Vec<&'static str>) -> AssertionResult {
    move |parts| {
        if parts.contains(&part) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected {part:?} among {parts:?}"
            )]))
        }
    }
}

/// What the client received of the page so far.
#[derive(Default)]
struct Received {
    head: Option<(StatusCode, Option<String>)>,
    /// The bytes of the body.
    body: Vec<u8>,
    /// The task that waits for more of the page, woken once the client
    /// receives more.
    waiting: Option<std::task::Waker>,
}

/// Wakes the task that waits for more of `received`, if any.
fn wake_the_waiting(received: &RefCell<Received>) {
    let waiting = received.borrow_mut().waiting.take();
    if let Some(waiting) = waiting {
        waiting.wake();
    }
}

/// Waits until `received` holds the head of the answer and each of `parts`
/// in its body.
async fn has(received: &RefCell<Received>, parts: &[&'static str]) {
    std::future::poll_fn(|cx| {
        let mut received = received.borrow_mut();
        let found = parts_of(&received.body);
        if received.head.is_some() && parts.iter().all(|part| found.contains(part)) {
            std::task::Poll::Ready(())
        } else {
            received.waiting = Some(cx.waker().clone());
            std::task::Poll::Pending
        }
    })
    .await;
}

/// The output of `event` when it comes within the step deadline.
async fn by_the_deadline<T>(event: impl std::future::Future<Output = T>) -> Option<T> {
    ntex::time::timeout(super::step_deadline(), event)
        .await
        .ok()
}

/// Who asks for the page.
#[derive(Clone, Copy)]
enum Asks {
    /// A browser that loads the page as a document.
    DocumentLoad,
    /// A browser that loads the page as a document and takes the answer
    /// that it was given only after the other tasks ran for as long as two
    /// calls of `support::runtime::settle` let them.
    DocumentLoadTakenLate,
    /// The client of the islands router, which names itself by an
    /// `Islands-Router` field with the value that it sends.
    NavigationOfTheIslandsRouter,
}

impl Asks {
    /// The `GET` request of `uri` that this client sends.
    fn request(self, uri: &str) -> test::TestRequest {
        let request = test::TestRequest::get().uri(uri);
        match self {
            Asks::DocumentLoad | Asks::DocumentLoadTakenLate => request,
            Asks::NavigationOfTheIslandsRouter => request.header("Islands-Router", "true"),
        }
    }

    /// The answer of `response` once this client takes it.
    async fn takes(
        self,
        response: impl std::future::Future<Output = ntex::http::Response>,
    ) -> ntex::http::Response {
        let response = response.await;
        if let Asks::DocumentLoadTakenLate = self {
            support::runtime::settle().await;
            support::runtime::settle().await;
        }
        response
    }
}

/// Requests `/page`, declared with `mode`, as `asks` does and as
/// [`delivered`] does, letting its resource load once `once` says.
async fn delivery_to(asks: Asks, mode: SsrMode, loads: Loads, once: LoadsOnce) -> Delivery {
    let passes = Passes::default();
    let routes = crate::generate_route_list({
        let (mode, passes) = (mode.clone(), passes.clone());
        move || loading_app(mode.clone(), loads, passes.clone())
    });
    let gates = passes.hand(loads);
    let app = test::init_service(NtexApp::new().leptos_routes(routes, move || {
        loading_shell(mode.clone(), loads, passes.clone())
    }))
    .await;
    delivered(
        async move {
            asks.takes(test::call_service(&app, asks.request("/page").to_request()))
                .await
        },
        gates,
        once,
    )
    .await
}

/// How the application mounts `/page` by hand.
#[derive(Clone, Copy)]
enum Mount {
    Stream,
    StreamWithContext,
    StreamWithContextAndReplaceBlocks {
        replace_blocks: bool,
    },
    InOrder,
    InOrderWithContext,
    Async,
    AsyncWithContext,
    /// `handle_response_inner` with [`app_streams_out_of_order`].
    InnerStreamingOutOfOrder,
    /// `handle_response_inner` with [`app_collects_the_page`].
    InnerCollectingThePage,
    /// `handle_response_inner` with [`app_streams_as_the_request_supports`].
    InnerStreamingAsTheRequestSupports,
}

/// A stream builder of an application that sends the out-of-order stream
/// of the page.
fn app_streams_out_of_order<IV: IntoView + 'static>(
    app: IV,
    chunks: leptos_integration_utils::BoxedFnOnce<leptos_integration_utils::PinnedStream<String>>,
    _supports_ooo: bool,
) -> leptos_integration_utils::PinnedFuture<leptos_integration_utils::PinnedStream<String>> {
    use futures::StreamExt;
    Box::pin(async move {
        Box::pin(app.to_html_stream_out_of_order().chain(chunks()))
            as leptos_integration_utils::PinnedStream<String>
    })
}

/// A stream builder of an application that sends the out-of-order stream
/// of the page when the request supports it, and its in-order stream
/// otherwise.
fn app_streams_as_the_request_supports<IV: IntoView + 'static>(
    app: IV,
    chunks: leptos_integration_utils::BoxedFnOnce<leptos_integration_utils::PinnedStream<String>>,
    supports_ooo: bool,
) -> leptos_integration_utils::PinnedFuture<leptos_integration_utils::PinnedStream<String>> {
    use futures::StreamExt;
    Box::pin(async move {
        let app = if supports_ooo {
            app.to_html_stream_out_of_order()
        } else {
            app.to_html_stream_in_order()
        };
        Box::pin(app.chain(chunks())) as leptos_integration_utils::PinnedStream<String>
    })
}

/// The stream builder of the example of `handle_response_inner`, which
/// collects the page before it answers.
fn app_collects_the_page<IV: IntoView + 'static>(
    app: IV,
    chunks: leptos_integration_utils::BoxedFnOnce<leptos_integration_utils::PinnedStream<String>>,
    _supports_ooo: bool,
) -> leptos_integration_utils::PinnedFuture<leptos_integration_utils::PinnedStream<String>> {
    use futures::StreamExt;
    Box::pin(async move {
        let app = app.to_html_stream_in_order().collect::<String>().await;
        Box::pin(futures::stream::once(async move { app }).chain(chunks()))
            as leptos_integration_utils::PinnedStream<String>
    })
}

/// Requests `/page`, which the application mounts by `mount` with the page
/// of a resource that does not block, as [`delivered`] does, letting its
/// resource load once `once` says.
async fn mounted_delivery(mount: Mount, once: LoadsOnce) -> Delivery {
    mounted_delivery_to(Asks::DocumentLoad, mount, once).await
}

/// Requests `/page`, which the application mounts by `mount` with the page
/// of a resource that does not block, as `asks` does and as [`delivered`]
/// does, letting its resource load once `once` says.
async fn mounted_delivery_to(asks: Asks, mount: Mount, once: LoadsOnce) -> Delivery {
    let passes = Passes::default();
    let gates = passes.hand(Loads::WithoutBlocking);
    let app_fn = move || loading_shell(SsrMode::default(), Loads::WithoutBlocking, passes.clone());
    let method = leptos_router::Method::Get;
    let route = match mount {
        Mount::Stream => crate::render_app_to_stream(app_fn, method),
        Mount::StreamWithContext => crate::render_app_to_stream_with_context(|| {}, app_fn, method),
        Mount::StreamWithContextAndReplaceBlocks { replace_blocks } => {
            crate::render_app_to_stream_with_context_and_replace_blocks(
                || {},
                app_fn,
                method,
                replace_blocks,
            )
        }
        Mount::InOrder => crate::render_app_to_stream_in_order(app_fn, method),
        Mount::InOrderWithContext => {
            crate::render_app_to_stream_in_order_with_context(|| {}, app_fn, method)
        }
        Mount::Async => crate::render_app_async(app_fn, method),
        Mount::AsyncWithContext => crate::render_app_async_with_context(|| {}, app_fn, method),
        Mount::InnerStreamingOutOfOrder => {
            ntex::web::get().to(move |req: ntex::web::HttpRequest| {
                crate::handle_response_inner(
                    || {},
                    app_fn.clone(),
                    req,
                    ntex::http::Payload::None,
                    app_streams_out_of_order,
                )
            })
        }
        Mount::InnerCollectingThePage => ntex::web::get().to(move |req: ntex::web::HttpRequest| {
            crate::handle_response_inner(
                || {},
                app_fn.clone(),
                req,
                ntex::http::Payload::None,
                app_collects_the_page,
            )
        }),
        Mount::InnerStreamingAsTheRequestSupports => {
            ntex::web::get().to(move |req: ntex::web::HttpRequest| {
                crate::handle_response_inner(
                    || {},
                    app_fn.clone(),
                    req,
                    ntex::http::Payload::None,
                    app_streams_as_the_request_supports,
                )
            })
        }
    };
    let app = test::init_service(NtexApp::new().route("/page", route)).await;
    delivered(
        async move {
            asks.takes(test::call_service(&app, asks.request("/page").to_request()))
                .await
        },
        gates,
        once,
    )
    .await
}

/// Once the page reads the resource that `gate` holds, which `step` names,
/// waits as `once` says and takes what the client received, leaving the
/// gate closed.
async fn holds_the_load(
    gate: &mut support::gate::Gate,
    step: &'static str,
    once: LoadsOnce,
    received: &RefCell<Received>,
) -> Option<Vec<&'static str>> {
    gate.reached(step).await;
    match once {
        LoadsOnce::TheClientHas(parts) => {
            by_the_deadline(has(received, parts)).await;
        }
        LoadsOnce::ThePageWaits => support::runtime::settle().await,
    }
    let received = received.borrow();
    received.head.as_ref().map(|_| parts_of(&received.body))
}

/// Takes the answer of `response` from a client task, holds the load of
/// each resource that `gates` hold as [`holds_the_load`] does, the first one
/// once `once` says, before it lets the resource load, and reads the page
/// to its end.
async fn delivered(
    response: impl std::future::Future<Output = ntex::http::Response> + 'static,
    gates: Gates,
    once: LoadsOnce,
) -> Delivery {
    let received = Rc::new(RefCell::new(Received::default()));
    let client = ntex::rt::spawn({
        let received = Rc::clone(&received);
        async move {
            use ntex::http::body::MessageBody;
            let mut response = response.await;
            let content_type = support::http::field(response.headers(), header::CONTENT_TYPE);
            received.borrow_mut().head = Some((response.status(), content_type));
            wake_the_waiting(&received);
            let mut body = response.take_body();
            // No await between a chunk that the body gives and its record, so
            // `received` holds what the body gave.
            while let Some(chunk) = std::future::poll_fn(|cx| body.poll_next_chunk(cx)).await {
                let chunk = chunk.expect("the body of the page streams without an error");
                received.borrow_mut().body.extend_from_slice(&chunk);
                wake_the_waiting(&received);
            }
        }
    });
    let Gates { mut first, late } = gates;
    let mut while_loading =
        vec![holds_the_load(&mut first, "the page reads its resource", once, &received).await];
    let received_between_the_loads = match late {
        None => {
            first.open();
            None
        }
        Some(mut late) => {
            // Once the stand settled with the first resource held, the client
            // has what the page sends before it creates the late resource.
            support::runtime::settle().await;
            let sent = received.borrow().body.len();
            first.open();
            // Nothing orders what follows the shell after this gate, so its
            // absence is taken once the stand settled.
            while_loading.push(
                holds_the_load(
                    &mut late,
                    "the page reads its late resource",
                    LoadsOnce::ThePageWaits,
                    &received,
                )
                .await,
            );
            let between = Bytes::copy_from_slice(&received.borrow().body[sent..]);
            late.open();
            Some(between)
        }
    };
    support::runtime::within("the body of the page ends", client)
        .await
        .expect("the client reads the page to its end");
    let Received { head, body, .. } = received.take();
    let (status, content_type) = head.expect("the page answered");
    let body = String::from_utf8(body).expect("the body of the page is UTF-8");
    Delivery {
        while_loading,
        received_between_the_loads,
        status,
        content_type,
        loaded: parts_of(body.as_bytes()),
        titled: titled(&body),
    }
}

// The client of a page gets it in the order that the SSR mode of its route and
// the kind of its resource promise relative to the load of the resource. Not
// opened here: a static route, which `static_routes` specifies; a local
// resource, whose fallback Leptos sends itself in each mode; and a page
// without a resource, which `ready_ssr_modes` covers.
lets_expect! {
    expect(support::runtime::run(move || delivery_to(asks, mode, loads, once))) as the_delivery_of_a_page_whose_resource_is_loading {
        let asks = Asks::DocumentLoad;
        let mode = SsrMode::OutOfOrder;
        let loads = Loads::WithoutBlocking;
        let once = LoadsOnce::TheClientHas(SHELL_WITH_THE_FALLBACK);
        to sends_the_shell_with_the_fallback_then_the_loaded_content {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
        }
        // How late the client takes the answer is opened where the
        // specification waits for what the client has; a page whose resource
        // blocks it and an async route send nothing to wait for.
        when the_client_takes_the_answer_late {
            let asks = Asks::DocumentLoadTakenLate;
            to sends_the_shell_with_the_fallback_then_the_loaded_content {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
            }
        }
        when the_resource_blocks_the_response {
            let loads = Loads::Blocking;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                have(while_loading) equal(vec![None]),
                have(status) equal(StatusCode::NOT_FOUND),
                have(content_type) equal(Some(PAGE_CONTENT_TYPE.to_owned())),
                have(loaded) include_the_part(LOADED_CONTENT),
                have(titled) be_true
            }
        }
        when the_page_creates_a_blocking_resource_once_another_is_loaded {
            let loads = Loads::BlockingOnceAnotherIsLoaded;
            to sends_the_shell_then_holds_what_follows_until_the_late_resource_is_loaded {
                have(while_loading) equal(vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE]), Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])]),
                have(received_between_the_loads) equal(Some(Bytes::new())),
                have(status) equal(StatusCode::OK),
                have(loaded.clone()) include_the_part(LOADED_CONTENT),
                have(loaded) include_the_part(LATE_CONTENT)
            }
        }
        // A late blocking resource is not opened for a partially blocked
        // route, which streams as an out-of-order one.
        when the_route_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to sends_the_shell_with_the_fallback_then_the_loaded_content {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
            }
            when the_resource_blocks_the_response {
                let loads = Loads::Blocking;
                let once = LoadsOnce::ThePageWaits;
                to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                    have(while_loading) equal(vec![None]),
                    have(status) equal(StatusCode::NOT_FOUND),
                    have(content_type) equal(Some(PAGE_CONTENT_TYPE.to_owned())),
                    have(loaded) include_the_part(LOADED_CONTENT),
                    have(titled) be_true
                }
            }
        }
        when the_route_renders_in_order {
            let mode = SsrMode::InOrder;
            let once = LoadsOnce::TheClientHas(UP_TO_THE_SUSPENSE);
            to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
            }
            when the_client_takes_the_answer_late {
                let asks = Asks::DocumentLoadTakenLate;
                to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                    equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
                }
            }
            when the_resource_blocks_the_response {
                let loads = Loads::Blocking;
                let once = LoadsOnce::ThePageWaits;
                to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                    equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
                }
            }
            when the_page_creates_a_blocking_resource_once_another_is_loaded {
                let loads = Loads::BlockingOnceAnotherIsLoaded;
                to sends_the_page_up_to_the_suspense_then_holds_what_follows_until_the_late_resource_is_loaded {
                    equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE]), Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: Some(Bytes::new()), status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, LATE_CONTENT, AFTER_SUSPENSE], titled: false })
                }
            }
        }
        // A late blocking resource does not apply to an async route, which
        // renders the whole page before it answers.
        when the_route_renders_async {
            let mode = SsrMode::Async;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
            }
            when the_resource_blocks_the_response {
                let loads = Loads::Blocking;
                to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                    equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
                }
            }
        }
    }
}

// The client of a page that the application mounts by hand with a public
// render builder gets it in the order that the builder promises relative to
// the load of its resource. Not opened here: a blocking resource, which holds
// back the page of each builder alike, as the delivery above specifies; a
// page without a resource, which `public_render_helpers` covers; and a
// navigation of the islands router, which these builders and the routes of a
// listing serve through the same functions, as the delivery to such a
// navigation below specifies for the routes.
lets_expect! {
    expect(support::runtime::run(move || mounted_delivery(mount, once))) as the_delivery_of_a_page_that_a_render_builder_mounts_while_its_resource_is_loading {
        let mount = Mount::Stream;
        let once = LoadsOnce::TheClientHas(SHELL_WITH_THE_FALLBACK);
        to sends_the_shell_with_the_fallback_then_the_loaded_content {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
        }
        when the_builder_takes_additional_context {
            let mount = Mount::StreamWithContext;
            to sends_the_shell_with_the_fallback_then_the_loaded_content {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
            }
            when it_also_takes_replace_blocks {
                let mount = Mount::StreamWithContextAndReplaceBlocks { replace_blocks: false };
                to sends_the_shell_with_the_fallback_then_the_loaded_content {
                    equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
                }
                when replace_blocks_is_set {
                    let mount = Mount::StreamWithContextAndReplaceBlocks { replace_blocks: true };
                    to sends_the_shell_with_the_fallback_then_the_loaded_content {
                        equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
                    }
                }
            }
        }
        // The in-order and async builders have no form with `replace_blocks`.
        when the_builder_renders_in_order {
            let mount = Mount::InOrder;
            let once = LoadsOnce::TheClientHas(UP_TO_THE_SUSPENSE);
            to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
            }
            when the_builder_takes_additional_context {
                let mount = Mount::InOrderWithContext;
                to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                    equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
                }
            }
        }
        when the_builder_renders_async {
            let mount = Mount::Async;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
            }
            when the_builder_takes_additional_context {
                let mount = Mount::AsyncWithContext;
                to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                    equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
                }
            }
        }
    }
}

// The client of a page that a handler of the application renders through
// `handle_response_inner` gets each part once the stream builder of the
// application yields it. A navigation of the islands router is opened in the
// deliveries to it below.
lets_expect! {
    expect(support::runtime::run(move || mounted_delivery(mount, once))) as the_delivery_of_a_page_that_handle_response_inner_renders_while_its_resource_is_loading {
        let mount = Mount::InnerStreamingOutOfOrder;
        let once = LoadsOnce::TheClientHas(SHELL_WITH_THE_FALLBACK);
        to sends_the_shell_with_the_fallback_then_the_loaded_content {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
        }
        when the_stream_builder_collects_the_page_before_it_answers {
            let mount = Mount::InnerCollectingThePage;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
            }
        }
        when the_stream_builder_streams_as_the_request_supports {
            let mount = Mount::InnerStreamingAsTheRequestSupports;
            to sends_the_shell_with_the_fallback_then_the_loaded_content {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
            }
        }
    }
}

// A navigation of the islands router, which reads the whole response and
// parses it without running its scripts, gets the page in order. Not opened
// here: the shell of the file fallback, which renders with the async builder
// as an async route does; a stream builder of an application that ignores
// whether the request supports out-of-order streaming, whose order the
// application chooses; and a static route, which `static_routes` specifies.
#[cfg(all(test, feature = "islands-router"))]
lets_expect! {
    expect(support::runtime::run(move || delivery_to(Asks::NavigationOfTheIslandsRouter, mode, loads, once))) as the_delivery_of_a_page_to_a_navigation_of_the_islands_router {
        let mode = SsrMode::OutOfOrder;
        let loads = Loads::WithoutBlocking;
        let once = LoadsOnce::TheClientHas(UP_TO_THE_SUSPENSE);
        to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
        }
        // A late blocking resource is not opened: the route streams as an
        // in-order one, whose delivery above holds it.
        when the_resource_blocks_the_response {
            let loads = Loads::Blocking;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
            }
        }
        // The kinds of resource are not opened under the routes below: a
        // partially blocked route streams as an out-of-order one, and the
        // in-order and async routes do not depend on the request.
        when the_route_is_partially_blocked {
            let mode = SsrMode::PartiallyBlocked;
            to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
            }
        }
        when the_route_renders_in_order {
            let mode = SsrMode::InOrder;
            to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
                equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
            }
        }
        when the_route_renders_async {
            let mode = SsrMode::Async;
            let once = LoadsOnce::ThePageWaits;
            to sends_nothing_until_the_resource_is_loaded_and_answers_with_the_status_and_the_title_set_by_its_data {
                equal(Delivery { while_loading: vec![None], received_between_the_loads: None, status: StatusCode::NOT_FOUND, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: true })
            }
        }
    }
    // A blocking resource is not opened: it holds back the page of each
    // stream builder alike, as the delivery to a route above specifies.
    expect(support::runtime::run(move || mounted_delivery_to(Asks::NavigationOfTheIslandsRouter, mount, once))) as the_delivery_of_a_page_that_handle_response_inner_renders_to_a_navigation_of_the_islands_router {
        let mount = Mount::InnerStreamingAsTheRequestSupports;
        let once = LoadsOnce::TheClientHas(UP_TO_THE_SUSPENSE);
        to sends_the_page_up_to_the_suspense_then_the_rest_in_place {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, LOADED_CONTENT, AFTER_SUSPENSE], titled: false })
        }
    }
}

// Without the islands router, a request with an `Islands-Router` field is a
// load of the document, so its client gets the page as such a load does. One
// leaf for each kind of stream builder that a navigation changes with the
// islands router; the selection of a page specifies the field for the rest.
#[cfg(all(test, not(feature = "islands-router")))]
lets_expect! {
    expect(support::runtime::run(move || delivery_to(Asks::NavigationOfTheIslandsRouter, SsrMode::OutOfOrder, Loads::WithoutBlocking, LoadsOnce::TheClientHas(SHELL_WITH_THE_FALLBACK)))) as the_delivery_of_a_page_to_a_request_that_names_the_islands_router_without_the_islands_router {
        to sends_the_shell_with_the_fallback_then_the_loaded_content {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
        }
    }
    expect(support::runtime::run(move || mounted_delivery_to(Asks::NavigationOfTheIslandsRouter, Mount::InnerStreamingAsTheRequestSupports, LoadsOnce::TheClientHas(SHELL_WITH_THE_FALLBACK)))) as the_delivery_of_a_page_that_handle_response_inner_renders_to_a_request_that_names_the_islands_router_without_the_islands_router {
        to sends_the_shell_with_the_fallback_then_the_loaded_content {
            equal(Delivery { while_loading: vec![Some(vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE])], received_between_the_loads: None, status: StatusCode::OK, content_type: Some(PAGE_CONTENT_TYPE.to_owned()), loaded: vec![BEFORE_SUSPENSE, FALLBACK_MARKER, AFTER_SUSPENSE, LOADED_CONTENT], titled: false })
        }
    }
}

/// Whether the body of an answer is empty.
#[derive(Debug, PartialEq)]
enum Body {
    Empty,
    NotEmpty,
}

impl Page {
    /// What this answer shows of who answered, and whether its body is empty.
    fn shown(&self) -> (Answered, Body) {
        let body = if self.html.is_empty() {
            Body::Empty
        } else {
            Body::NotEmpty
        };
        (self.answered.clone(), body)
    }
}

/// The answers of a page to `GET` and to `HEAD` side by side.
#[derive(Debug, PartialEq)]
struct HeadParity {
    /// What the answer to `GET` shows of who answered, and its body.
    get: (Answered, Body),
    /// What the answer to `HEAD` shows of who answered, and its body.
    head: (Answered, Body),
    /// Whether both answers carry the same `Content-Type`.
    same_content_type: bool,
}

// The in-memory service bypasses the wire encoder. Body suppression for HEAD
// is checked over a real connection in integration.rs.
fn head_parity(uri: &'static str) -> HeadParity {
    support::runtime::run(move || async move {
        let get = registered_page(MixedApp, mixed_shell, uri, HttpMethod::GET).await;
        let head = registered_page(MixedApp, mixed_shell, uri, HttpMethod::HEAD).await;
        HeadParity {
            get: get.shown(),
            head: head.shown(),
            same_content_type: get.content_type == head.content_type,
        }
    })
}
lets_expect! {
    expect(head_parity(uri)) as head_response_parity {
        let uri = "/out";
        to mirrors_get_status_and_content_type { equal(HeadParity { get: (Answered::without_fields(200), Body::NotEmpty), head: (Answered::without_fields(200), Body::NotEmpty), same_content_type: true }) }
        when the_route_is_missing {
            let uri = "/totally-bogus-path";
            to preserves_the_not_found_result { equal(HeadParity { get: (Answered::without_fields(404), Body::Empty), head: (Answered::without_fields(404), Body::Empty), same_content_type: true }) }
        }
    }
}

#[derive(Clone, Copy)]
enum Helper {
    Stream,
    InOrder,
    Async,
    Inner,
}
async fn helper_page(helper: Helper) -> Page {
    let route = match helper {
        Helper::Stream => crate::render_app_to_stream(unit_shell, leptos_router::Method::Get),
        Helper::InOrder => {
            crate::render_app_to_stream_in_order(unit_shell, leptos_router::Method::Get)
        }
        Helper::Async => crate::render_app_async(unit_shell, leptos_router::Method::Get),
        Helper::Inner => ntex::web::get().to(|req: ntex::web::HttpRequest| {
            crate::handle_response_inner(
                || {},
                unit_shell,
                req,
                ntex::http::Payload::None,
                crate::render::async_stream_builder,
            )
        }),
    };
    let app = test::init_service(NtexApp::new().route("/", route)).await;
    let response = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let content_type = support::http::field(response.headers(), header::CONTENT_TYPE);
    let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    Page {
        answered,
        content_type,
        html,
    }
}
lets_expect! {
    expect(support::runtime::run(move || helper_page(helper))) as public_render_helpers {
        let helper = Helper::Stream;
        to renders_the_app { render_page("Leptos over ntex") }
        when using_the_in_order_helper {
            let helper = Helper::InOrder;
            to renders_the_app { render_page("Leptos over ntex") }
        }
        when using_the_async_helper {
            let helper = Helper::Async;
            to renders_the_app { render_page("Leptos over ntex") }
        }
        when composing_the_low_level_handler {
            let helper = Helper::Inner;
            to renders_the_app { render_page("Leptos over ntex") }
        }
    }
}

/// An extension put on the request passed to `generate_request_and_parts`.
struct Marked;

/// An output of `generate_request_and_parts`.
#[derive(Clone, Copy)]
enum Output {
    Head,
    ServerFnRequest,
}

/// The body passed to `generate_request_and_parts`.
#[derive(Clone, Copy)]
enum PassedBody {
    None,
    Stream,
}

/// The rustdoc of `generate_request_and_parts` makes both of its outputs of
/// the request passed in, and a clone of an ntex `HttpRequest` shares its
/// head, so an extension put on that request after the call is seen in
/// `output`.
fn sees_an_extension_put_on_the_request_after_the_call(output: Output, body: PassedBody) -> bool {
    let req = test::TestRequest::default().to_http_request();
    let passed = req.clone();
    let payload = match body {
        PassedBody::None => ntex::http::Payload::None,
        PassedBody::Stream => ntex::http::Payload::from_stream(futures::stream::iter([Ok::<
            _,
            ntex::http::error::PayloadError,
        >(
            Bytes::from_static(b"body"),
        )])),
    };
    let _scope = crate::RequestScope::new();
    let (server_fn_request, head) =
        crate::generate_request_and_parts(req, payload).expect("a request scope is open");
    passed.extensions_mut().insert(Marked);
    match output {
        Output::Head => head.extensions().contains::<Marked>(),
        Output::ServerFnRequest => server_fn_request.take().0.extensions().contains::<Marked>(),
    }
}
lets_expect! {
    expect(sees_an_extension_put_on_the_request_after_the_call(output, body)) as the_outputs_of_generate_request_and_parts {
        let body = PassedBody::None;
        when the_output_is_the_head {
            let output = Output::Head;
            to shares_the_extensions_of_the_request_passed_in { equal(true) }
            when the_request_carries_a_body {
                let body = PassedBody::Stream;
                to shares_the_extensions_of_the_request_passed_in { equal(true) }
            }
        }
        when the_output_is_the_request_of_the_server_function {
            let output = Output::ServerFnRequest;
            to shares_the_extensions_of_the_request_passed_in { equal(true) }
            when the_request_carries_a_body {
                let body = PassedBody::Stream;
                to shares_the_extensions_of_the_request_passed_in { equal(true) }
            }
        }
    }
}

/// What the request did to the lazy-route prefetch registry before the page
/// pipeline read it.
#[derive(Clone, Copy)]
enum PrefetchRegistry {
    Empty,
    NamesTheLazyRoute,
    WriteLocked,
    Poisoned,
}

/// The split manifest the request provides, if any.
#[derive(Clone, Copy)]
enum SplitManifest {
    Absent,
    ListsTheLazyRoute,
    WriteLocked,
    Poisoned,
}

const LAZY_ROUTE: &str = "lazy_route";

/// The nonce that the application provides for the page, written nowhere
/// else in the fixture.
const FIXTURE_NONCE: &str = "fixture-nonce-of-the-page";

fn hold_write_lock<T: 'static>(value: &ArcStoredValue<T>) {
    std::mem::forget(value.write_value());
}

fn poison<T: 'static>(value: &ArcStoredValue<T>) {
    // `resume_unwind` unwinds without running the panic hook, so the poisoned
    // lock leaves no panic message in the test output.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = value.write_value();
        std::panic::resume_unwind(Box::new(()));
    }));
}

/// Where the nonce of the page comes from.
#[derive(Clone, Copy)]
enum PageNonce {
    /// The adapter provides it.
    OfTheAdapter,
    /// The application provides [`FIXTURE_NONCE`] in place of it.
    OfTheApplication,
}

/// The nonce that application code read on the Owner of the page.
type ReadNonce = std::sync::Arc<std::sync::Mutex<Option<String>>>;

fn prepare_prefetch_state(
    registry: PrefetchRegistry,
    manifest: SplitManifest,
    nonce: PageNonce,
    read_nonce: &ReadNonce,
) {
    match nonce {
        PageNonce::OfTheAdapter => {}
        PageNonce::OfTheApplication => {
            provide_context(leptos::nonce::Nonce::from_value(FIXTURE_NONCE));
        }
    }
    *read_nonce.lock().unwrap() = leptos::nonce::use_nonce().map(|n| n.to_string());
    let prefetches = use_context::<leptos::PrefetchLazyFn>()
        .expect("the page pipeline provides the prefetch registry before the app runs");
    match registry {
        PrefetchRegistry::Empty => {}
        PrefetchRegistry::NamesTheLazyRoute => {
            prefetches.0.write_value().insert(LAZY_ROUTE);
        }
        PrefetchRegistry::WriteLocked => hold_write_lock(&prefetches.0),
        PrefetchRegistry::Poisoned => poison(&prefetches.0),
    }
    let listing = || {
        leptos::WasmSplitManifest(ArcStoredValue::new((
            "/pkg".to_string(),
            [(
                LAZY_ROUTE.to_string(),
                vec![
                    "lazy_route_module".to_string(),
                    "lazy_route_second_module".to_string(),
                ],
            )]
            .into_iter()
            .collect(),
            "__wasm_split.js".to_string(),
        )))
    };
    match manifest {
        SplitManifest::Absent => {}
        SplitManifest::ListsTheLazyRoute => provide_context(listing()),
        SplitManifest::WriteLocked => {
            let manifest = listing();
            hold_write_lock(&manifest.0);
            provide_context(manifest);
        }
        SplitManifest::Poisoned => {
            let manifest = listing();
            poison(&manifest.0);
            provide_context(manifest);
        }
    }
}

/// Renders `/` through the page pipeline, in which the application provides
/// [`FIXTURE_NONCE`], returning the page or the message of a panic that
/// escaped the render.
fn prefetch_page(registry: PrefetchRegistry, manifest: SplitManifest) -> Result<Page, String> {
    prefetch_page_with(registry, manifest, PageNonce::OfTheApplication).map(|(page, _)| page)
}

/// Renders `/` through the page pipeline, with a lazy route requested for
/// prefetch and a split manifest that lists its modules, returning the page
/// with the nonce that application code read, or the message of a panic.
fn prefetch_page_with_nonce(nonce: PageNonce) -> Result<(Page, Option<String>), String> {
    prefetch_page_with(
        PrefetchRegistry::NamesTheLazyRoute,
        SplitManifest::ListsTheLazyRoute,
        nonce,
    )
}

fn prefetch_page_with(
    registry: PrefetchRegistry,
    manifest: SplitManifest,
    nonce: PageNonce,
) -> Result<(Page, Option<String>), String> {
    let read_nonce = ReadNonce::default();
    let read = std::sync::Arc::clone(&read_nonce);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        support::runtime::run(move || async move {
            let route = ntex::web::get().to(move |req: ntex::web::HttpRequest| {
                let read = std::sync::Arc::clone(&read);
                crate::handle_response_inner(
                    move || prepare_prefetch_state(registry, manifest, nonce, &read),
                    unit_shell,
                    req,
                    ntex::http::Payload::None,
                    crate::render::async_stream_builder,
                )
            });
            let app = test::init_service(NtexApp::new().route("/", route)).await;
            let response =
                test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
            let answered = Answered::of_fields(response.status().as_u16(), response.headers());
            let content_type = support::http::field(response.headers(), header::CONTENT_TYPE);
            let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            Page {
                answered,
                content_type,
                html,
            }
        })
    }))
    .map(|page| (page, read_nonce.lock().unwrap().take()))
    .map_err(|panic| {
        panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|m| m.to_string()))
            .unwrap_or_default()
    })
}

fn render_without_panic(marker: &'static str) -> impl Fn(&Result<Page, String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok(page) => render_page(marker)(page),
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

/// Renders the page without a panic and without `fragment` in its body.
fn render_without_panic_or_fragment(
    fragment: String,
) -> impl Fn(&Result<Page, String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok(page) if page.html.contains(&fragment) => Err(AssertionError::new(vec![format!(
            "found {fragment:?} in body {:?}",
            page.html
        )])),
        Ok(page) => render_page("Leptos over ntex")(page),
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

lets_expect! {
    expect(prefetch_page(registry, manifest)) as the_rendered_page {
        let registry = PrefetchRegistry::Empty;
        let manifest = SplitManifest::Absent;
        to renders_the_page { render_without_panic("Leptos over ntex") }
        when a_lazy_route_was_requested_for_prefetch {
            let registry = PrefetchRegistry::NamesTheLazyRoute;
            to renders_the_page { render_without_panic("Leptos over ntex") }
            when the_split_manifest_lists_its_modules {
                let manifest = SplitManifest::ListsTheLazyRoute;
                to preloads_each_module_with_anonymous_cors {
                    render_without_panic(
                        "<link as=\"fetch\" crossorigin=\"anonymous\" href=\"/pkg/lazy_route_module.wasm\" rel=\"preload\" type=\"application/wasm\">"
                    ),
                    render_without_panic(
                        "<link as=\"fetch\" crossorigin=\"anonymous\" href=\"/pkg/lazy_route_second_module.wasm\" rel=\"preload\" type=\"application/wasm\">"
                    )
                }
                to preloads_the_split_script_as_a_module_with_anonymous_cors {
                    render_without_panic(
                        "<link crossorigin=\"anonymous\" href=\"/pkg/__wasm_split.js\" rel=\"modulepreload\""
                    )
                }
                to writes_the_nonce_of_the_page_into_no_crossorigin_attribute {
                    render_without_panic_or_fragment(format!("crossorigin=\"{FIXTURE_NONCE}\""))
                }
            }
            when the_split_manifest_cannot_be_read {
                let manifest = SplitManifest::WriteLocked;
                to still_renders_the_page { render_without_panic("Leptos over ntex") }
                when a_writer_panicked_while_holding_it {
                    let manifest = SplitManifest::Poisoned;
                    to still_renders_the_page { render_without_panic("Leptos over ntex") }
                }
            }
        }
        when the_prefetch_registry_cannot_be_read {
            let registry = PrefetchRegistry::WriteLocked;
            to still_renders_the_page { render_without_panic("Leptos over ntex") }
            when a_writer_panicked_while_holding_it {
                let registry = PrefetchRegistry::Poisoned;
                to still_renders_the_page { render_without_panic("Leptos over ntex") }
            }
        }
    }
}

/// Renders the page with a modulepreload link of the split script whose
/// `nonce` attribute is the nonce that application code read, which is not
/// empty.
fn preload_the_split_script_with_the_nonce_read_by_the_app()
-> impl Fn(&Result<(Page, Option<String>), String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok((_, None)) => Err(AssertionError::new(vec![
            "application code read no nonce of the page".to_string(),
        ])),
        Ok((_, Some(nonce))) if nonce.is_empty() => Err(AssertionError::new(vec![
            "application code read an empty nonce of the page".to_string(),
        ])),
        Ok((page, Some(nonce))) => {
            let link = format!(
                "<link crossorigin=\"anonymous\" href=\"/pkg/__wasm_split.js\" rel=\"modulepreload\" nonce=\"{nonce}\">"
            );
            if page.html.contains(&link) {
                Ok(())
            } else {
                Err(AssertionError::new(vec![format!(
                    "missing {link:?} in body {:?}",
                    page.html
                )]))
            }
        }
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

lets_expect! {
    expect(prefetch_page_with_nonce(nonce)) as the_modulepreload_link_of_a_lazy_route {
        let nonce = PageNonce::OfTheAdapter;
        to carries_the_nonce_of_the_page {
            preload_the_split_script_with_the_nonce_read_by_the_app()
        }
        when the_application_replaced_the_nonce_of_the_page {
            let nonce = PageNonce::OfTheApplication;
            to carries_the_nonce_of_the_page {
                preload_the_split_script_with_the_nonce_read_by_the_app()
            }
        }
    }
}

#[cfg(all(test, feature = "islands-router"))]
mod keyed_lists {
    use super::*;
    use futures::FutureExt;
    use futures::channel::oneshot;
    use leptos_router::hooks::use_params_map;

    /// The render mode of the route that holds the list.
    #[derive(Clone, Copy)]
    enum Mode {
        OutOfOrder,
        PartiallyBlocked,
        InOrder,
        Async,
    }

    impl Mode {
        fn segment(self) -> &'static str {
            match self {
                Mode::OutOfOrder => "out",
                Mode::PartiallyBlocked => "partial",
                Mode::InOrder => "in",
                Mode::Async => "async",
            }
        }
    }

    /// Where the page renders the list.
    #[derive(Clone, Copy, PartialEq)]
    enum Place {
        /// In the body of the route.
        Page,
        /// In the fallback of a `<Suspense>` whose children are pending.
        SuspenseFallback,
        /// In the fallback of an `<ErrorBoundary>` whose children are an error.
        ErrorFallback,
    }

    impl Place {
        const ALL: [Place; 3] = [Place::Page, Place::SuspenseFallback, Place::ErrorFallback];

        fn segment(self) -> &'static str {
            match self {
                Place::Page => "page",
                Place::SuspenseFallback => "suspense",
                Place::ErrorFallback => "error",
            }
        }
    }

    /// The type of the keys the `<For>` gives its items.
    #[derive(Clone, Copy)]
    enum Keys {
        Integers,
        Strings,
        /// Strings that hold the end of an HTML comment and an element.
        Markup,
    }

    impl Keys {
        const ALL: [Keys; 3] = [Keys::Integers, Keys::Strings, Keys::Markup];

        fn segment(self) -> &'static str {
            match self {
                Keys::Integers => "integers",
                Keys::Strings => "strings",
                Keys::Markup => "markup",
            }
        }

        fn list(self) -> AnyView {
            match self {
                Keys::Integers => view! { <IntegerKeys/> }.into_any(),
                Keys::Strings => view! { <StringKeys/> }.into_any(),
                Keys::Markup => view! { <MarkupKeys/> }.into_any(),
            }
        }
    }

    thread_local! {
        // Holds the children of the `<Suspense>` pending until the fixture has
        // the response, whose first chunk carries the fallback.
        static CHILDREN_RELEASE: std::cell::RefCell<Option<oneshot::Receiver<()>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn IntegerKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| [1, 2] key=|number| *number children=|number| view! { <li>{number}</li> }/>
            </ul>
        }
    }

    #[component]
    fn StringKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| ["ada", "bob"] key=|name| *name children=|name| view! { <li>{name}</li> }/>
            </ul>
        }
    }

    #[component]
    fn MarkupKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| ["--><b>ada</b>"] key=|name| *name children=|_| view! { <li>"item"</li> }/>
            </ul>
        }
    }

    /// The list that the route parameters `place` and `keys` name, by the
    /// segments that [`keyed_list_page`] builds the path of.
    #[component]
    fn KeyedList() -> impl IntoView {
        let params = use_params_map();
        let segment = |name: &str| {
            params
                .with_untracked(|params| params.get(name))
                .unwrap_or_default()
        };
        let place = Place::ALL
            .into_iter()
            .find(|place| place.segment() == segment("place"))
            .expect("the path names a place of the fixture");
        let keys = Keys::ALL
            .into_iter()
            .find(|keys| keys.segment() == segment("keys"))
            .expect("the path names keys of the fixture");
        match place {
            Place::Page => keys.list(),
            Place::SuspenseFallback => {
                let release = CHILDREN_RELEASE
                    .with(|release| release.borrow_mut().take())
                    .expect("the fixture holds the children of the Suspense")
                    .shared();
                view! {
                    <Suspense fallback=move || keys.list()>
                        {move || {
                            let release = release.clone();
                            Suspend::new(async move {
                                let _ = release.await;
                                view! { <p>"resolved"</p> }
                            })
                        }}
                    </Suspense>
                }
                .into_any()
            }
            Place::ErrorFallback => view! {
                <ErrorBoundary fallback=move |_| keys.list()>
                    {Err::<(), _>(std::fmt::Error)}
                </ErrorBoundary>
            }
            .into_any(),
        }
    }

    #[component]
    fn KeyedListApp() -> impl IntoView {
        provide_meta_context();
        view! {
            <Router><main><Routes fallback=|| ()>
                <Route path=path!("/out/:place/:keys") view=KeyedList/>
                <Route path=path!("/partial/:place/:keys") ssr=SsrMode::PartiallyBlocked view=KeyedList/>
                <Route path=path!("/in/:place/:keys") ssr=SsrMode::InOrder view=KeyedList/>
                <Route path=path!("/async/:place/:keys") ssr=SsrMode::Async view=KeyedList/>
            </Routes></main></Router>
        }
    }

    fn keyed_list_shell() -> impl IntoView {
        view! { <!DOCTYPE html><html><head><MetaTags/></head><body><KeyedListApp/></body></html> }
    }

    async fn keyed_list_page(asks: Asks, mode: Mode, place: Place, keys: Keys) -> Page {
        let routes = crate::generate_route_list(KeyedListApp);
        let app = test::init_service(NtexApp::new().leptos_routes(routes, keyed_list_shell)).await;
        let release = (place == Place::SuspenseFallback).then(|| {
            let (release, pending) = oneshot::channel();
            CHILDREN_RELEASE.with(|slot| *slot.borrow_mut() = Some(pending));
            release
        });
        let uri = format!("/{}/{}/{}", mode.segment(), place.segment(), keys.segment());
        let response = test::call_service(&app, asks.request(&uri).to_request()).await;
        // The response holds its first chunk, so the fallback is out before
        // the children resolve.
        if let Some(release) = release {
            let _ = release.send(());
        }
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let content_type = support::http::field(response.headers(), header::CONTENT_TYPE);
        let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        Page {
            answered,
            content_type,
            html,
        }
    }

    const INTEGER_ITEMS: &str =
        "<!--bo-item-1--><li>1</li><!--bc-item-1--><!--bo-item-2--><li>2</li><!--bc-item-2-->";
    const STRING_ITEMS: &str = r#"<!--bo-item-"ada"--><li>ada</li><!--bc-item-"ada"--><!--bo-item-"bob"--><li>bob</li><!--bc-item-"bob"-->"#;
    const MARKUP_ITEMS: &str =
        r#"<!--bo-item-"--><b>ada</b>"--><li>item</li><!--bc-item-"--><b>ada</b>"-->"#;

    // The children of the `<Suspense>` of this fixture resolve to a view, which
    // leptos 0.8.23 awaits in an in-order or async route and renders in place
    // of the fallback, so the fallback of that `<Suspense>` while it is pending
    // is a place of the out-of-order and partially blocked routes only.
    lets_expect! {
        expect(support::runtime::run(move || keyed_list_page(asks, mode, place, keys))) as keyed_list_markers {
            let asks = Asks::DocumentLoad;
            let mode = Mode::OutOfOrder;
            let place = Place::Page;
            let keys = Keys::Integers;
            to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
            when the_keys_are_strings {
                let keys = Keys::Strings;
                to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
            }
            when the_keys_hold_markup {
                let keys = Keys::Markup;
                to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
            }
            when the_route_renders_partially_blocked {
                let mode = Mode::PartiallyBlocked;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_route_renders_in_order {
                let mode = Mode::InOrder;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_route_renders_async {
                let mode = Mode::Async;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_list_is_the_fallback_of_a_pending_suspense {
                let place = Place::SuspenseFallback;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
                when the_route_renders_partially_blocked {
                    let mode = Mode::PartiallyBlocked;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
            }
            when the_list_is_the_fallback_of_an_error_boundary {
                let place = Place::ErrorFallback;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
                when the_route_renders_partially_blocked {
                    let mode = Mode::PartiallyBlocked;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
                when the_route_renders_in_order {
                    let mode = Mode::InOrder;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
                when the_route_renders_async {
                    let mode = Mode::Async;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
            }
            // A navigation selects only which branching stream an
            // out-of-order or partially blocked route sends, so the keys and
            // the fallback of an error boundary are not opened under it; the
            // fallback of a pending `<Suspense>` does not apply, since the
            // in-order stream sent to a navigation awaits its children.
            when the_page_is_requested_by_a_navigation_of_the_islands_router {
                let asks = Asks::NavigationOfTheIslandsRouter;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_route_renders_partially_blocked {
                    let mode = Mode::PartiallyBlocked;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                }
                when the_route_renders_in_order {
                    let mode = Mode::InOrder;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                }
                when the_route_renders_async {
                    let mode = Mode::Async;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                }
            }
        }
    }
}
