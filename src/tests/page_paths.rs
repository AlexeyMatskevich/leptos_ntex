//! The path that the Leptos router of a page reads for the path of a
//! request, and the answer to a request whose path the page refuses, by the
//! route of the adapter that renders the page, by the method of the request
//! and by the stand that delivers the request.
//!
//! [`routes`] takes the routes from the names of the class
//! `ApplicationRoute` of the public surface: each listing of a mode of
//! [`MODES`] for each method of [`LISTED`] by `LeptosRoutes` on the `App`,
//! by `register_leptos_routes` and by each `leptos_routes_service*`, the
//! route of each `render_app_*` builder for each method of [`LISTED`], a
//! handler of the application that calls `handle_response_inner`, and the
//! route of each `file_and_error_handler*` at a path without a file. Each
//! is mounted at `<its prefix>/{tail}*` in one application, whose pages
//! render [`Located`]. A request of a method asks each route that takes that
//! method, by [`Mounted::takes`], for its prefix followed by the rest of a
//! path, on each stand of [`Stand::ALL`]. The last table asks
//! `PageUrl::of` for the URL of a request target.

use super::*;
use crate::NtexRouteListing;
use crate::path::PathRefusal;
use crate::render::PageUrl;
use crate::tests::support::{
    h2::H2Peer,
    http::{Call, Head, call},
    runtime,
    surface::{Runs, SURFACE},
    wire::{self, Delimiter, Framing, MemoryPeer, Version},
};
use leptos::config::LeptosOptions;
use leptos_router::{Method as Listed, hooks::use_location};
use lets_expect::*;
use ntex::web::{App as NtexApp, HttpRequest, ServiceConfig, test, types::Payload};

/// The modes of the listings: each mode of `SsrMode` that renders a page for
/// each request. `SsrMode::Static` is left out: the paths that a static
/// route answers, and its answer to another spelling of a path, are held by
/// the specifications of `src/tests/static_routes.rs`, such as
/// `the_static_path_rejection` and `the_static_alias_request`.
const MODES: [SsrMode; 4] = [
    SsrMode::OutOfOrder,
    SsrMode::PartiallyBlocked,
    SsrMode::InOrder,
    SsrMode::Async,
];

/// The methods that the listings and the builders list: `GET`, and `POST`
/// for a method other than `GET`.
const LISTED: [Listed; 2] = [Listed::Get, Listed::Post];

/// The names of the class `ApplicationRoute` of the public surface whose
/// routes render no page: they serve server functions.
const NOT_PAGES: [&str; 2] = ["handle_server_fns", "handle_server_fns_with_context"];

/// The `Content-Type` of a page.
const PAGE_TYPE: &str = "text/html; charset=utf-8";

/// The page of each route: the pathname of the location that the Leptos
/// router reads, between `location[` and `]`.
#[component]
fn Located() -> impl IntoView {
    let pathname = use_location().pathname;
    view! { <p>{move || format!("location[{}]", pathname.get())}</p> }
}

/// The page of the Leptos route `name`: `route[<name>]`, then [`Located`].
#[component]
fn Named(name: &'static str) -> impl IntoView {
    view! {
        <p>{format!("route[{name}]")}</p>
        <Located />
    }
}

/// The application of each route. Its Leptos routes, in their order:
/// `/:prefix/about`, whose page is `about`, `/:prefix/:slug`, whose page is
/// `slug`, and a route that takes every path, whose page is [`Located`]
/// alone, as is the page of its fallback.
#[component]
fn LocatedApp() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| view! { <Located /> }>
                <Route path=path!("/:prefix/about") view=|| view! { <Named name="about" /> } />
                <Route path=path!("/:prefix/:slug") view=|| view! { <Named name="slug" /> } />
                <Route path=path!("/*any") view=Located />
            </Routes>
        </Router>
    }
}

/// The name of `mode` in a prefix. The match has no catch-all arm: a mode
/// that `SsrMode` gains fails to compile here, and [`MODES`] is then to be
/// reviewed for it.
fn mode_name(mode: &SsrMode) -> &'static str {
    match mode {
        SsrMode::OutOfOrder => "out-of-order",
        SsrMode::PartiallyBlocked => "partially-blocked",
        SsrMode::InOrder => "in-order",
        SsrMode::Async => "async",
        SsrMode::Static(_) => "static",
    }
}

