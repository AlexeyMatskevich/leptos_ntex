//! The answers of a route of pages, a static route, `site_pkg_dir_service`
//! and `file_and_error_handler` to request targets in each spelling, under
//! each request-target policy of ntex: the target as received, validated,
//! and validated and normalized.
//!
//! The adapter decides by the path that ntex hands it after its policy, so
//! a server whose policy processes a target answers as the server of the
//! default configuration answers the path of the processed target, which
//! `ntex::url`, the parser that ntex applies, gives; a target that the
//! policy refuses is answered with `400` by ntex, and so is, over HTTP/1
//! under each policy, a target with bytes outside ASCII.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::{config::LeptosOptions, prelude::*};
use leptos_ntex_unofficial::{
    NtexRouteListing, file_and_error_handler, leptos_routes_service, site_pkg_dir_service,
};
use leptos_router::{
    Method as Listed, SsrMode,
    components::{Route, Router, Routes},
    hooks::use_location,
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::{SharedCfg, http::HttpServiceConfig, url::Url, web::WebAppConfig};
use std::collections::{BTreeSet, HashMap};
use support::{
    h2::H2Peer,
    http::{Call, Head},
    root::TempRoot,
    wire::{self, Body, Framing, MemoryPeer, Version},
};

/// A request-target policy of ntex 4, set by `HttpServiceConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    /// The target is handed on as received, except one with bytes outside
    /// ASCII over HTTP/1, which is refused; the default.
    AsReceived,
    /// A malformed target is refused, a valid one is handed on as received.
    Validated,
    /// A malformed target is refused, a valid one is normalized.
    Normalized,
}

impl Policy {
    /// The configuration of a connection under this policy.
    fn shared(self) -> SharedCfg {
        SharedCfg::from(match self {
            Self::AsReceived => HttpServiceConfig::new(),
            Self::Validated => HttpServiceConfig::new().set_request_target_validation(true),
            Self::Normalized => HttpServiceConfig::new().set_request_target_normalization(true),
        })
    }
}

/// The pathname that the Leptos router of a page reads, between
/// `location[` and `]`.
#[component]
fn Located() -> impl IntoView {
    let pathname = use_location().pathname;
    view! { <p>{move || format!("location[{}]", pathname.get())}</p> }
}

/// The application: `/static/post`, whose page is `static[post]`, and a
/// route that takes every other path, whose page is [`Located`], as is the
/// page of its fallback.
#[component]
fn Site() -> impl IntoView {
    view! {
        <Router>
            <Routes fallback=|| view! { <Located /> }>
                <Route path=path!("/static/post") view=|| view! { <p>"static[post]"</p> } />
                <Route path=path!("/*any") view=Located />
            </Routes>
        </Router>
    }
}

/// The listings: the pages of `/page/{tail}*`, rendered for each request,
/// and the static pages of `/static/post`, `/static/a|b` and
/// `/static/café`, whose pattern ntex compares with the decoded path.
fn listings() -> Vec<NtexRouteListing> {
    let static_page = |path: &str| {
        NtexRouteListing::new(
            path.to_owned(),
            SsrMode::Static(StaticRoute::new()),
            [Listed::Get],
            Vec::new(),
        )
    };
    vec![
        NtexRouteListing::new(
            "/page/{tail}*".to_owned(),
            SsrMode::Async,
            [Listed::Get],
            Vec::new(),
        ),
        static_page("/static/post"),
        static_page("/static/a|b"),
        static_page("/static/caf\u{e9}"),
    ]
}

/// The application of the options `$options`, wired as the section
/// "Recommended ntex wiring" of the README wires it.
macro_rules! application {
    ($options:expr) => {{
        let options: LeptosOptions = $options;
        ntex::web::App::new()
            .with_config(WebAppConfig::new().set_value(options.clone()))
            .service(site_pkg_dir_service(&options))
            .service(leptos_routes_service(listings(), Site))
            .route(
                "/{tail}*",
                file_and_error_handler(|_: LeptosOptions| view! { <Site /> }),
            )
    }};
}

