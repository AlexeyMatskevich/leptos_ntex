//! End-to-end integration tests that boot a real ntex server over TCP and
//! exchange raw HTTP/1.1 bytes with it through `support::wire::TcpPeer`; a
//! response to HEAD is read to the end of its connection. These exercise the
//! public `leptos_ntex_unofficial` API from outside the crate (no `cfg(test)` access),
//! so they catch visibility and API-shape regressions that the in-crate
//! tests cannot.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::config::LeptosOptions;
use leptos::prelude::*;
use leptos_meta::{MetaTags, Title, provide_meta_context};
use leptos_ntex_unofficial::{
    LeptosRoutes, file_and_error_handler, generate_route_list, handle_server_fns,
    register_leptos_routes, site_pkg_dir_service,
};
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use lets_expect::*;
use ntex::web::{App as NtexApp, test};
use server_fn::ServerFn;
use server_fn::codec::Cbor;
use support::http::{Call, Snapshot, contain, have_body, have_header, have_status};
use support::wire::{self, Framing, TcpPeer, Version};

#[component]
fn App() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route path=path!("/")
                        view=|| view! {
                            <>
                                <Title text="Home"/>
                                <h1>"Integration Home"</h1>
                            </>
                        }
                    />
                    <Route path=path!("/about")
                        view=|| view! { <h1>"Integration About"</h1> }
                    />
                    <Route path=path!("/static")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Integration Static"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

fn shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head><meta charset="utf-8"/><MetaTags/></head>
            <body><App/></body>
        </html>
    }
}

fn shell_with_options(_: LeptosOptions) -> impl IntoView {
    shell()
}

#[server(
    name = SumTwo,
    prefix = "/api",
    endpoint = "sum_two",
    server = leptos_ntex_unofficial::NtexServerFnBackend
)]
pub async fn sum_two(a: i32, b: i32) -> Result<i32, ServerFnError> {
    Ok(a + b)
}

#[server(
    name = MulTwo,
    prefix = "/api",
    endpoint = "mul_two_auto_inventory",
    server = leptos_ntex_unofficial::NtexServerFnBackend
)]
pub async fn mul_two_auto_inventory(a: i32, b: i32) -> Result<i32, ServerFnError> {
    Ok(a * b)
}

#[server(
    name = SumCbor,
    prefix = "/api",
    endpoint = "sum_cbor",
    input = Cbor,
    output = Cbor,
    server = leptos_ntex_unofficial::NtexServerFnBackend
)]
pub async fn sum_cbor(a: i32, b: i32) -> Result<i32, ServerFnError> {
    Ok(a + b)
}

#[derive(Clone, Copy)]
enum Registration {
    Config,
    App,
    Catchall,
    Files,
    Package,
}

struct WireServer {
    // Drop the server before removing its files, including on assertion panic.
    server: test::TestServer,
    _root: support::root::TempRoot,
}

impl WireServer {
    async fn new(registration: Registration) -> Self {
        let root = support::root::TempRoot::new("wire");
        std::fs::write(root.path().join("robots.txt"), "User-agent: *\n").unwrap();
        let pkg = root.path().join("pkg");
        std::fs::create_dir_all(pkg.join("snippets/crate")).unwrap();
        std::fs::write(pkg.join("app.js"), "console.log('hi');").unwrap();
        // Raw fixture bytes deliberately exercise selection, not compression.
        std::fs::write(pkg.join("app.js.br"), "br-js").unwrap();
        std::fs::write(pkg.join("snippets/crate/inline.js"), "export const x = 1;").unwrap();
        let options = LeptosOptions::builder()
            .output_name("leptos_ntex_wire")
            .site_root(root.path().to_string_lossy().to_string())
            .site_pkg_dir("pkg")
            .build();
        let server = wire::server(move |_: &()| {
            let options = options.clone();
            async move {
                let app = NtexApp::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()));
                match registration {
                    Registration::Config => app.configure(|cfg| {
                        register_leptos_routes(cfg, generate_route_list(App), shell);
                    }),
                    Registration::App => app.leptos_routes(generate_route_list(App), shell),
                    Registration::Catchall => app.configure(|cfg| {
                        cfg.route("/api/{tail}*", handle_server_fns());
                        register_leptos_routes(cfg, generate_route_list(App), shell);
                    }),
                    Registration::Files => {
                        app.route("/{tail}*", file_and_error_handler(shell_with_options))
                    }
                    Registration::Package => app.service(site_pkg_dir_service::<(), ()>(&options)),
                }
            }
        });
        Self {
            server,
            _root: root,
        }
    }

    /// Sends `call` with a `host` line over a new connection and reads the
    /// response.
    fn exchange(&self, call: Call) -> Snapshot {
        let call = call.header("host", self.server.addr().to_string());
        let mut peer = TcpPeer::connect(self.server.addr());
        peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ))
        .expect("the server takes the request");
        let wire::Framed { head, body } = peer.response(&call);
        let body = match body {
            wire::Body::Complete(body) => body,
            wire::Body::Forbidden => panic!(
                "the fixture reads responses that have a body; revisit it for {} {} with the status {}",
                call.method, call.target, head.status
            ),
        };
        Snapshot { head, body }
    }

    /// Sends `call` with a `host` line and `connection: close` over a new
    /// connection and reads everything the connection carries until it ends.
    fn to_the_end(&self, call: Call) -> wire::Ended {
        let call = call
            .header("host", self.server.addr().to_string())
            .header("connection", "close");
        let mut peer = TcpPeer::connect(self.server.addr());
        let sent = peer.send(&wire::request(
            &call,
            Version::Http11,
            Framing::ContentLength,
        ));
        peer.read_to_end(sent)
    }
}