/// The name of `listed` in a prefix.
///
/// # Panics
///
/// On a method outside [`LISTED`]: the table is then to be reviewed.
fn listed_name(listed: Listed) -> &'static str {
    match listed {
        Listed::Get => "get",
        Listed::Post => "post",
        other => panic!("{other:?} is not of LISTED; review the routes of the pages"),
    }
}

/// What renders a page at a prefix.
#[derive(Clone, Debug)]
enum Renders {
    /// A listing of `mode` for the method by `LeptosRoutes` on the `App`.
    OnTheApp(SsrMode, Listed),
    /// A listing of `mode` for the method by `register_leptos_routes`.
    Registered(SsrMode, Listed),
    /// A listing of `mode` for the method by `leptos_routes_service` or,
    /// with `true`, by `leptos_routes_service_with_context`.
    Service(SsrMode, Listed, bool),
    /// The route of the builder `name` of the public surface for the
    /// method. `render_app_to_stream_with_context_and_replace_blocks` is
    /// called with `replace_blocks` set.
    Builder(&'static str, Listed),
    /// A handler of the application, bound for every method, that calls
    /// `handle_response_inner`.
    HandleResponseInner,
    /// The route of `file_and_error_handler` or, with `true`, of
    /// `file_and_error_handler_with_context`, whose shell is
    /// [`LocatedApp`]; no file is under its site root.
    Fallback(bool),
}

/// A route: its prefix, and what renders a page there.
#[derive(Clone, Debug)]
struct Mounted {
    prefix: String,
    renders: Renders,
}

impl Mounted {
    /// The status of a page that this route renders: `404` for the shell of
    /// a fallback, `200` for any other page.
    fn page_status(&self) -> u16 {
        match self.renders {
            Renders::Fallback(_) => 404,
            _ => 200,
        }
    }

    /// The methods of the requests that the leaves send to this route: for
    /// a listing or a builder of `GET`, `GET` and `HEAD`, and of another
    /// method, that method; for the handler of the application, `GET`,
    /// `HEAD` and `POST`; for a fallback, `GET` and `HEAD`, since it answers
    /// a request of another method without a page, as the documentation of
    /// `file_and_error_handler` says.
    ///
    /// # Panics
    ///
    /// On a method outside [`LISTED`]: the table is then to be reviewed.
    fn takes(&self) -> &'static [&'static str] {
        match &self.renders {
            Renders::OnTheApp(_, listed)
            | Renders::Registered(_, listed)
            | Renders::Service(_, listed, _)
            | Renders::Builder(_, listed) => match listed {
                Listed::Get => &["GET", "HEAD"],
                Listed::Post => &["POST"],
                other => panic!("{other:?} is not of LISTED; review the routes of the pages"),
            },
            Renders::HandleResponseInner => &["GET", "HEAD", "POST"],
            Renders::Fallback(_) => &["GET", "HEAD"],
        }
    }
}

/// The routes of the names of the class `ApplicationRoute` of the public
/// surface less those of [`NOT_PAGES`], in the order of [`SURFACE`].
///
/// # Panics
///
/// On a name of that class that this table does not know, or a name of
/// [`NOT_PAGES`] outside that class: the table is then to be reviewed.
fn routes() -> Vec<Mounted> {
    for name in NOT_PAGES {
        assert!(
            SURFACE.contains(&(name, Runs::ApplicationRoute)),
            "{name} is not of the class ApplicationRoute; review the routes of the pages"
        );
    }
    let mut routes = Vec::new();
    for (name, runs) in SURFACE {
        if *runs != Runs::ApplicationRoute || NOT_PAGES.contains(name) {
            continue;
        }
        match *name {
            "LeptosRoutes" => routes.extend(MODES.iter().flat_map(|mode| {
                LISTED.map(|listed| Mounted {
                    prefix: format!("/leptos-routes-{}-{}", mode_name(mode), listed_name(listed)),
                    renders: Renders::OnTheApp(mode.clone(), listed),
                })
            })),
            "register_leptos_routes" => routes.extend(MODES.iter().flat_map(|mode| {
                LISTED.map(|listed| Mounted {
                    prefix: format!(
                        "/register-leptos-routes-{}-{}",
                        mode_name(mode),
                        listed_name(listed)
                    ),
                    renders: Renders::Registered(mode.clone(), listed),
                })
            })),
            "leptos_routes_service" | "leptos_routes_service_with_context" => {
                routes.extend(MODES.iter().flat_map(|mode| {
                    LISTED.map(|listed| Mounted {
                        prefix: format!("/{name}-{}-{}", mode_name(mode), listed_name(listed)),
                        renders: Renders::Service(
                            mode.clone(),
                            listed,
                            *name == "leptos_routes_service_with_context",
                        ),
                    })
                }))
            }
            "render_app_to_stream"
            | "render_app_to_stream_in_order"
            | "render_app_async"
            | "render_app_to_stream_with_context"
            | "render_app_to_stream_with_context_and_replace_blocks"
            | "render_app_to_stream_in_order_with_context"
            | "render_app_async_with_context" => routes.extend(LISTED.map(|listed| Mounted {
                prefix: format!("/{name}-{}", listed_name(listed)),
                renders: Renders::Builder(name, listed),
            })),
            "handle_response_inner" => routes.push(Mounted {
                prefix: format!("/{name}"),
                renders: Renders::HandleResponseInner,
            }),
            "file_and_error_handler" | "file_and_error_handler_with_context" => {
                routes.push(Mounted {
                    prefix: format!("/{name}"),
                    renders: Renders::Fallback(*name == "file_and_error_handler_with_context"),
                })
            }
            other => panic!(
                "{other} is of the class ApplicationRoute and has no route here; review the routes of the pages"
            ),
        }
    }
    routes
}

