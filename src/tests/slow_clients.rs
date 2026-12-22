//! How much of a large response a client has to take before the HTTP/1
//! service of ntex ends a write backpressure of the connection, for the
//! answers of the adapter whose length the application or the site decides.
//!
//! ntex 4.13 gives each write backpressure one write timeout
//! (`HttpServiceConfig::set_write_timeout`), so that amount is what a slow
//! client has to take within the timeout. The stand turns the timeout off and
//! counts bytes: no leaf depends on the speed of the machine. It also counts
//! what is left after the last write backpressure of a response: ntex can close
//! the connection then, and gives that rest a limited time alone.

use super::*;
use lets_expect::*;
use ntex::{
    http::{HttpServiceConfig, StatusCode},
    io::IoConfig,
    time::Seconds,
    web::{self, App, HttpResponse, ServiceConfig, WebAppConfig},
};
use server_fn::{ServerFn, error::ServerFnError};
use support::{
    http::Call,
    root::TempRoot,
    wire::{self, Body, Framing, MemoryPeer, Version},
};

/// The write backpressure threshold of the connections of the stand.
const THRESHOLD: usize = 256 * 1024;

/// The byte that fills a response. Neither JSON, CBOR nor HTML escapes it,
/// and the markup around it has none.
const FILL: char = '~';

/// The number of [`FILL`] in a response of the stand, which the context of a
/// server function holds.
#[derive(Clone, Copy)]
struct Size(usize);

/// [`FILL`] as many times as the [`Size`] of the context says.
fn filled() -> String {
    String::from(FILL).repeat(expect_context::<Size>().0)
}

#[server(name = LargeText, prefix = "/api", endpoint = "large_text", server = crate::NtexServerFnBackend)]
async fn large_text() -> Result<String, ServerFnError> {
    Ok(filled())
}

#[server(name = LargeBytes, prefix = "/api", endpoint = "large_bytes", output = server_fn::codec::Cbor, server = crate::NtexServerFnBackend)]
async fn large_bytes() -> Result<String, ServerFnError> {
    Ok(filled())
}

#[server(name = LargeItem, prefix = "/api", endpoint = "large_item", output = server_fn::codec::StreamingText, server = crate::NtexServerFnBackend)]
async fn large_item() -> Result<server_fn::codec::TextStream, ServerFnError> {
    let item = filled();
    Ok(server_fn::codec::TextStream::from(futures::stream::iter([
        item,
    ])))
}

#[server(name = LargeError, prefix = "/api", endpoint = "large_error", server = crate::NtexServerFnBackend)]
async fn large_error() -> Result<String, ServerFnError> {
    Err(ServerFnError::new(filled()))
}

fn large_answer() -> MwRes {
    MwRes::from(HttpResponse::Ok().body(filled()))
}

#[server(name = LargeMiddleware, prefix = "/api", endpoint = "large_middleware", server = crate::NtexServerFnBackend)]
#[middleware(ShortCircuitLayer(large_answer))]
async fn large_middleware() -> Result<String, ServerFnError> {
    Ok("unreachable: the middleware answers before the function runs".into())
}

/// Pages with `size` times [`FILL`]: `/page`, rendered for each request,
/// `/published`, a static route, and `/unpublished`, a static route whose
/// render sets `410 Gone`, so that its page is not published.
#[component]
fn LargePages(size: usize) -> impl IntoView {
    let text = move || String::from(FILL).repeat(size);
    view! {
        <Router>
            <Routes fallback=|| view! { <p>"Not Found"</p> }>
                <Route path=path!("/page") ssr=SsrMode::Async view=move || view! { <p>{text()}</p> } />
                <Route
                    path=path!("/published")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=move || view! { <p>{text()}</p> }
                />
                <Route
                    path=path!("/unpublished")
                    ssr=SsrMode::Static(StaticRoute::new())
                    view=move || {
                        if let Some(response) = use_context::<crate::ResponseOptions>() {
                            response.set_status(StatusCode::GONE);
                        }
                        view! { <p>{text()}</p> }
                    }
                />
            </Routes>
        </Router>
    }
}

/// Where the body of a response comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    FunctionText,
    FunctionBytes,
    /// The only item of the stream that a server function returns.
    FunctionItem,
    FunctionError,
    FunctionMiddleware,
    /// A handler of the application that runs the service of
    /// `get_server_fn_service` itself.
    OwnHandler,
    Page,
    UnpublishedPage,
    /// The page of a static route, sent from its stored file.
    PublishedPage,
    SiteFile,
}