/// A temporary directory whose subdirectory `site` is the site root, with
/// `secret.txt` beside the site root and `hello.txt`, `sub/inner.txt`,
/// `.env` and `pkg/app.js` under it; each file holds `file[<name>]`.
fn site() -> (TempRoot, LeptosOptions) {
    let root = TempRoot::new("request_target_policies");
    let site = root.join("site");
    std::fs::create_dir_all(site.join("sub")).unwrap();
    std::fs::create_dir_all(site.join("pkg")).unwrap();
    for (path, name) in [
        (root.join("secret.txt"), "secret"),
        (site.join("hello.txt"), "hello"),
        (site.join("sub/inner.txt"), "inner"),
        (site.join(".env"), "env"),
        (site.join("pkg/app.js"), "app"),
    ] {
        std::fs::write(path, format!("file[{name}]")).unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("request_target_policies")
        .site_root(site.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    (root, options)
}

/// What a body shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    /// Nothing: the body is empty.
    Nothing,
    /// The file `file[<name>]`.
    File(String),
    /// The static page of `/static/post`.
    StaticPage,
    /// A page of [`Located`] with this pathname.
    Location(String),
    /// Another body, whole.
    Other(String),
}

/// What answered a request: the status, its `Cache-Control`, which only a
/// refusal of the adapter sets here, the values of its `Content-Type`
/// lines, and what its body shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    cache_control: Option<String>,
    content_type: Vec<String>,
    shown: Shown,
}

/// The pathname that the page of [`Located`] in `body` shows: the text
/// between `<p>location[` and `]</p>`.
fn pathname(body: &str) -> Option<String> {
    let start = body.find("<p>location[")? + "<p>location[".len();
    let end = body[start..].find("]</p>")? + start;
    Some(body[start..end].to_owned())
}

/// What `body` shows.
fn shown(body: &str) -> Shown {
    if body.is_empty() {
        Shown::Nothing
    } else if let Some(name) = body
        .strip_prefix("file[")
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Shown::File(name.to_owned())
    } else if body.contains("<p>static[post]</p>") {
        Shown::StaticPage
    } else if let Some(pathname) = pathname(body) {
        Shown::Location(pathname)
    } else {
        Shown::Other(body.to_owned())
    }
}

/// The answer to `GET <target>` with a `host` line from a peer that
/// `connect` makes, and its body as text.
async fn exchange(connect: &impl Fn() -> MemoryPeer, target: &str) -> (Answer, String) {
    let call = Call::get(target).header("host", "example.test");
    let mut peer = connect();
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ));
    let response = peer.response(&call).await;
    let body = match response.body {
        Body::Complete(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Body::Forbidden => String::new(),
    };
    (answer(&response.head, &body), body)
}

/// The answer with `head` and `body`.
fn answer(head: &Head, body: &str) -> Answer {
    Answer {
        status: head.status,
        cache_control: head.field("cache-control"),
        content_type: head.lines("content-type"),
        shown: shown(body),
    }
}

/// [`answers`] over HTTP/2, each on a stream of one connection.
fn answers_over_http_2(policy: Policy, targets: Vec<&'static str>) -> Vec<Answer> {
    support::runtime::run(move || async move {
        let (root, options) = site();
        let peer = H2Peer::connector(policy.shared(), application!(options))();
        let mut all = Vec::new();
        for target in targets {
            let response = peer.response(&Call::get(target)).await;
            all.push(answer(
                &response.head,
                &String::from_utf8_lossy(&response.data),
            ));
        }
        drop(root);
        all
    })
}

/// Targets with bytes outside ASCII: in the path of a page, of a static page
/// and of the fallback, and in the query of a page, of a static page and of a
/// file.
const NOT_ASCII: [&str; 6] = [
    "/page/caf\u{e9}",
    "/static/caf\u{e9}",
    "/caf\u{e9}",
    "/page/x?q=\u{e9}",
    "/static/post?q=\u{e9}",
    "/hello.txt?q=\u{e9}",
];

/// The answers to `GET` requests for `targets`, in order, each over a
/// connection of its own, from the application under `policy`.
fn answers(policy: Policy, targets: Vec<&'static str>) -> Vec<Answer> {
    support::runtime::run(move || async move {
        let (root, options) = site();
        let connect = MemoryPeer::connector(policy.shared(), application!(options));
        let mut all = Vec::new();
        for target in targets {
            all.push(exchange(&connect, target).await.0);
        }
        drop(root);
        all
    })
}