/// The route of the builder `name` for `listed`.
fn builder_route(name: &str, listed: Listed) -> ntex::web::Route<()> {
    match name {
        "render_app_to_stream" => crate::render_app_to_stream(LocatedApp, listed),
        "render_app_to_stream_in_order" => crate::render_app_to_stream_in_order(LocatedApp, listed),
        "render_app_async" => crate::render_app_async(LocatedApp, listed),
        "render_app_to_stream_with_context" => {
            crate::render_app_to_stream_with_context(|| {}, LocatedApp, listed)
        }
        "render_app_to_stream_with_context_and_replace_blocks" => {
            crate::render_app_to_stream_with_context_and_replace_blocks(
                || {},
                LocatedApp,
                listed,
                true,
            )
        }
        "render_app_to_stream_in_order_with_context" => {
            crate::render_app_to_stream_in_order_with_context(|| {}, LocatedApp, listed)
        }
        "render_app_async_with_context" => {
            crate::render_app_async_with_context(|| {}, LocatedApp, listed)
        }
        other => panic!("{other} is not a builder of a route of a page"),
    }
}

/// The handler of the application that calls `handle_response_inner`.
async fn inner(req: HttpRequest, payload: Payload) -> ntex::web::HttpResponse {
    crate::handle_response_inner(
        || {},
        LocatedApp,
        req,
        payload.into_inner(),
        crate::render::async_stream_builder,
    )
    .await
}

/// The listing of `mode` for `listed` at `prefix`.
fn listing(prefix: &str, mode: &SsrMode, listed: Listed) -> NtexRouteListing {
    NtexRouteListing::new(
        format!("{prefix}/{{tail}}*"),
        mode.clone(),
        [listed],
        Vec::new(),
    )
}

/// Mounts on `cfg` each route of `routes` that is not a listing on the `App`.
fn configure(cfg: &mut ServiceConfig, routes: &[Mounted]) {
    let registered = routes
        .iter()
        .filter_map(|mounted| match &mounted.renders {
            Renders::Registered(mode, listed) => Some(listing(&mounted.prefix, mode, *listed)),
            _ => None,
        })
        .collect();
    crate::register_leptos_routes(cfg, registered, LocatedApp);
    let served = |with_context: bool| {
        routes
            .iter()
            .filter_map(|mounted| match &mounted.renders {
                Renders::Service(mode, listed, context) if *context == with_context => {
                    Some(listing(&mounted.prefix, mode, *listed))
                }
                _ => None,
            })
            .collect()
    };
    cfg.service(crate::leptos_routes_service(served(false), LocatedApp));
    cfg.service(crate::leptos_routes_service_with_context(
        served(true),
        || {},
        LocatedApp,
    ));
    for mounted in routes {
        let pattern = format!("{}/{{tail}}*", mounted.prefix);
        match &mounted.renders {
            Renders::OnTheApp(..) | Renders::Registered(..) | Renders::Service(..) => {}
            Renders::Builder(name, listed) => {
                cfg.route(&pattern, builder_route(name, *listed));
            }
            Renders::HandleResponseInner => {
                cfg.route(&pattern, ntex::web::route().to(inner));
            }
            Renders::Fallback(false) => {
                cfg.route(
                    &pattern,
                    crate::file_and_error_handler(|_: LeptosOptions| view! { <LocatedApp /> }),
                );
            }
            Renders::Fallback(true) => {
                cfg.route(
                    &pattern,
                    crate::file_and_error_handler_with_context(
                        || {},
                        |_: LeptosOptions| view! { <LocatedApp /> },
                    ),
                );
            }
        }
    }
}