impl Source {
    fn call(self) -> Call {
        match self {
            Source::FunctionText => Call::post("/api/large_text"),
            Source::FunctionBytes => Call::post("/api/large_bytes"),
            Source::FunctionItem => Call::post("/api/large_item"),
            Source::FunctionError => Call::post("/api/large_error"),
            Source::FunctionMiddleware => Call::post("/api/large_middleware"),
            Source::OwnHandler => Call::post("/own"),
            Source::Page => Call::get("/page"),
            Source::UnpublishedPage => Call::get("/unpublished"),
            Source::PublishedPage => Call::get("/published"),
            Source::SiteFile => Call::get("/large.txt"),
        }
        .header("host", "example.test")
        .header("content-type", "application/x-www-form-urlencoded")
    }
}

/// The options of a site at `root`, which gets the file `large.txt` of
/// `size` times [`FILL`].
fn site(root: &TempRoot, size: usize) -> LeptosOptions {
    std::fs::write(root.join("large.txt"), String::from(FILL).repeat(size))
        .expect("the site takes a file");
    LeptosOptions::builder()
        .output_name("slow_clients")
        .site_root(root.to_string_lossy().into_owned())
        .build()
}

/// The handler of [`Source::OwnHandler`]: runs the service of [`LargeText`]
/// under an Owner of its own with `size` in its context.
async fn own_handler(
    size: usize,
    req: web::HttpRequest,
    payload: web::types::Payload,
) -> HttpResponse {
    let mut service = crate::get_server_fn_service(LargeText::PATH, req.method())
        .expect("the function is registered");
    let owner = Owner::new();
    owner.with(|| provide_context(Size(size)));
    let answer = owner.with(|| {
        leptos::reactive::computed::ScopedFuture::new(
            service.run(crate::NtexRequest::from((req, payload.into_inner()))),
        )
    });
    answer.await.take()
}

/// Registers the routes of each [`Source`] with responses of `size`, and
/// `/short`, whose response is short.
fn routes(cfg: &mut ServiceConfig, size: usize) {
    let app = move || view! { <LargePages size /> };
    let (pages, _) = crate::generate_route_list_with_ssg(app);
    cfg.route(
        "/api/{tail}*",
        crate::handle_server_fns_with_context(move || provide_context(Size(size))),
    );
    cfg.route(
        "/own",
        web::post().to(move |req: web::HttpRequest, payload: web::types::Payload| {
            own_handler(size, req, payload)
        }),
    );
    cfg.route("/short", web::get().to(|| async { "short" }));
    crate::register_leptos_routes(cfg, pages, app);
    cfg.route(
        "/{tail}*",
        crate::file_and_error_handler(|_: LeptosOptions| view! { <p>"Missing"</p> }),
    );
}

/// What becomes of the connection after the response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Connection {
    /// It stays open, and the client sent the request for `/short` after the
    /// one for the response, which asks to close it.
    Stays,
    /// It closes, as the request asks.
    Closes,
}

/// What a client that reads [`wire::READ_ALLOWANCE`] at a time took of one
/// response.
#[derive(Clone, Copy, Debug)]
struct Taken {
    /// The number of [`FILL`] asked for.
    size: usize,
    /// The length of the longest run of [`FILL`] in the body that arrived.
    arrived: usize,
    /// The most bytes that the client took within one write backpressure of
    /// the connection.
    in_one_backpressure: usize,
    /// The bytes that the client took after the last write backpressure of
    /// the connection ended.
    after_the_last: usize,
}