/// The prefixes of the four places of the application that decide by the
/// spelling of a path: the route of pages, the static route, the package
/// scope and the fallback.
const PREFIXES: [&str; 4] = ["/page", "/static", "/pkg", ""];

/// The forms of a segment: plain names, among them the names of what the
/// site has; dot segments, plain and percent-encoded; unreserved characters
/// percent-encoded; an empty segment; an encoded separator; characters
/// outside the set that `ntex::url` writes in a path as they are; other
/// escapes; and targets that the validation of ntex refuses.
const FORMS: [&str; 43] = [
    "about",
    "post",
    "app.js",
    "hello.txt",
    "sub",
    "inner.txt",
    ".env",
    "secret.txt",
    "pkg",
    ".",
    "..",
    "%2e",
    "%2E%2e",
    ".%2E",
    "%61bout",
    "%70ost",
    "%68ello.txt",
    "%7e",
    "%2Eenv",
    "",
    "sub%2Finner.txt",
    "sub%2finner.txt",
    "..%2Fsecret.txt",
    "..%5Csecret.txt",
    "%252e%252e",
    "a|b",
    "a%7Cb",
    "[x]",
    "a^b",
    "a%5Eb",
    "a{b",
    "%7B",
    "%21",
    "caf%C3%A9",
    "caf%c3%a9",
    "caf%e9",
    "%ZZ",
    "100%",
    "%00",
    "a\\b",
    "a\"b",
    "a<b",
    "café",
];

/// The segments that come before a form in a pair: a plain directory name,
/// dot segments, and an empty segment.
const CONTEXTS: [&str; 5] = ["sub", ".", "..", "%2e%2e", ""];

/// Each target of the space: under each prefix, each form and each context
/// followed by each form, with and without a final `/`.
fn targets() -> Vec<String> {
    let rests = FORMS.iter().map(|form| (*form).to_owned()).chain(
        CONTEXTS
            .iter()
            .flat_map(|context| FORMS.iter().map(move |form| format!("{context}/{form}"))),
    );
    let rests: Vec<String> = rests.collect();
    let mut all = BTreeSet::new();
    for prefix in PREFIXES {
        for rest in &rests {
            for end in ["", "/"] {
                all.insert(format!("{prefix}/{rest}{end}"));
            }
        }
    }
    all.into_iter().collect()
}

/// What a server under `policy` owes a target, by `ntex::url`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Due {
    /// `400` from ntex: the policy refuses the target.
    Refused,
    /// The answer of the server of the default configuration to this target.
    AsDefaultTo(String),
}

/// What a server under `policy` owes `target`.
fn due(policy: Policy, target: &str) -> Due {
    let Ok(mut url) = Url::parse_target(target.to_owned()) else {
        return Due::Refused;
    };
    match policy {
        Policy::AsReceived => Due::AsDefaultTo(target.to_owned()),
        Policy::Validated | Policy::Normalized if url.validate_target().is_err() => Due::Refused,
        Policy::Validated => Due::AsDefaultTo(target.to_owned()),
        Policy::Normalized => match url.normalize() {
            Ok(()) => Due::AsDefaultTo(url.path().as_str().to_owned()),
            Err(_) => Due::Refused,
        },
    }
}

/// The targets of [`targets`] whose answer under `policy` is not what
/// [`due`] says, each with that answer and what was due.
fn departures(policy: Policy) -> Vec<String> {
    support::runtime::run(move || async move {
        let (root, options) = site();
        let connect = MemoryPeer::connector(policy.shared(), application!(options.clone()));
        let default = MemoryPeer::connector(SharedCfg::default(), application!(options));
        // Each server publishes the static pages before the probes.
        for page in ["/static/post", "/static/a|b", "/static/caf%C3%A9"] {
            exchange(&connect, page).await;
            exchange(&default, page).await;
        }
        let mut of_default: HashMap<String, Answer> = HashMap::new();
        let mut departures = Vec::new();
        for target in targets() {
            let (answer, _) = exchange(&connect, &target).await;
            let held = match due(policy, &target) {
                Due::Refused => answer.status == 400,
                Due::AsDefaultTo(sent) => {
                    if !of_default.contains_key(&sent) {
                        let (expected, _) = exchange(&default, &sent).await;
                        of_default.insert(sent.clone(), expected);
                    }
                    of_default[&sent] == answer
                }
            };
            if !held {
                departures.push(format!(
                    "{target}: {answer:?}, due {:?}",
                    due(policy, &target)
                ));
            }
        }
        drop(root);
        departures
    })
}