/// The application of `routes` over the site root `$root`.
macro_rules! application {
    ($routes:expr, $root:expr) => {{
        let routes: Vec<Mounted> = $routes;
        let on_the_app = routes
            .iter()
            .filter_map(|mounted| match &mounted.renders {
                Renders::OnTheApp(mode, listed) => Some(listing(&mounted.prefix, mode, *listed)),
                _ => None,
            })
            .collect();
        NtexApp::new()
            .with_config(
                ntex::web::WebAppConfig::new().set_value(
                    LeptosOptions::builder()
                        .output_name("page_paths")
                        .site_root($root)
                        .build(),
                ),
            )
            .configure(move |cfg| {
                crate::register_leptos_routes(cfg, on_the_app, LocatedApp);
                configure(cfg, &routes);
            })
    }};
}

/// How a request reaches the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    /// A request built in the process, with `ntex::web::test`.
    InProcess,
    /// The bytes of the request in the HTTP version, without a `connection`
    /// line, read by the HTTP/1 service of ntex.
    Wire(Version),
    /// A stream of the HTTP/2 service of ntex.
    Http2,
}

impl Stand {
    const ALL: [Self; 4] = [
        Self::InProcess,
        Self::Wire(Version::Http11),
        Self::Wire(Version::Http10),
        Self::Http2,
    ];
}

/// What a request saw: what its answer shows of who answered, the values
/// of its `Content-Type` lines, and a text that its body shows, if the body
/// shows one.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    answered: Answered,
    content_type: Vec<String>,
    text: Option<String>,
}

/// The whole of `body`, as text.
fn whole(body: &[u8]) -> Option<String> {
    Some(String::from_utf8_lossy(body).into_owned())
}

/// The text between `<mark>[` and `]` in `body`.
fn marked(body: &[u8], mark: &str) -> Option<String> {
    let body = String::from_utf8_lossy(body);
    let start = body.find(&format!("{mark}["))? + mark.len() + 1;
    let end = body[start..].find(']')? + start;
    Some(body[start..end].to_owned())
}

/// The pathname in `body`.
fn pathname(body: &[u8]) -> Option<String> {
    marked(body, "location")
}

/// The name of the Leptos route in `body`.
fn route_name(body: &[u8]) -> Option<String> {
    marked(body, "route")
}

/// What a request of `method` for the prefix of each route that takes
/// `method` followed by `rest` saw on each stand of [`Stand::ALL`], with the
/// pathname as its text, named by the stand, the method and the prefix.
fn seen(rest: &'static str, method: &'static str) -> Vec<(String, Seen)> {
    answers(rest, method, pathname)
}

/// [`seen`] with the name of the Leptos route as its text.
fn routed(rest: &'static str, method: &'static str) -> Vec<(String, Seen)> {
    answers(rest, method, route_name)
}

/// [`seen`] with the whole body as its text.
fn bodies(rest: &'static str, method: &'static str) -> Vec<(String, Seen)> {
    answers(rest, method, whole)
}

/// The name of a cell: the stand, the method and the prefix of the route.
fn cell(stand: Stand, method: &str, mounted: &Mounted) -> String {
    format!("{stand:?} {method} {}", mounted.prefix)
}