fn decode_cbor_as(expected: i32) -> impl Fn(&Snapshot) -> AssertionResult {
    move |response| match ciborium::de::from_reader::<i32, _>(response.body.as_slice()) {
        Ok(actual) if actual == expected => Ok(()),
        actual => Err(AssertionError::new(vec![format!(
            "expected CBOR integer {expected}, got {actual:?}"
        )])),
    }
}

async fn get_page(registration: Registration, path: &str, encoding: Option<&str>) -> Snapshot {
    let srv = WireServer::new(registration).await;
    let call = match encoding {
        Some(value) => Call::get(path).header("accept-encoding", value),
        None => Call::get(path),
    };
    srv.exchange(call)
}

async fn function_response(
    registration: Registration,
    method: &'static str,
    path: &str,
) -> Snapshot {
    let srv = WireServer::new(registration).await;
    srv.exchange(
        Call {
            method,
            target: path.to_owned(),
            ..Call::default()
        }
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(["a=3&b=4"]),
    )
}

#[derive(Clone, Copy)]
enum Codec {
    Json,
    Cbor,
}

async fn codec_response(codec: Codec) -> Snapshot {
    let srv = WireServer::new(Registration::Catchall).await;
    match codec {
        Codec::Json => srv.exchange(
            Call::post(SumTwo::PATH)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "application/json")
                .body(["a=3&b=4"]),
        ),
        Codec::Cbor => {
            let args = std::collections::BTreeMap::from([("a", 5i32), ("b", 9i32)]);
            let mut body = Vec::new();
            ciborium::ser::into_writer(&args, &mut body).unwrap();
            srv.exchange(
                Call::post(SumCbor::PATH)
                    .header("content-type", "application/cbor")
                    .header("accept", "application/cbor")
                    .body([body]),
            )
        }
    }
}

/// A response to GET and everything that the connection of a HEAD request to
/// the same path carried.
#[derive(Debug)]
struct HeadPair {
    get: Snapshot,
    head: wire::Ended,
}

async fn head_pair(registration: Registration, path: &str) -> HeadPair {
    let srv = WireServer::new(registration).await;
    let get = srv.exchange(Call::get(path));
    let head = srv.to_the_end(Call::head(path));
    HeadPair { get, head }
}

/// The lines whose values the head of a response to HEAD repeats from GET.
const REPEATED_LINES: [&str; 5] = [
    "content-type",
    "content-length",
    "transfer-encoding",
    "cache-control",
    "allow",
];

/// The responses to GET and HEAD have the status `status`; the head of the
/// response to HEAD repeats the `REPEATED_LINES` of GET, and its connection
/// carries one status line and no byte after the head.
fn repeat_get(status: u16) -> impl Fn(&HeadPair) -> AssertionResult {
    move |pair| {
        let Some(head) = &pair.head.head else {
            return Err(AssertionError::new(vec![
                "the connection of HEAD carried no response head".to_owned(),
            ]));
        };
        let mut errors = Vec::new();
        if (pair.get.head.status, head.status) != (status, status) {
            errors.push(format!(
                "GET/HEAD expected {status}, got {}/{}",
                pair.get.head.status, head.status
            ));
        }
        for name in REPEATED_LINES {
            let (get, head) = (pair.get.head.values(name), head.values(name));
            if get != head {
                errors.push(format!(
                    "GET/HEAD lines of {name} differ: {:?}/{:?}",
                    lossy(&get),
                    lossy(&head)
                ));
            }
        }
        if !pair.head.after_head.is_empty() {
            errors.push(format!(
                "HEAD carried {} bytes after its head: {:?}",
                pair.head.after_head.len(),
                String::from_utf8_lossy(&pair.head.after_head)
            ));
        }
        if pair.head.status_lines != 1 {
            errors.push(format!(
                "the connection of HEAD carried {} status lines",
                pair.head.status_lines
            ));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(errors))
        }
    }
}