/// Takes the response of `size` from `source` over `connection`, once it
/// brought a write backpressure about, and what the connection carries after
/// it.
async fn taken(source: Source, connection: Connection, size: usize) -> Taken {
    let root = TempRoot::new("slow_clients");
    let options = site(&root, size);
    let shared = ntex::SharedCfg::new("slow-client-stand")
        .add(
            IoConfig::new()
                .set_write_backpressure(THRESHOLD)
                // So that the end of the connection cuts no response either.
                .set_shutdown_timeout(Seconds(u16::MAX))
                .set_metrics(true),
        )
        .add(HttpServiceConfig::new().set_write_timeout(Seconds::ZERO))
        .build();
    let backpressure = || {
        let metrics = shared.get::<IoConfig>().metrics().snapshot();
        (
            metrics.write_backpressure,
            metrics.write_backpressure_active == 1,
        )
    };
    let mut peer = MemoryPeer::connector(
        shared.clone(),
        App::new()
            .with_config(WebAppConfig::new().set_value(options))
            .configure(move |cfg: &mut ServiceConfig| routes(cfg, size)),
    )();
    let closing = |call: Call| call.header("connection", "close");
    let send = |call: &Call| {
        peer.send(&wire::request(
            call,
            Version::Http11,
            Framing::ContentLength,
        ));
    };
    let call = match connection {
        Connection::Stays => source.call(),
        Connection::Closes => closing(source.call()),
    };
    send(&call);
    if connection == Connection::Stays {
        send(&closing(Call::get("/short").header("host", "example.test")));
    }
    // A file is read on another thread, so a client that reads at once may
    // keep up with it.
    support::runtime::within("the write backpressure of the response", async {
        while !backpressure().1 {
            support::runtime::settle().await;
        }
    })
    .await;
    let (mut most, mut current, mut after_the_last) = (0, 0, 0);
    let mut before = backpressure();
    loop {
        let read = peer.more().await;
        if read == 0 {
            break;
        }
        let after = backpressure();
        if before.1 {
            current += read;
            most = most.max(current);
            after_the_last = 0;
        } else {
            after_the_last += read;
        }
        if after != before {
            current = 0;
        }
        before = after;
    }
    let body = match peer.response(&call).await.body {
        Body::Complete(bytes) => bytes,
        Body::Forbidden => panic!("the response of {source:?} has a body"),
    };
    Taken {
        size,
        arrived: body
            .split(|&byte| byte != FILL as u8)
            .map(<[u8]>::len)
            .max()
            .unwrap_or(0),
        in_one_backpressure: most,
        after_the_last,
    }
}

/// [`taken`] for each of `sizes`.
fn taken_of(source: Source, connection: Connection, sizes: &'static [usize]) -> Vec<Taken> {
    support::runtime::run(move || async move {
        let mut found = Vec::new();
        for &size in sizes {
            found.push(taken(source, connection, size).await);
        }
        found
    })
}

/// Each response arrived whole and asked the client for at most `limit`
/// bytes within one write backpressure.
fn arrive_whole_within(limit: usize) -> impl Fn(&Vec<Taken>) -> AssertionResult {
    move |found| {
        let unlike: Vec<String> = found
            .iter()
            .filter(|taken| taken.arrived != taken.size || taken.in_one_backpressure > limit)
            .map(|taken| format!("{taken:?}"))
            .collect();
        if unlike.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected whole responses with at most {limit} bytes in one write backpressure, got {unlike:?}"
            )]))
        }
    }
}

/// Each response left the client at most `limit` bytes after the last write
/// backpressure.
fn leave_at_most(limit: usize) -> impl Fn(&Vec<Taken>) -> AssertionResult {
    move |found| {
        let longer: Vec<String> = found
            .iter()
            .filter(|taken| taken.after_the_last > limit)
            .map(|taken| format!("{taken:?}"))
            .collect();
        if longer.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected at most {limit} bytes after the last write backpressure, got {longer:?}"
            )]))
        }
    }
}

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

lets_expect! {
    expect(taken_of(source, connection, sizes)) as a_large_response_to_a_client_that_reads_slowly {
        let source = Source::FunctionText;
        let connection = Connection::Stays;
        let sizes: &'static [usize] = &[384 * KIB, 4 * MIB];
        to asks_for_a_bounded_part_of_it_at_a_time_and_at_its_end { arrive_whole_within(448 * 1024), leave_at_most(132 * 1024) }
        when the_connection_closes_after_it {
            let connection = Connection::Closes;
            to asks_for_a_bounded_part_of_it_at_a_time_and_at_its_end { arrive_whole_within(448 * 1024), leave_at_most(132 * 1024) }
        }
        when it_is_the_result_of_a_function_as_bytes {
            let source = Source::FunctionBytes;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when it_is_one_item_of_the_stream_of_a_function {
            let source = Source::FunctionItem;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when it_is_the_error_of_a_function {
            let source = Source::FunctionError;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when it_is_the_answer_of_the_middleware_of_a_function {
            let source = Source::FunctionMiddleware;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when a_handler_of_the_application_returns_it_from_the_service_of_the_function {
            let source = Source::OwnHandler;
            to asks_for_a_bounded_part_of_it_at_a_time_and_at_its_end { arrive_whole_within(448 * 1024), leave_at_most(132 * 1024) }
        }
        when it_is_a_rendered_page {
            let source = Source::Page;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when it_is_a_static_page_that_is_not_published {
            let source = Source::UnpublishedPage;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(448 * 1024) }
        }
        when it_is_a_published_static_page {
            let source = Source::PublishedPage;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(256 * 1024) }
        }
        when it_is_a_file_of_the_site {
            let source = Source::SiteFile;
            to asks_for_a_bounded_part_of_it_at_a_time { arrive_whole_within(256 * 1024) }
        }
    }
}