/// What a request of `method` for the prefix of each route that takes
/// `method` followed by `rest` saw on each stand of [`Stand::ALL`], with the
/// text that `read` reads in its body, named by [`cell`]. The request has a
/// `host` line; a `POST` request has an empty body, which the wire stands
/// delimit with `content-length: 0`, and a request of another method has
/// no body.
fn answers(
    rest: &'static str,
    method: &'static str,
    read: fn(&[u8]) -> Option<String>,
) -> Vec<(String, Seen)> {
    runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("page_paths");
        let site = root.to_string_lossy().into_owned();
        let service = test::init_service(application!(routes(), site.clone())).await;
        let http_2 = H2Peer::connector(
            ntex::SharedCfg::default(),
            application!(routes(), site.clone()),
        )();
        let mut all = Vec::new();
        for stand in Stand::ALL {
            for mounted in routes() {
                if !mounted.takes().contains(&method) {
                    continue;
                }
                let request = Call {
                    method,
                    target: format!("{}{rest}", mounted.prefix),
                    ..Call::default()
                }
                .header("host", "example.test");
                let request = if method == "POST" {
                    request.body([Vec::new()])
                } else {
                    request
                };
                let (head, body) = match stand {
                    Stand::InProcess => {
                        let snapshot = call(&service, request).await;
                        (snapshot.head, snapshot.body)
                    }
                    Stand::Wire(version) => {
                        let mut peer =
                            MemoryPeer::serve(application!(routes(), site.clone())).await;
                        peer.send(&wire::request(&request, version, Framing::ContentLength));
                        match version {
                            Version::Http11 => {
                                let response = peer.response(&request).await;
                                let body = match response.body {
                                    wire::Body::Complete(bytes) => bytes,
                                    wire::Body::Forbidden => Vec::new(),
                                };
                                (response.head, body)
                            }
                            Version::Http10 => to_the_end(peer.read_to_end().await, &request),
                        }
                    }
                    Stand::Http2 => {
                        let response = http_2.response(&request).await;
                        (response.head, response.data)
                    }
                };
                let seen = Seen {
                    answered: Answered::of(&head),
                    content_type: head
                        .values("content-type")
                        .into_iter()
                        .map(|value| String::from_utf8_lossy(value).into_owned())
                        .collect(),
                    text: read(&body),
                };
                all.push((cell(stand, method, &mounted), seen));
            }
        }
        drop(root);
        all
    })
}

/// The head and the body of the response to `call` that `ended`, a
/// connection over HTTP/1.0 read to its end, carried first.
///
/// The area of this reading: a connection that carries a response head
/// whose body [`wire::delimiter`] reads as forbidden, as delimited by a
/// length that the connection carries, or as delimited by the end of the
/// connection.
///
/// # Panics
///
/// On another connection, so that the reading is revisited.
fn to_the_end(ended: wire::Ended, call: &Call) -> (Head, Vec<u8>) {
    let outside = |what: &str| -> ! {
        panic!(
            "the reading over HTTP/1.0 reads a response whose body is forbidden or delimited by a length or by the end of the connection; revisit it for {what} in the answer to {} {}",
            call.method, call.target
        )
    };
    let Some(head) = ended.head else {
        outside("a connection without a response")
    };
    let body = match wire::delimiter(&head, call.method) {
        Ok(Delimiter::ForbiddenByTheStatus | Delimiter::ForbiddenByTheMethod) => Vec::new(),
        Ok(Delimiter::Length(length)) => match ended.after_head.get(..length) {
            Some(body) => body.to_vec(),
            None => outside("a body shorter than its length"),
        },
        Ok(Delimiter::Close) => ended.after_head,
        Ok(Delimiter::Chunked) => outside("a chunked body"),
        Err(what) => outside(what),
    };
    (head, body)
}