/// The targets of [`targets`] whose answer under `policy` shows `secret.txt`,
/// which is beside the site root, or `.env`, a hidden file.
fn disclosures(policy: Policy) -> Vec<String> {
    support::runtime::run(move || async move {
        let (root, options) = site();
        let connect = MemoryPeer::connector(policy.shared(), application!(options));
        let mut disclosures = Vec::new();
        for target in targets() {
            let (_, body) = exchange(&connect, &target).await;
            if body.contains("file[secret]") || body.contains("file[env]") {
                disclosures.push(format!("{target}: {body}"));
            }
        }
        drop(root);
        disclosures
    })
}

/// The refusal of the adapter: `404` with `Cache-Control: no-store` and an
/// empty body.
fn empty_404() -> Answer {
    Answer {
        status: 404,
        cache_control: Some("no-store".to_owned()),
        content_type: Vec::new(),
        shown: Shown::Nothing,
    }
}

/// The refusal of ntex: `400` with an empty body.
fn bad_request() -> Answer {
    Answer {
        status: 400,
        cache_control: None,
        content_type: Vec::new(),
        shown: Shown::Nothing,
    }
}

/// A page of [`Located`] that shows `pathname`, with `status`.
fn located(status: u16, pathname: &str) -> Answer {
    Answer {
        status,
        cache_control: None,
        content_type: vec!["text/html; charset=utf-8".to_owned()],
        shown: Shown::Location(pathname.to_owned()),
    }
}

/// The page of `pathname`.
fn page(pathname: &str) -> Answer {
    located(200, pathname)
}

/// The shell of `file_and_error_handler` for `pathname`.
fn shell(pathname: &str) -> Answer {
    located(404, pathname)
}

/// The static page of `/static/post`.
fn static_post() -> Answer {
    Answer {
        status: 200,
        cache_control: None,
        content_type: vec!["text/html; charset=utf-8".to_owned()],
        shown: Shown::StaticPage,
    }
}

/// The file `file[<name>]` of `content_type`.
fn file(name: &str, content_type: &str) -> Answer {
    Answer {
        status: 200,
        cache_control: None,
        content_type: vec![content_type.to_owned()],
        shown: Shown::File(name.to_owned()),
    }
}