/// The head of the response to HEAD has one `content-length` line, whose
/// value is the length of the body of the response to GET.
fn declare_the_length_of_the_body_of_get() -> impl Fn(&HeadPair) -> AssertionResult {
    |pair| {
        let expected = pair.get.body.len().to_string();
        let actual = pair
            .head
            .head
            .as_ref()
            .map(|head| lossy(&head.values("content-length")));
        if actual == Some(vec![expected.clone()]) {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "HEAD expected content-length: {expected}, got the lines {actual:?}"
            )]))
        }
    }
}

fn lossy(values: &[&[u8]]) -> Vec<String> {
    values
        .iter()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .collect()
}

lets_expect! {
    expect(support::runtime::run(move || get_page(Registration::Config, path, None))) as wire_ssr {
        let path = "/";
        to render_home { have_status(200), contain("<h1>Integration Home</h1>"), contain("<title>Home</title>") }
        when route_is_about {
            let path = "/about";
            to render_about { have_status(200), contain("<h1>Integration About</h1>") }
        }
        when route_is_static {
            let path = "/static";
            to serve_generated_html { have_status(200), contain("<h1>Integration Static</h1>") }
        }
        when route_is_missing {
            let path = "/missing";
            to reject_unknown_route { have_status(404), have_header("cache-control", None), have_body("") }
        }
    }
    expect(support::runtime::run(move || get_page(Registration::App, "/", None))) as wire_app_registration {
        to render_home { have_status(200), contain("<h1>Integration Home</h1>"), contain("<title>Home</title>") }
    }
    expect(support::runtime::run(move || head_pair(registration, path))) as wire_head_parity {
        let registration = Registration::Config;
        let path = "/";
        to omit_body_and_preserve_metadata { repeat_get(200) }
        when endpoint_is_package_asset {
            let registration = Registration::Package;
            let path = "/pkg/app.js";
            to omit_body_and_preserve_metadata { repeat_get(200) }
            to keeps_the_content_length_of_get { declare_the_length_of_the_body_of_get() }
        }
        when endpoint_is_missing {
            let path = "/missing";
            to preserve_not_found { repeat_get(404), have(get.clone()) have_header("cache-control", None), have(get.clone()) have_body("") }
        }
    }
    expect(support::runtime::run(move || function_response(Registration::Catchall, method, path))) as wire_catchall_function {
        let method = "POST";
        let path = SumTwo::PATH;
        to return_sum { have_status(200), have_body("7") }
        when method_is_wrong {
            let method = "GET";
            to report_allowed_method { have_status(405), have_header("allow", Some("POST")) }
        }
        when endpoint_is_unknown {
            let path = "/api/no-such-endpoint";
            to reject_unknown_function { have_status(400) }
        }
    }
    expect(support::runtime::run(move || function_response(Registration::App, method, SumTwo::PATH))) as wire_method_specific_function {
        let method = "POST";
        to return_sum { have_status(200), have_body("7") }
        when method_is_wrong {
            let method = "GET";
            to report_allowed_method { have_status(405), have_header("allow", Some("POST")) }
        }
    }
    expect(support::runtime::run(move || function_response(Registration::Catchall, "POST", MulTwo::PATH))) as wire_inventory_function {
        to find_inventory_entry { have_status(200), have_body("12") }
    }
    expect(support::runtime::run(move || codec_response(codec))) as wire_function_codec {
        let codec = Codec::Json;
        to roundtrip_json { have_status(200), have_body("7") }
        when codec_is_cbor {
            let codec = Codec::Cbor;
            to roundtrip_cbor { have_status(200), have_header("content-type", Some("application/cbor")), decode_cbor_as(14) }
        }
    }
    expect(support::runtime::run(move || get_page(Registration::Files, path, None))) as wire_file_fallback {
        let path = "/robots.txt";
        to serve_file { have_status(200), have_body("User-agent: *\n") }
        when file_is_missing {
            let path = "/does-not-exist";
            to render_not_found { have_status(404), contain("Not Found") }
        }
    }
    expect(support::runtime::run(move || get_page(Registration::Package, path, None))) as wire_package_lookup {
        let path = "/pkg/app.js";
        to serve_asset { have_status(200), have_body("console.log('hi');") }
        when asset_is_nested {
            let path = "/pkg/snippets/crate/inline.js";
            to serve_snippet { have_status(200), have_body("export const x = 1;") }
        }
        when asset_is_missing {
            let path = "/pkg/missing.js";
            to return_not_found { have_status(404), have_header("cache-control", Some("no-store")) }
        }
    }
    expect(support::runtime::run(move || get_page(Registration::Package, "/pkg/app.js", encoding))) as wire_package_representation {
        let encoding = None;
        to serve_identity { have_status(200), have_body("console.log('hi');") }
        when representation_is_br {
            let encoding = Some("br");
            to serve_brotli_sibling { have_status(200), have_header("content-encoding", Some("br")), have_body("br-js") }
        }
    }
}