/// For each stand, and each route that takes `method`, `seen` of the stand
/// and the route.
fn each_cell(method: &'static str, seen: impl Fn(Stand, &Mounted) -> Seen) -> Vec<(String, Seen)> {
    Stand::ALL
        .iter()
        .flat_map(|stand| {
            routes()
                .into_iter()
                .filter(|mounted| mounted.takes().contains(&method))
                .map(|mounted| (cell(*stand, method, &mounted), seen(*stand, &mounted)))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The text that a page shows on `stand`: `text`, and nothing for `HEAD` on
/// a wire stand, where its answer has no body. In the process the body of
/// the answer to `HEAD` is the body of the answer to `GET`.
fn shown(stand: Stand, method: &str, text: String) -> Option<String> {
    (stand == Stand::InProcess || method != "HEAD").then_some(text)
}

/// For each stand and each route that takes `method`, the answer of a page
/// of the route, the `Content-Type` of a page, and the prefix of the route
/// followed by `rest`.
fn located(rest: &'static str, method: &'static str) -> Vec<(String, Seen)> {
    each_cell(method, |stand, mounted| Seen {
        answered: Answered::without_fields(mounted.page_status()),
        content_type: vec![PAGE_TYPE.to_owned()],
        text: shown(stand, method, format!("{}{rest}", mounted.prefix)),
    })
}

/// For each stand and each route that takes `method`, the answer of a page
/// of the route, the `Content-Type` of a page, and `name`.
fn named(name: &'static str, method: &'static str) -> Vec<(String, Seen)> {
    each_cell(method, |stand, mounted| Seen {
        answered: Answered::without_fields(mounted.page_status()),
        content_type: vec![PAGE_TYPE.to_owned()],
        text: shown(stand, method, name.to_owned()),
    })
}

/// For each stand and each route that takes `method`, the `404` refusal of
/// the adapter, without a `Content-Type` and with an empty body.
fn refused(method: &'static str) -> Vec<(String, Seen)> {
    each_cell(method, |_, _| Seen {
        answered: Answered::refusal(404),
        content_type: Vec::new(),
        text: Some(String::new()),
    })
}

/// [`refused`] where the path reaches the adapter, and the `400` of ntex over
/// HTTP/1, whose decoder refuses a target with bytes outside ASCII.
fn refused_outside_ascii(method: &'static str) -> Vec<(String, Seen)> {
    each_cell(method, |stand, _| Seen {
        answered: match stand {
            Stand::InProcess | Stand::Http2 => Answered::refusal(404),
            Stand::Wire(_) => Answered::without_fields(400),
        },
        content_type: Vec::new(),
        text: Some(String::new()),
    })
}

lets_expect! {
    expect(seen(rest, method)) as the_location_of_a_page {
        let method = "GET";
        let rest = "/x";

        to is_the_path_of_the_request { equal(located("/x", method)) }

        when the_method_is_head {
            let method = "HEAD";
            to is_the_head_of_a_page { equal(located("/x", method)) }
        }

        when the_method_is_post {
            let method = "POST";
            to is_the_path_of_the_request { equal(located("/x", method)) }
        }

        when a_separator_is_percent_encoded {
            let rest = "/a%2Fb";
            to is_the_path_of_the_request { equal(located("/a%2Fb", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/a%2Fb", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/a%2Fb", method)) }
            }
        }

        when a_segment_is_not_utf8_after_decoding {
            let rest = "/caf%E9";
            to is_the_path_of_the_request { equal(located("/caf%E9", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/caf%E9", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/caf%E9", method)) }
            }
        }

        when a_segment_holds_text_outside_ascii_percent_encoded {
            let rest = "/caf%C3%A9";
            to is_the_path_of_the_request { equal(located("/caf%C3%A9", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/caf%C3%A9", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/caf%C3%A9", method)) }
            }
        }

        when a_percent_sign_is_percent_encoded {
            let rest = "/a%25zz";
            to is_the_path_of_the_request { equal(located("/a%25zz", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/a%25zz", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/a%25zz", method)) }
            }
        }

        when a_backslash_is_percent_encoded_after_two_dots {
            let rest = "/..%5Cadmin";
            to is_the_path_of_the_request { equal(located("/..%5Cadmin", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/..%5Cadmin", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/..%5Cadmin", method)) }
            }
        }

        when a_segment_begins_with_two_dots {
            let rest = "/..b";
            to is_the_path_of_the_request { equal(located("/..b", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/..b", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/..b", method)) }
            }
        }

        when a_separator_is_percent_encoded_after_two_dots {
            let rest = "/..%2Fadmin";
            to is_the_path_of_the_request { equal(located("/..%2Fadmin", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("/..%2Fadmin", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("/..%2Fadmin", method)) }
            }
        }

        when the_path_has_an_empty_segment {
            let rest = "//x";
            to is_the_path_of_the_request { equal(located("//x", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(located("//x", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_path_of_the_request { equal(located("//x", method)) }
            }
        }
    }
}

lets_expect! {
    expect(routed(rest, method)) as the_leptos_route_of_a_page {
        let method = "GET";
        let rest = "/about";

        to is_the_route_of_the_path { equal(named("about", method)) }

        when the_method_is_head {
            let method = "HEAD";
            to is_the_head_of_a_page { equal(named("about", method)) }
        }

        when the_method_is_post {
            let method = "POST";
            to is_the_route_of_the_path { equal(named("about", method)) }
        }

        when the_path_names_no_route_of_its_own {
            let rest = "/x";
            to is_the_route_with_a_parameter { equal(named("slug", method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_the_head_of_a_page { equal(named("slug", method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_the_route_with_a_parameter { equal(named("slug", method)) }
            }
        }
    }
}

lets_expect! {
    expect(bodies(rest, method)) as the_answer_to_a_path_in_another_spelling {
        let method = "GET";
        when a_letter_is_percent_encoded {
            let rest = "/%61bout";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_separator_is_percent_encoded_in_lowercase_hex {
            let rest = "/a%2fb";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_byte_that_is_not_utf8_is_percent_encoded_in_lowercase_hex {
            let rest = "/caf%e9";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_segment_holds_text_outside_ascii {
            let rest = "/caf\u{e9}";
            to is_400_of_ntex_over_http_1_and_404_with_an_empty_body_elsewhere { equal(refused_outside_ascii(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_400_of_ntex_over_http_1_and_404_with_an_empty_body_elsewhere { equal(refused_outside_ascii(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_400_of_ntex_over_http_1_and_404_with_an_empty_body_elsewhere { equal(refused_outside_ascii(method)) }
            }
        }

        when a_percent_sign_encodes_nothing {
            let rest = "/a%zz";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_segment_holds_a_backslash_after_two_dots {
            let rest = "/..\\admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_separator_is_percent_encoded_in_lowercase_hex_after_two_dots {
            let rest = "/..%2fadmin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }
    }
}

lets_expect! {
    expect(bodies(rest, method)) as the_answer_to_a_path_with_a_dot_segment {
        let method = "GET";
        let rest = "/../admin";

        to is_404_with_an_empty_body { equal(refused(method)) }

        when the_method_is_head {
            let method = "HEAD";
            to is_404_with_an_empty_body { equal(refused(method)) }
        }

        when the_method_is_post {
            let method = "POST";
            to is_404_with_an_empty_body { equal(refused(method)) }
        }

        when the_segment_is_a_single_dot {
            let rest = "/./x";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when the_dots_are_percent_encoded_in_mixed_case {
            let rest = "/%2e%2E/admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when the_second_dot_is_percent_encoded {
            let rest = "/.%2e/admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when the_first_dot_is_percent_encoded {
            let rest = "/%2E./admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_single_dot_is_percent_encoded {
            let rest = "/%2E/x";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when the_segment_follows_a_named_segment {
            let rest = "/x/../../admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when a_single_dot_comes_before_it {
            let rest = "/./../admin";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }

        when the_segment_is_the_last_one {
            let rest = "/x/..";
            to is_404_with_an_empty_body { equal(refused(method)) }

            when the_method_is_head {
                let method = "HEAD";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }

            when the_method_is_post {
                let method = "POST";
                to is_404_with_an_empty_body { equal(refused(method)) }
            }
        }
    }
}

fn url_of(target: &str) -> Result<String, PathRefusal> {
    PageUrl::of(&test::TestRequest::default().uri(target).to_http_request())
        .map(|url| url.as_str().to_owned())
}

lets_expect! {
    expect(url_of(target)) as the_url_of_a_page {
        let target = "/p";

        to is_the_path_without_a_query_separator { equal(Ok("http://leptos/p".to_owned())) }

        when a_query_is_present {
            let target = "/p?q=1&x=2";
            to includes_the_query { equal(Ok("http://leptos/p?q=1&x=2".to_owned())) }
        }

        when the_query_is_not_in_the_canonical_spelling_of_a_path {
            let target = "/p?q=%70";
            to keeps_the_query_as_it_is_spelled { equal(Ok("http://leptos/p?q=%70".to_owned())) }
        }

        when the_path_is_in_another_spelling {
            let target = "/%70?q=1";
            to is_refused_as_not_canonical { equal(Err(PathRefusal::NotCanonical)) }
        }

        when the_path_has_a_dot_segment {
            let target = "/a/../p?q=1";
            to is_refused_as_a_dot_segment { equal(Err(PathRefusal::DotSegment)) }
        }

        when the_target_is_the_asterisk_form {
            let target = "*";
            to is_refused_as_not_absolute { equal(Err(PathRefusal::NotAbsolute)) }
        }
    }
}