lets_expect! {
    expect(answers(policy, targets)) as the_answers_to_request_targets {
        let policy = Policy::AsReceived;
        let targets = vec!["/page/about", "/static/post", "/hello.txt", "/pkg/app.js"];

        to are_the_page_the_static_page_and_the_files {
            equal(vec![page("/page/about"), static_post(), file("hello", "text/plain"), file("app", "text/javascript")])
        }
        when ntex_validates_targets {
            let policy = Policy::Validated;
            to are_the_page_the_static_page_and_the_files {
                equal(vec![page("/page/about"), static_post(), file("hello", "text/plain"), file("app", "text/javascript")])
            }
        }
        when ntex_normalizes_targets {
            let policy = Policy::Normalized;
            to are_the_page_the_static_page_and_the_files {
                equal(vec![page("/page/about"), static_post(), file("hello", "text/plain"), file("app", "text/javascript")])
            }
        }

        when a_dot_segment_comes_before_the_path_of_a_page {
            let targets = vec!["/page/x/../about"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_page_of_the_path_without_it { equal(vec![page("/page/about")]) }
            }
        }

        when a_dot_segment_comes_before_the_path_of_the_static_page {
            let targets = vec!["/static/x/../post"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_static_page { equal(vec![static_post()]) }
            }
        }

        when a_dot_segment_comes_before_the_path_of_a_file {
            let targets = vec!["/sub/../hello.txt"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_file { equal(vec![file("hello", "text/plain")]) }
            }
        }

        when a_dot_segment_comes_before_the_path_of_a_package_file {
            let targets = vec!["/pkg/x/../app.js"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_file { equal(vec![file("app", "text/javascript")]) }
            }
        }

        when dot_segments_lead_out_of_the_site_root {
            let targets = vec!["/../secret.txt", "/%2e%2e/secret.txt"];
            to are_refused_by_the_adapter { equal(vec![empty_404(), empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to are_refused_by_the_adapter { equal(vec![empty_404(), empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to are_the_shell_of_the_path_under_the_site_root {
                    equal(vec![shell("/secret.txt"), shell("/secret.txt")])
                }
            }
        }

        when an_unreserved_character_of_the_path_of_a_page_is_percent_encoded {
            let targets = vec!["/page/%61bout"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_page_of_the_decoded_path { equal(vec![page("/page/about")]) }
            }
        }

        when an_unreserved_character_of_the_path_of_the_static_page_is_percent_encoded {
            let targets = vec!["/static/%70ost"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_static_page { equal(vec![static_post()]) }
            }
        }

        when an_unreserved_character_of_the_path_of_a_file_is_percent_encoded {
            let targets = vec!["/%68ello.txt"];
            to is_the_file { equal(vec![file("hello", "text/plain")]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_the_file { equal(vec![file("hello", "text/plain")]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_file { equal(vec![file("hello", "text/plain")]) }
            }
        }

        when the_dot_of_a_hidden_file_is_percent_encoded {
            let targets = vec!["/%2Eenv"];
            to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_shell_without_the_file { equal(vec![shell("/.env")]) }
            }
        }

        when the_path_of_a_page_has_an_empty_segment {
            let targets = vec!["/page/a//b"];
            to is_the_page_of_that_path { equal(vec![page("/page/a//b")]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_the_page_of_that_path { equal(vec![page("/page/a//b")]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_page_of_that_path { equal(vec![page("/page/a//b")]) }
            }
        }

        when the_path_of_the_static_page_has_an_empty_segment {
            let targets = vec!["/static//post"];
            to is_the_shell_of_that_path { equal(vec![shell("/static//post")]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_the_shell_of_that_path { equal(vec![shell("/static//post")]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_shell_of_that_path { equal(vec![shell("/static//post")]) }
            }
        }

        when the_path_of_a_file_has_an_empty_segment {
            let targets = vec!["/sub//inner.txt"];
            to is_the_file { equal(vec![file("inner", "text/plain")]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_the_file { equal(vec![file("inner", "text/plain")]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_file { equal(vec![file("inner", "text/plain")]) }
            }
        }

        when the_path_of_a_page_has_an_encoded_slash {
            let targets = vec!["/page/a%2Fb"];
            to is_the_page_of_that_path { equal(vec![page("/page/a%2Fb")]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to is_the_page_of_that_path { equal(vec![page("/page/a%2Fb")]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to is_the_page_of_that_path { equal(vec![page("/page/a%2Fb")]) }
            }

            when its_hex_digit_is_lowercase {
                let targets = vec!["/page/a%2fb"];
                to is_refused_by_the_adapter { equal(vec![empty_404()]) }
                when ntex_validates_targets {
                    let policy = Policy::Validated;
                    to is_refused_by_the_adapter { equal(vec![empty_404()]) }
                }
                when ntex_normalizes_targets {
                    let policy = Policy::Normalized;
                    to is_the_page_of_the_path_in_uppercase { equal(vec![page("/page/a%2Fb")]) }
                }
            }
        }

        when the_path_of_a_file_has_an_encoded_slash {
            let targets = vec!["/sub%2Finner.txt", "/sub%2finner.txt", "/pkg/..%2Fhello.txt"];
            to serve_no_file {
                equal(vec![shell("/sub%2Finner.txt"), empty_404(), empty_404()])
            }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to serve_no_file {
                    equal(vec![shell("/sub%2Finner.txt"), empty_404(), empty_404()])
                }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to serve_no_file {
                    equal(vec![shell("/sub%2Finner.txt"), shell("/sub%2Finner.txt"), empty_404()])
                }
            }
        }

        when the_path_of_a_page_has_a_character_that_ntex_percent_encodes_in_normalization {
            let targets = vec!["/page/a|b", "/page/[x]", "/static/a|b"];
            to are_the_pages_of_that_path {
                equal(vec![page("/page/a|b"), page("/page/[x]"), page("/static/a|b")])
            }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to are_the_pages_of_that_path {
                    equal(vec![page("/page/a|b"), page("/page/[x]"), page("/static/a|b")])
                }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to are_refused_by_the_adapter {
                    equal(vec![empty_404(), empty_404(), empty_404()])
                }
            }
        }

        when the_path_of_a_page_has_a_caret {
            let targets = vec![
                "/page/^a", "/page/a^b", "/page/a^", "/page/%5Ea", "/page/a%5Eb", "/page/a%5E",
            ];
            to are_the_pages_for_the_percent_encoded_carets_only {
                equal(vec![
                    empty_404(),
                    empty_404(),
                    empty_404(),
                    page("/page/%5Ea"),
                    page("/page/a%5Eb"),
                    page("/page/a%5E"),
                ])
            }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to are_the_pages_for_the_percent_encoded_carets_only {
                    equal(vec![
                        empty_404(),
                        empty_404(),
                        empty_404(),
                        page("/page/%5Ea"),
                        page("/page/a%5Eb"),
                        page("/page/a%5E"),
                    ])
                }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to are_the_pages_for_either_spelling {
                    equal(vec![
                        page("/page/%5Ea"),
                        page("/page/a%5Eb"),
                        page("/page/a%5E"),
                        page("/page/%5Ea"),
                        page("/page/a%5Eb"),
                        page("/page/a%5E"),
                    ])
                }
            }
        }

        when the_target_is_malformed {
            let targets = vec!["/page/%ZZ"];
            to are_refused_by_the_adapter { equal(vec![empty_404()]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to are_refused_by_ntex { equal(vec![bad_request()]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to are_refused_by_ntex { equal(vec![bad_request()]) }
            }
        }

        when the_target_has_bytes_outside_ascii {
            let targets = NOT_ASCII.to_vec();
            to are_refused_by_ntex { equal(vec![bad_request(); 6]) }
            when ntex_validates_targets {
                let policy = Policy::Validated;
                to are_refused_by_ntex { equal(vec![bad_request(); 6]) }
            }
            when ntex_normalizes_targets {
                let policy = Policy::Normalized;
                to are_refused_by_ntex { equal(vec![bad_request(); 6]) }
            }
        }
    }

    expect(answers_over_http_2(policy, NOT_ASCII.to_vec())) as the_answers_over_http_2_to_targets_with_bytes_outside_ascii {
        let policy = Policy::AsReceived;
        to are_the_refusals_of_the_adapter_for_the_paths_and_what_the_paths_before_the_queries_name {
            equal(vec![
                empty_404(),
                empty_404(),
                empty_404(),
                page("/page/x"),
                static_post(),
                file("hello", "text/plain"),
            ])
        }
        when ntex_validates_targets {
            let policy = Policy::Validated;
            to are_refusals_of_ntex { equal(vec![bad_request(); 6]) }
        }
        when ntex_normalizes_targets {
            let policy = Policy::Normalized;
            to are_refusals_of_ntex { equal(vec![bad_request(); 6]) }
        }
    }

    expect(departures(policy)) as the_answers_under_a_policy_that_processes_targets {
        let policy = Policy::Validated;
        to are_the_answers_of_the_default_configuration_to_the_processed_targets {
            equal(Vec::<String>::new())
        }
        when the_policy_normalizes_targets {
            let policy = Policy::Normalized;
            to are_the_answers_of_the_default_configuration_to_the_processed_targets {
                equal(Vec::<String>::new())
            }
        }
    }

    expect(disclosures(policy)) as the_bodies_of_the_answers_to_the_targets {
        let policy = Policy::AsReceived;
        to show_no_file_beside_the_site_root_and_no_hidden_file { equal(Vec::<String>::new()) }
        when ntex_validates_targets {
            let policy = Policy::Validated;
            to show_no_file_beside_the_site_root_and_no_hidden_file { equal(Vec::<String>::new()) }
        }
        when ntex_normalizes_targets {
            let policy = Policy::Normalized;
            to show_no_file_beside_the_site_root_and_no_hidden_file { equal(Vec::<String>::new()) }
        }
    }
}
