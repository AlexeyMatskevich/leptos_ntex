# leptos-ntex-unofficial

[![Crates.io](https://img.shields.io/crates/v/leptos-ntex-unofficial.svg)](https://crates.io/crates/leptos-ntex-unofficial)
[![docs.rs](https://img.shields.io/docsrs/leptos-ntex-unofficial)](https://docs.rs/leptos-ntex-unofficial)
[![License](https://img.shields.io/crates/l/leptos-ntex-unofficial.svg)](#license)

**Unofficial** SSR integration that lets you run a [Leptos](https://leptos.dev)
application on top of the [ntex](https://ntex.rs) web framework.

> This is a community adapter. It is **not** affiliated with the Leptos project
> or the ntex project. The officially-maintained adapters live in the
> [Leptos monorepo](https://github.com/leptos-rs/leptos/tree/main/integrations)
> as `leptos_actix` and `leptos_axum`. This crate takes `leptos_actix` as its
> starting point and ports the public API to ntex.

## Quick start

Add the dependency:

```toml
[dependencies]
leptos = { version = "0.8", features = ["ssr", "nonce"] }
leptos_meta = { version = "0.8", features = ["ssr"] }
leptos_router = { version = "0.8", features = ["ssr"] }
leptos-ntex-unofficial = "0.8"
ntex = "4"
```

The manifest of this crate requires `ntex` and each other ntex crate in its
`Cargo.lock` within one release line; see its `Cargo.toml`. `ntex = "4"` and
the examples on this page are for the releases of this crate after 0.8.0,
which depended on an earlier major release of `ntex`.

Of the crates that the `[dependencies]` table of the manifest of this crate
names, these define or re-export an item that the public API of this crate
holds in a signature, in a public field or as a trait that a public type
implements: `any_spawner`, `bytes`, `futures`, `http`, `leptos`,
`leptos_integration_utils`, `leptos_router`, `ntex` and `server_fn`. The API
names some of these items by a path of another crate: `ntex::http::StatusCode`
is a type of `http`, and `ntex` re-exports items of the other ntex crates. A
release of this crate that moves its requirement on one of the listed crates,
or on an ntex crate whose items the API names under `ntex`, to a new major
release of that crate, or to a new minor release while its major number is 0,
is a breaking release of this crate, and the
[changelog](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/CHANGELOG.md)
names the new release line under `Breaking`. For the release lines of the ntex
crates that the manifest requires, see the paragraph above.

Define an `App`, a `shell`, and wire them up through `register_leptos_routes`:

```rust,no_run
use leptos::prelude::*;
use leptos_meta::{MetaTags, provide_meta_context};
use leptos_ntex_unofficial::{generate_route_list, register_leptos_routes};
use leptos_router::{components::{Route, Router, Routes}, path};
use ntex::web::{self, App as NtexApp};

#[component]
fn App() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router>
            <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                <Route path=path!("/") view=|| view! { <h1>"Hello, ntex!"</h1> }/>
            </Routes>
        </Router>
    }
}

fn shell() -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html><head><MetaTags/></head><body><App/></body></html>
    }
}

#[ntex::main]
async fn main() -> std::io::Result<()> {
    let routes = generate_route_list(App);
    web::server(move |_: &()| {
        let routes = routes.clone();
        async move {
            NtexApp::new().configure(move |cfg| {
                register_leptos_routes(cfg, routes.clone(), shell);
            })
        }
    })
    .bind(("127.0.0.1", 3000), ntex::SharedCfg::default())?
    .run()
    .await
}
```

A runnable version of the same example is in
[`examples/basic.rs`](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/basic.rs) — try it with:

```sh
cargo run --example basic
```

There is also a server-function extractor example in
[`examples/auth_extractor.rs`](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/auth_extractor.rs):

```sh
cargo check --example auth_extractor --features cookie
```

## Recommended ntex wiring

Most applications want three ntex registrations:

1. an application configuration containing `LeptosOptions`;
2. a static bundle service for `site_pkg_dir`;
3. generated Leptos routes plus a final file/404 fallback.

```rust,no_run
use leptos::{config::LeptosOptions, prelude::*};
use leptos_ntex_unofficial::{
    file_and_error_handler, leptos_routes_service, site_pkg_dir_service,
    LeptosServerFnConfig, NtexRouteListing,
};
use ntex::web::{App as NtexApp, WebAppConfig};

# fn app() -> impl IntoView { "" }
# fn shell(_: LeptosOptions) -> impl IntoView { app() }
# fn example(options: LeptosOptions, routes: Vec<NtexRouteListing>) {
let _app = NtexApp::default()
    .with_config(
        WebAppConfig::new().set_value(options.clone()).set_value(
            LeptosServerFnConfig::new()
                .with_payload_limit(8 * 1024 * 1024)
                .with_ws_channel_buffer(512),
        ),
    )
    .service(site_pkg_dir_service(&options))
    .service(leptos_routes_service(routes, app))
    .route("/{tail}*", file_and_error_handler(shell));
# }
```

`site_pkg_dir_service` is intended for generated assets such as JS, WASM,
CSS, and their precompressed `.br` / `.gz` siblings. `file_and_error_handler`
is the catch-all fallback: the documentation of
`file_and_error_handler_with_context` gives to which request it answers with a
safe file hit from `site_root`, to which it renders the Leptos shell, with
`404 Not Found` unless the application sets a status other than `200`
through `ResponseOptions`, and to which it answers otherwise.

The documentation of `file_and_error_handler` names the methods that its
route takes. In ntex 4.8.0, a request that no service of an `App` takes goes
to the `default_service` of the `App`, and an `App` without one answers it
with an empty `404` (`AppFactory::new`, `WebServiceRouter::call`). A scope
that takes a request by its path while no service of the scope takes it
hands it to the `default_service` of the scope; a scope without one answers
it with an empty `404` and does not hand it to the `default_service` of the
`App` (`ScopeServices::register`). A resource that takes a request by its
path and has no route for its method answers it as the documentation of
`Resource::default_service` says.

The rustdoc of `LeptosRoutes` gives which service answers a request of a
method that a listing does not take. Give a scope that holds the routes
`.default_service(file_and_error_handler(shell))`: without it, `PUT /app/page`
to a page of `GET` in the scope `/app` gets an empty `404`, as `PUT /page` to
such a page on an `App` without a `default_service` does; with it,
`405 Method Not Allowed` with `Allow: GET, HEAD`. Either way, `PUT /app/x` to
a route of `GET` that the application registers itself at `/x` in that scope
gets an empty `404` when no page and no file of the site is at `/app/x`.

No route and no service of this crate authenticates a request, checks a CSRF
token or checks the `Origin` field: the rustdoc of `LeptosRoutes` in the
[API docs](https://docs.rs/leptos-ntex-unofficial) says where the application
makes these checks. `redirect` does not check its target, which can name
another origin: an application that takes the target from a request, such as
from a `?next=` parameter, checks it, as the rustdoc of `redirect` says.

The `Compress` middleware of ntex 4.8 does not encode a response that has a
`Content-Encoding` field or the status `101` or `204`, or whose body is absent,
empty or of a known length below 1 KiB (`Encoder::response`). It therefore does
not encode a response that a handler of this crate sends without content: a
`204`, a `205`, a `304`, or a refusal of the adapter without a body. It adds
`Accept-Encoding` to `Vary` of each response whose coding it negotiates, and
to a response that it encodes it adds `Content-Encoding` and leaves the
`ETag` and the `Last-Modified` fields as they are. A response of this crate
that serves a file and that `Compress` encodes therefore keeps its `ETag`
while its bytes become the encoded ones. The `ETag` of a response of this
crate that serves a file, when the response carries one, is the strong `ETag`
that the adapter writes for the file; the section "Header fields" of the
documentation of `ResponseOptions` says which fields set by the application
join such a response. For a file whose response carries an `ETag`, the
encoded and the identity representation therefore carry one strong `ETag`.
ntex 4.8 passes a response through the middleware of an `App` in the reverse
of the order in which they were added, so a middleware that is to see what
`Compress` made of a response is added before `Compress`.
A response that sends the bytes of a precompressed `.br` or `.gz` sibling
carries its `Content-Encoding` field, so `Compress` leaves it as it is.
The `206` with which this crate sends the part of a file that the `Range` of
a request selects comes from `NamedFile` of ntex-files 4.4, which marks it as
not to be encoded (`ContentEncoding::Identity`), so `Compress` leaves it as it
is, whatever the length of the part.
The adapter evaluates the conditional and range fields of a request for a
file without knowing whether `Compress` encoded the response from which the
client took the `ETag` or the `Last-Modified`. Where the conditions of a
request name an `ETag` or a `Last-Modified` that the client took from a
response that `Compress` encoded, such as an `If-Range` or an `If-Match` with
that `ETag`, a `206` with which this crate answers the `Range` of that request
sends a part of a file as it is stored, and not a part of the encoded bytes
that the client received. The adapter can likewise answer with `304` a request
whose `If-None-Match` names that `ETag` and that does not accept the coding of
that response. For a file that the serving helpers serve and that clients are
to resume in an encoded form, store a `.br` or `.gz` sibling of it: the
rustdoc of `site_pkg_dir_service` says when the serving helpers look for one,
and the above holds for a request to which they send the file itself.

A request that this crate answers with `206` or `416` for its `Range` when
it has no `If-Range` field gets the whole file with `200` instead when it has
an `If-Range` that does not select the range and the base status of its
response is `200`; the section "Status" of the documentation of
`ResponseOptions` says what sets that status. An `If-Range` selects the
range only when its first line is the `ETag` that the adapter writes for the
file, as a strong tag, or an HTTP-date of the same second as the
`Last-Modified` that the adapter writes for the file. That `Last-Modified`
is the time of modification of the file whose bytes the response sends, cut
to the second. A client that resumes a download by the date can therefore
get a `206` with a part of the new content of the file when the file changed
while its time of modification stayed in that second, such as after two
writes within one second or after a deployment that gives a new file the
time of modification of the old one. The `ETag` that the adapter writes for
a file does not depend on that second alone.

## Public API at a glance

| Item | Purpose |
|---|---|
| `generate_route_list(app_fn)` | Enumerate Leptos routes for registration |
| `generate_route_list_with_ssg` | Same, also returns a static-site generator |
| `LeptosRoutes::leptos_routes` | Extension trait on `ntex::web::App` to mount routes |
| `register_leptos_routes` | `ServiceConfig`-style alternative for composable setup |
| `leptos_routes_service` | The same routes as one service, for the `service` method of an `App`, a `ServiceConfig` or a scope |
| `handle_server_fns` | Returns a `Route` that dispatches all registered server functions |
| `file_and_error_handler` | Serves files from `site_root`, falls back to a shell on 404 or answers otherwise, as its documentation gives |
| `site_pkg_dir_service` | Serves `cargo-leptos`-produced JS/WASM/CSS bundle, including `.br`/`.gz` siblings |
| `NtexServerFnBackend` | Use as `server = leptos_ntex_unofficial::NtexServerFnBackend` on `#[server]` |
| `extract` | Extract ntex extractors (e.g. `HttpRequest`) from a server function |
| `extract_with_state` | Same, for an extractor that needs an application state the application passes |
| `redirect(path)` | Ask for a redirect from inside a server function or, where `<Redirect/>` calls it, the server render of a page, before the adapter takes the response options; its rustdoc says how the response carries it |
| `ResponseOptions` | Mutate response headers/status from inside a server function |
| `LeptosServerFnConfig` | Configure payload limit, WebSocket buffer, WS subprotocol |
| `PanicResponse` | Set the response to a request whose application code panicked before the adapter returned its response |
| `try_init_executor` | Eagerly install the ntex-backed Leptos executor |
| `register_explicit` | Manually register server functions when `inventory` is unavailable |
| `server_fn_paths`, `get_server_fn_service` | Advanced hooks for custom server-fn routing |

See the [API docs](https://docs.rs/leptos-ntex-unofficial) for the full list,
signatures, and runnable snippets.

## Feature flags

| Feature | Effect |
|---|---|
| `tracing` | Run the future that answers a request to a route of the adapter, and the future that `handle_response_inner` returns, inside a `tracing` span named `request`, of level `TRACE`, with the target `leptos_ntex_unofficial::diag` and the fields `method` and `path` |
| `islands-router` | Forwards to `leptos/islands-router` and enables `tachys/islands`; see the note on `<For>` keys below |
| `cookie` | Enable ntex's cookie support (`ntex/cookie`) for cookie-reading extractors; required to build `examples/auth_extractor.rs` |

Nothing is enabled by default.

With `islands-router`, `tachys` 0.2.19 implements `SerializableKey`, which
`<For>` of `leptos` 0.8.20 requires of its key type, only for types that
implement `serde::Serialize`; implement it for the key type, for example by
deriving it. For a key type of another crate that does not implement it, key
`<For>` items by a local type that wraps the key and implements
`serde::Serialize`. With this feature, the keys of `<For>` items can be written
into HTML comments of the page without escaping, so a key that holds user input
can end such a comment and inject markup. Key `<For>` items by values that hold
no user input, such as numeric ids.

## Configuring server-fn limits

`LeptosServerFnConfig` is read at request time from the values of the
`WebAppConfig` of the application:

```rust,no_run
use leptos_ntex_unofficial::{handle_server_fns, LeptosServerFnConfig};
use ntex::web::{App as NtexApp, WebAppConfig};

let _app = NtexApp::default()
    .with_config(
        WebAppConfig::new().set_value(
            LeptosServerFnConfig::new()
                .with_payload_limit(8 * 1024 * 1024) // 8 MiB
                .with_ws_channel_buffer(512)
                .with_ws_subprotocol("graphql-ws"),
        ),
    )
    .route("/api/{tail}*", handle_server_fns());
```

If you don't register a `LeptosServerFnConfig`, the defaults from
[`DEFAULT_PAYLOAD_LIMIT`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/constant.DEFAULT_PAYLOAD_LIMIT.html)
and
[`DEFAULT_WS_CHANNEL_BUFFER`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/constant.DEFAULT_WS_CHANNEL_BUFFER.html)
are used.

Configured WebSocket subprotocols are only echoed when the client offered the
same protocol in `Sec-WebSocket-Protocol`. For dynamic negotiation, use a
custom ntex WebSocket handler and `ntex::web::ws::subprotocols`.

### Streaming and connection lifetime

The payload limit applies to incoming HTTP bodies; `payload_limit` of
`LeptosServerFnConfig` in the [API docs](https://docs.rs/leptos-ntex-unofficial)
gives the WebSocket messages that it bounds. Oversized declared lengths and
overflow observed by the dispatcher before it returns the response produce
`413`. A streaming server function can return its response before it finishes
reading its input. A later input error remains a stream error, even if no
response bytes have reached the client yet; an already sent status cannot
change. On HTTP/1 the adapter terminates a failed response connection; HTTP/2
keeps ntex's native stream-error handling. A lazy response can therefore end
without any response bytes or with an incomplete original response. Clients must
treat a truncated body as a failed response.

Application headers supplied through `ResponseOptions` reach handshake and
payload-limit errors detected after context setup. These errors retain their
own status and supported WebSocket version header; the section "Header fields"
of the rustdoc of `ResponseOptions` gives which headers set through it they
carry and how a header set through it joins a response.
Rejections before context setup, including an oversized declared
`Content-Length`, do not run the context callback.

For a request over HTTP/1.1 whose `Expect` field lists `100-continue`, the
HTTP/1 service of ntex 4.8 writes `100 Continue` to the connection before it
calls the application, unless a control service given to
`HttpService::h1_control` answers the expectation itself
(`h1::Control::Expect`); `web::server` gives none. The HTTP/2 service does the same on the stream of a
request that does not end with its head (`HttpService::h2_control`). An answer
that the adapter gives from the head of a request alone, such as the `413` for
a declared `Content-Length` above `payload_limit`, therefore reaches a client
that ntex has already told to send the body; for a request over HTTP/1, the
rustdoc of `LeptosServerFnConfig::payload_limit` says what becomes of that body
and of the connection. ntex acts on no other expectation, and on none in a
request over HTTP/1.0, which it hands on without a `100 Continue`.

HEAD still constructs the response, including SSR setup and any required
prefetch, and the adapter hands out its body as it hands out the body of any
other response. The HTTP/1 and HTTP/2 services of ntex 4.8 write no byte of
that body and do not poll it. A middleware of the application that reads the
body of a response to HEAD reads what the handler built for that request.

The WebSocket bridge has one I/O task per connection. How far it reads the
client ahead of the application is given by `try_into_websocket` of
`NtexRequest` in the [API docs](https://docs.rs/leptos-ntex-unofficial), and it
waits for transport write capacity before taking more output. The same rustdoc
states what the function still receives from its input stream once the
exchange of the connection ends, and how long the connection waits for the
function then. That rustdoc also says whether the adapter sends a client a Close
frame for a stop of the server, and what ntex does, once the adapter closes the
transport of a client, with the bytes that it has not written to that client
yet: that depends on the `shutdown_timeout` of the `IoConfig` of the server, a
setting of ntex that the operator sets.
`ws_channel_buffer` is a message count, not a connection memory quota:
each of the two channels of a connection holds up to one message more than
that count, and memory includes fragment assembly, the incoming message that
the bridge holds for the input channel, the current output message, ntex
buffers and socket buffers. The rustdoc of
`LeptosServerFnConfig::ws_channel_buffer` gives how many messages of a client
that its task has decoded a connection holds while the function has not taken
them, and that number under the defaults; the operator bounds those messages
with `ws_channel_buffer` and `payload_limit`. If input stays full and the
application retains its receiver without reading it, ntex may also delay
observing a transport close until reading resumes; there is no automatic
application inactivity timeout. The incoming payload limit
does not limit application-produced output message sizes.

A WebSocket server function runs before the `101`: the connection is upgraded
once the function and its server-function middleware have returned, and the
handshake can be answered over HTTP instead, for example for an error of the
function, for a status set through `ResponseOptions`, and for the `302` that the
form redirect of `server_fn` gives a handshake with `Accept: text/html` when the
service of the function keeps its `Location`. The
`try_into_websocket` of `NtexRequest` in the [API
docs](https://docs.rs/leptos-ntex-unofficial) gives the rule. The checks of a
request that the section "Recommended ntex wiring" leaves to the application
apply to a handshake as to any other request to a server function. The check
that the adapter makes of the handshake does not read `Host`; the section
"Proxy headers" says what ntex checks of that field and with which setting.

The adapter has two time limits of its own on a request, of 5 seconds and of
one second: the rustdoc of `LeptosServerFnConfig::payload_limit` says which
wait for a request body the first ends and what follows, and the rustdoc of
`try_into_websocket` of `NtexRequest` says which waits of a WebSocket
connection the second ends. It sets no time limit on the work of a handler
before its answer, such as the wait of a page for a resource or the run of a
server function, and none on the wait of a response body for its next chunk,
such as that of a streamed page or of a stream that a server function returns:
bound such work in the application, for example with a timeout around the wait
for a resource. The rustdoc of `NtexExecutor` says what of that work ends when
the client of a request ends or resets its connection, or resets the stream of
a request over HTTP/2.

The HTTP/1 service of ntex 4.8 bounds by default the read of the head of a
request (`HttpServiceConfig::set_headers_read_rate`). Two more of its time
limits are off by default: `HttpServiceConfig::set_payload_read_rate`, for a
request body that arrives slower than the setting allows, and
`HttpServiceConfig::set_write_timeout`, for a connection whose client does not
read enough of the response to end the write backpressure of the connection.
Both are set in the `SharedCfg` of the listener, and the rustdoc of each says
what ntex does when it expires. None of these settings changes HTTP/2. There,
ntex-h2 4.5 has a capacity timeout, 5 seconds by default, for a stream that
waits for flow-control send capacity; the rustdoc of
`Http2ServiceConfig::set_capacity_timeout` of `ntex::http::h2` says when it
resets the stream. The rustdoc of `NtexExecutor` says what bounds the write of
a response over HTTP/2 whose client does not read the connection.

A request for a static route can also wait for a task of the blocking thread
pool, for a lock on a lock file of static pages and, at a cache miss, for the
render of its page; the section "Static routes and deployment" says whether
and by what each of these waits is bounded.

### Static routes and deployment

Generated static HTML is shared by requests for a static route.
Use it only for public representations: request-specific cookies, headers,
nonces or personal data captured during generation are also shared. Use dynamic
SSR for representations that depend on the requesting user.
Generation uses a synthetic request; it does not receive the visitor's cookies.
That request has the header `Host: localhost:8080`, and ntex resolves its scheme
as `http`, also when a visitor's request starts the render. The path of a
visitor's request names the page, and its query does not; the render sees no
query, neither in its request nor in the URL of the Leptos router, and no peer
address. The page gets the
context `leptos_router::Method::Get`, also when its route is listed for another
method. A static route answers a request that has the `Islands-Router` field,
which a navigation of the islands router sends, as it answers any other
request, and the adapter provides no `IslandsRouterNavigation` context to the
render of a static page, also when such a request starts it.
Build absolute URLs for static pages from application configuration
supplied through
`additional_context`, not from the request.
Values supplied by the app through `additional_context` and `ResponseOptions`
are still captured, including `Set-Cookie`. Setting `Cache-Control: private` or
`no-store` controls downstream HTTP caches; it does not switch a static route to
per-user rendering or prevent the origin from saving its generated artifact.

`file_and_error_handler`, `file_and_error_handler_with_context`, static
routes, `StaticRoutePolicy::open`, `try_generate` and the generation and
publication of a static page use one directory for a `site_root`, as long as
one of them holds it: the directory that the path named when one of them first
used it, where a `..` after a name that does not exist takes that name back,
so `site/missing/..` names `site` and `site/missing` is not made. The handlers
and static routes hold it from their first read of a file or a stored page, a
runtime that started generating into it from that start, a generation and an
installation of a policy while they run, and a policy while the policy lives.
`site_pkg_dir_service` opens the
directory that `site_pkg_dir` names from `site_root` when it first reads a
file. The
later reads of the handlers, static routes and `site_pkg_dir_service` open
files and stored pages through the directory taken then; while no directory
could be opened, each read tries to open it again. When one of these reads
cannot open the file that its lookup found, or a read of a stored page cannot
open the metadata record of the page, the read looks the path up once more and
answers by that lookup and the open after it. On Unix targets, so does a read
that does not open the metadata record of the file, or a read of a stored page
that does not open the publication lock, in the directory where its lookup
found the file after that directory was removed and the file system reports it
with a link count of 0; the open of the file does not follow a symlink at its
name, and takes a symlink there for an entry that is not a regular file. A
read of a file by `file_and_error_handler`,
`file_and_error_handler_with_context` or
`site_pkg_dir_service` that fails with an error other than one that says that
no regular file is at the path that it reads in the served directory, or
whose blocking task panics, is answered with `500` and an empty body, and the
error is reported.

A site root trusts whoever can write into its directory or open one of the
lock files of its static pages, and the configuration of the operator; it does
not trust remote clients or other local users, and the directories above it
must not be writable by them. Whoever writes into the site root writes the
files and the metadata records that the responses from it are built from: a
reader checks a metadata record against the digest of its HTML (see below), not
against who wrote it. `file_and_error_handler`,
`file_and_error_handler_with_context` and `site_pkg_dir_service` look for the
metadata record of a file beside the file that their lookup reaches, under the
name of that file, so they can serve as a file without metadata a hard link to
the HTML of a page under another name, a metadata record that a request reaches
through a symlink, since the adapter does not check the target of a symlink for
hidden names, and the HTML of a page between the two steps in which a
publication replaces a directory at the name of its record with the record.
Whoever can open a lock file of static pages can hold a lock on it; the
paragraph about these locks below says what waits for it. A
`.leptos-static-policy.lock` in a directory above the site root that holds a
record, that another holder has locked exclusively, or that cannot be read as a
control file makes each publication into the site root without a policy fail,
and refuses the installation of a policy into it.

`site_root` and `site_pkg_dir` are part of that trusted configuration, and
where they lead is not validated: `site_pkg_dir_service` opens `site_root`
joined with `site_pkg_dir` without a `/` at either end as the operating system
resolves that path, so a `..` or a symlink in `site_pkg_dir` can name a
directory outside the directory of `site_root`. In leptos_config 0.8.10, a
`LeptosOptions` built with its builder has the `site_root` `.`, the working
directory of the process, unless the builder sets it, and
`get_configuration(None)` gives the `site_root` `target/site` when
`LEPTOS_SITE_ROOT` is not set.

Deploy each generated HTML file together with its hidden metadata, stored as
`.leptos-static-metadata/<HTML filename>` in the same parent directory. The
metadata entry follows the same filename limits and case/Unicode equivalence
rules as the HTML entry. `.leptos-static-metadata` is reserved for this
protocol: when deploying it separately, preserve the parent directory's case and
Unicode lookup rules, including any per-directory filesystem flags. A dangling
metadata symlink or metadata-directory symlink is a damaged artifact, so it
permits neither guessed metadata nor serving as a metadata-free file. A link
with a missing or unrepresentable target is damaged metadata, even when its own
filename is short. Regeneration can replace a damaged final metadata entry; an
unusable metadata directory, including an ordinary file at that name, cannot be
published into and is never removed or replaced by the adapter. A metadata
symlink to a regular file or a metadata-directory symlink to a directory is
usable only when its target is a relative path that stays inside the directory
that holds the HTML file; one whose target leads out of that directory, also
into another directory of the site root, or is an absolute path, is a damaged
artifact. The directory form preserves the captured status and response headers,
including an explicitly selected media type, across process restarts in a
metadata record of at most 1 MiB, the limit that the rustdoc of `MetadataRecord`
in `src/static_routes/record.rs` gives. The section "Header fields" of the
rustdoc of `ResponseOptions` gives which of the captured header fields a static
route sends with the file of its page, and the media type that it gives that
file. The per-directory publication and scratch bucket lock files may be omitted
from an immutable deployment. The root's `.leptos-static-policy.lock` stores an
installed budget and must be retained if publication may resume. The adapter
does not repair a `.leptos-static-policy.lock` that is not empty and holds no
policy record in the form that it writes: each publication into the root and
each installation of a policy into it fails with
`StaticStorageError::InvalidPolicy`. To recover, stop the processes that serve
from the root or publish into it, remove the file, and start them again; a
process that opens a `StaticRoutePolicy` for the root then writes the record
again. Readers also support complete pairs on read-only storage without creating
lock files; if a concurrent publisher creates a lock, they reopen the pair under
that lock. Existing lock files must remain readable and must never be removed
while cooperating processes are serving or publishing. Before applying metadata,
a reader verifies the HTML digest, or may skip the check when its process
published or verified the same pair before and each file of the pair keeps the
stamp that the process read of it then (`verified::Stamp` in
`src/static_routes.rs`). Present but unreadable or inconsistent metadata is not
replaced with a guessed status. HTML without metadata is treated as a legacy
plain file, so omitting all hidden files loses the captured status and headers.

A precompressed `.br` or `.gz` sibling of a file is the file of the same name
with that extension added, in the same directory. For a path at which a
symlink stands, the serving helpers look for the sibling next to the file that
the symlink resolves to, under the name of that file, and they do not compare a
sibling with the file; the rustdoc of `site_pkg_dir_service` says when they
look for one.

Generation uses capability-relative file operations, exclusive temporary-file
creation, and advisory locks shared by cooperating adapter processes. A
temporary file is named after the file it replaces and is created while its
publisher holds the scratch bucket lock of the page, so a later publication of
the page removes a temporary file of that page that a publisher left when its
process ended. The publication removes the file before the storage limits of a
policy are checked; until then, the file counts toward those limits. If the file
cannot be removed, for example because the directory of the page does not let
the process remove entries, publications of the page fail with an error that
names the file while it stays. A publication that fails after staging a
temporary file and cannot remove that file writes a warning that names the file
and the error. Temporary files named `.leptos-<digest>.tmp.<process id>.<n>`,
which 0.8.0 created, are not removed.
The two file replacements are not a power-loss transaction: interruption between
them can temporarily make the route unavailable until regeneration. If the old
and new HTML bytes are identical, the new metadata can already be valid with the
old file; this format does not preserve a physical generation identifier.
External writers must deploy complete pairs and honor the same coordination.
Arbitrary in-place editing is outside this guarantee. Live publishers must use
the same publication protocol; backward-readable artifacts do not make concurrent
publication by an older adapter version safe.
The `.leptos-static-publish.lock` in each physical parent directory coordinates
the two replacements, including paths that differ only in case or Unicode form
on filesystems that treat them as aliases. Readers hold it shared only while
opening the two files, then validate their pinned contents after releasing it.
Rendering, digest computation and temporary-file preparation happen outside
this publication lock. Preparation takes the scratch bucket lock of the page,
one of 32 per directory, before it writes the temporary pair, so the
cooperating publishers of a directory write their temporary pairs one at a time
per bucket. The lock bounds no memory: a publisher holds the rendered HTML and
the encoded metadata record of its page before it takes the lock. Unrelated
publishers in one bucket can wait for each other's preparation; completed
preparations serialize their commits within the parent directory.
Besides the pair, a publication leaves the `.leptos-static-policy.lock` of the
site root, the directories of the path of the page that it creates, and, in the
directory of the page, the `.leptos-static-publish.lock`, the scratch bucket
lock file of the page, one of `.leptos-static-00.lock` to
`.leptos-static-31.lock`, and `.leptos-static-metadata`, which it creates when
the directory has none. The adapter removes none of these, and does not remove
the pair of a page that is no longer generated.

On-demand generation shares pending work and a regeneration subscription per
entry that the path of the page names below the directory of `site_root` when
the work starts, as described below, and not per route listing: the paths of a
parameterized listing that name different entries are separate work. The
sharing holds among the listings and generators that share a runtime, as the
binding of a policy below describes: those of one `generate_route_list*` call,
and all of those composed by hand. The lists of two `generate_route_list*` calls
in one process share neither: the work that each starts for an entry that both
name, and its regeneration subscription, are its own. A persisted HTML hit
after restart does not restore a live subscription: call
`generator.try_generate(&options).await` on the serving process's ntex runtime
before accepting requests, on every startup, and decide what a failed path
means for the process. Keep that runtime alive while serving. The
documentation of `try_generate` says which pages it renders and for which it
installs regeneration subscriptions. A separate pre-build process cannot
transfer its callbacks or reactive contexts into the server.

Static generation renders each page in the request scope of the thread that
runs it, in a serving process and in a pre-build process alike. Inside a
running ntex System, as in the quick start, the adapter opens that scope
itself; on a thread without one, open a `RequestScope` before calling
`try_generate`. Without a scope, the documentation of `try_generate` says which
of its paths fail and when the missing scope is reported on stderr.

A generation belongs to the outermost open request scope of the thread that
started it: the scope that the adapter or `RequestRuntime` opens on that
thread, or the outermost `RequestScope` opened by hand. It ends when the ntex
runtime of that thread stops, as when the worker stops or panics, or when that
scope closes while the runtime runs, even while it renders. A cache miss that waits
for it on another worker is then answered with `500`, the capacity it holds
returns to the policy, and its regeneration subscriptions end with it and are
not moved to another worker. A request for a page that the generation had
published is then served from the page's file and does not install a
regeneration subscription, as after a restart (see above); the next cache miss
of a page that it had not published starts a new generation. Closing a nested
`RequestScope` does not end a generation, and does not close the `Request` that
its renders provide to the application, which is registered in the scope that
owns the generation.

When a cache miss starts a new generation, its app function and
`additional_context` become the rendering callbacks for later regeneration
events. A request that joins a generation that another request already waits for
shares the result of that generation. An existing subscription retains its
initial reactive scope and is not recreated for a cache miss, including when the
initial generation creates a relative `site_root`. Static file hits do not run
rendering callbacks.

Generation work is keyed by the entry that the path of the page names below
the directory of `site_root` when the work starts: the names of the
directories of that path below that directory plus the name of the entry,
without following a final symlink. While a
policy lives, cache misses whose `site_root` is the directory directly above the
directory of that policy share the work of one entry with the cache misses and
regenerations of that entry under the policy. A missing entry keeps its
requested spelling. Where the existing directory that holds the entry
demonstrably folds ASCII case, the spellings of the name of the entry fold, so
that aliases of one future or replaced entry that differ only in the ASCII case
of that name share one generation and one regeneration subscription. On Unix,
the adapter reads that rule from an existing entry that shows it (the rustdoc of
`case_witness` in `src/static_routes.rs` says which entries do): the entry
itself, otherwise another entry of that directory, otherwise, while the
directories stay on one volume, an entry of the nearest directory above it that
has one, up to the site root and then above it; where it finds none, as for an
empty directory at the root of a volume, the name does not fold and such aliases
are separate work. A name in an empty directory follows the
rule found above that directory, even where the directory's own rule differs.
Spellings that differ outside ASCII case, such as non-ASCII case or Unicode
normalization of a missing entry, and the names of missing directories of the
path, do not fold. Distinct symlinks to one target, including hard-linked
symlink entries, are separate work.

The page of `/x` is stored in `x.html` and the page of `/x/` in `x/index.html`,
the file names being the percent-decoded segments of the path. Static routes
answer a path whose last segment is `index`, which would share the file of the
path that ends with `/`, or a path with a segment ending in `.html` before its
last segment, which would need a directory at the name of the file of another
page, with `404` without rendering it; `try_generate` returns such a resolved
path among its failures without publishing it, with
`StaticPolicyError::InvalidPath`, an error that does not say what makes the
path invalid. `file_and_error_handler`,
`file_and_error_handler_with_context` and `site_pkg_dir_service` find no file
to serve at a path whose file has a metadata record under its name in the
metadata directory beside it, as `/x.html` and `/x/index.html` of the
published pages of `/x` and `/x/` have, or has a regular file at the name of
that metadata directory; `file_and_error_handler` and
`file_and_error_handler_with_context` find none either at a symlink to a file
with such a record in the same directory as the symlink, or at a path whose
file has a directory or a dangling symlink at the name of its record.

Static routes render the page of a path for one spelling of the path, its
canonical spelling. In the canonical spelling, each segment of the path is
percent-decoded, where a `%` that two hex digits do not follow is the
character `%`, and is encoded again: the ASCII characters from `!` to `~`
other than `"`, `#`, `%`, `/`, `<`, `>`, `?`, `\`, `` ` ``, `{` and `}` are
written as they are, and every other byte as `%XX` with uppercase hex digits.
A static route answers a request whose path is in another spelling with `404`
before a published page is read or a render starts: `/%61bout`, whose
canonical spelling is `/about`, is answered with `404` whether or not the page
of `/about` is published, and so are `/caf%c3%a9` and `/café` sent without
percent-encoding, whose canonical spelling is `/caf%C3%A9`. Link to static
pages in the canonical spelling. `try_generate` renders the page of a resolved
path for the canonical spelling of that path.

The routes that render a page for each request are the routes of
`leptos_routes_service*`, `LeptosRoutes` and `register_leptos_routes` for the
listings of a mode other than `SsrMode::Static`, the routes of the `render_app_*`
functions, a route on which the application binds a handler that answers
with the response of the future of `handle_response_inner`, and the routes
of `file_and_error_handler`
and `file_and_error_handler_with_context` for a `GET` or `HEAD` request that
reaches the shell in the order that the rustdoc of
`file_and_error_handler_with_context` gives. They render no page for a request whose
path is not in its canonical spelling or has a segment that decodes to `.` or
`..`; when the request reaches that refusal, the answer is `404` with an
empty body. For a route mounted at `/<prefix>/{tail}*`, requests for
`/<prefix>/%61bout`, `/<prefix>/..\admin` and `/<prefix>/../admin` are
such requests. When the path of the request is in its canonical spelling, their
Leptos router reads that path as the request spells it. Link to these pages
in the canonical spelling, and write the text of the static segments of a
route in it: the rustdoc of `generate_route_list` gives the routes that have
no listing. The rustdocs of `handle_response_inner` and
`file_and_error_handler_with_context`, and the rustdoc of
`LeptosServerFnConfig::payload_limit` for the body of the request, give
answers that come before that refusal or replace it.
`file_and_error_handler_with_context` searches for a file before that
refusal.

The paths of the two paragraphs above are the paths that ntex hands to the
application; by default, ntex 4.8.0 hands on the request target as received.
With `HttpServiceConfig::set_request_target_normalization(true)`, ntex answers
a malformed target, such as `/%ZZ` or a raw `/café`, with `400`, as
`set_request_target_validation(true)` alone does, and normalizes a valid one:
it removes dot segments, decodes percent-encoded ASCII letters, digits, `-`,
`.`, `_` and `~`, and writes other escapes with uppercase hex digits, so
`/<prefix>/x/../about` and `/<prefix>/%61bout` reach the page of
`/<prefix>/about`; `%2F` and empty segments stay. It also percent-encodes `[`,
`]`, `^` and `|`, which the canonical spelling writes as they are, so a page
whose path has one of them is then answered with `404` in any spelling.

Static routes match `index` and `.html` in any ASCII case and without the code
points that HFS Plus ignores in names (U+200C to U+200F, U+202A to U+202E,
U+206A to U+206F and U+FEFF). On a file system that opens one file for names
that differ only in case, in Unicode normalization or in code points that it
ignores, other paths whose names differ only in that way, such as `/About` and
`/about`, share one file: once the page of one of them is published, requests
for the other are served that page. Keep the site root of static pages on a file
system that distinguishes case and Unicode normalization and ignores no code
points in names. Static rendering and its context must describe shared content;
use dynamic SSR for representations that vary by visitor or request.

The [`isr_startup` example](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/isr_startup.rs) demonstrates this sequence
and a bounded refresh notification channel:

```sh
cargo run --locked --example isr_startup -- target/isr-site
# In another terminal:
curl -X POST http://127.0.0.1:3000/refresh
```

Visit `http://127.0.0.1:3000/`, request a refresh, and reload after regeneration.
The endpoint returns 202 while work is pending; rapid changes are coalesced.
The revision is in-memory demo data and resets after restart. Restarting the
command refreshes the saved page and recreates the listener in the new process.

To serve existing artifacts without startup generation or the refresh endpoint:

```sh
cargo run --locked --example isr_startup -- target/isr-site --prebuilt
```

`--prebuilt` only changes the example's startup. It does not provide a general
no-generation mode: Static handlers can still attempt on-demand rendering when
an artifact is missing or inconsistent. Deploy complete HTML/metadata/lock
artifacts and enforce filesystem permissions separately for read-only storage.
Valid prebuilt artifacts are served without installing a regeneration subscription.

`StaticWorkLimits` and `StaticStorageLimits` take effect through a
`StaticRoutePolicy`, and installing one requires Unix (see below). The
documentation of `StaticWorkLimits` says which cache misses start a
generation, what a generation keeps, and what a render whose status is 4xx or
5xx leaves of the stored page of its path, with and without a policy.

The adapter reads the page of a static route for a request, and publishes a
page, through `ntex::rt::spawn_blocking`; the work limits of a policy
(`StaticWorkLimits`) do not bound the reads of cache hits. In ntex-rt 4.9.0,
`spawn_blocking` runs a task in the blocking thread pool of the
current ntex System of the calling thread, and on the calling thread itself
when that thread has no current System. When no idle thread of that pool takes
a task and the number of its threads that have started and not exited is at
least `thread_pool_limit` of the System builder (256 unless it is set, and one
when it is set to zero), the task waits in a queue without a bound.

The default has no automatic disk quota or eviction. To opt into admission
limits, open one `StaticRoutePolicy` per process and bind it to the route
listings or their generator before that site root starts generating. Listings
and generators produced by one `generate_route_list*` call share a runtime, as
do all listings and generators composed by hand; binding the policy through
`configure_generator` or `configure_routes` on either side governs both.
Where no ntex System runs, `futures::executor::block_on` can await
`StaticRoutePolicy::open`; its rustdoc says on which thread the installation
runs. `StaticStorageLimits`
sets logical named-file bytes and namespace entries for cooperating processes
using the same site root. `StaticWorkLimits` sets process-local active renders,
live regeneration streams and waiting callers. Every limit defaults to `None`;
zero refuses acquisition of that resource. Handles opened independently share
the persisted storage policy but have independent work counters.

The [`isr_startup` example](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/isr_startup.rs)
also demonstrates policy installation and `try_generate`:

```sh
cargo run --locked --example isr_startup -- target/bounded-isr --bounded
```

Its limits are demonstration values, not recommended capacities or library
defaults. Choose limits for your route set, assets and publication peak.
`try_generate` returns the count of completed pages that the documentation of
`StaticGenerationReport::completed` describes and, when one or more paths have
a `StaticPolicyError`, the failures that the documentation of
`StaticGenerationError::failures` describes; earlier artifacts and
subscriptions survive a later failure.
A refused capacity on an HTTP cache miss returns `503`; a configuration fault,
such as a publisher that is not bound to the installed policy, returns `500`.
Cache hits continue serving existing artifacts. No eviction is performed. A
static generation that needs a render slot to regenerate its page after an ISR
trigger, or to render a path of `try_generate`, waits for one while every render
slot of its policy is in use, unless the render limit is zero. A
generation waits from the moment it queues for a slot until the queue hands it a
returned slot or it leaves the queue, and it can queue again for a later render.
A path of `try_generate` that meets the waiting generation of its page waits
with it, and a cache miss of that page is refused while the generation waits.
Returned render slots go to the waiting generations of their policy in the order
the generations began to wait, and while a generation waits no render slot of
its policy is free for any other static render. While a generation holds a slot
that the queue handed it and its render has not started, a cache miss of its
page is not refused for a render slot. Filesystem admission failures are
reported and require a later trigger or cache miss after the condition has been
resolved.
When the publication of the page of a cache miss fails for a reason other than
a refused capacity, the cache miss is answered with `500`, and while the page
stays unpublished, each later request of that path is a cache miss; in a site
root that the process cannot write into, such a cache miss renders the page
again unless a limit refuses it. A page whose metadata record
is over the limit given above is the exception: it is not published, and the
cache miss is answered with the rendered page.
The documentation of `try_generate` says, with and without a policy, after which
outcomes of the publication of a page it installs regeneration subscriptions.

The adapter sets no time limit on the render of a static page: bound the work
of a render, such as the fetches of its resources, in the application. When
only requests wait for the render of a route without regeneration, the
generation of its page drops the render once the last of them leaves; the
render of a route that declares regeneration goes on when its callers leave.
The documentation of `NtexExecutor` says what of such a request ends when its
client ends or resets the connection, or resets the stream of a request over
HTTP/2.
While a render goes on, the requests and the paths of `try_generate` that join
the generation of its page wait for it (see above), and under the render limit
of a policy it holds a render slot, so the generation of a path of
`try_generate` that waits for a slot can wait behind it.

Static generation writes the warnings described here as `tracing` events with
the target `leptos_ntex_unofficial::diag` when the `tracing` feature is enabled,
and otherwise as stderr lines that start with `warning: `. Without the `tracing`
feature, the thread that makes a report writes its line to stderr itself and
goes on once that write returns. A generation whose render or publication fails
is reported once, with its path, however many cache misses wait for it and when
none does, as for a regeneration after an ISR trigger. An error render that
leaves a published page in place is reported: a page that the same generation
published earlier, or a page that an earlier process left on disk when a path of
`try_generate` renders it and the generation reads that page. A generation that
looks for the stored page and cannot read it reports that, and proceeds as if no
page were stored. A route that declares regeneration is reported when the render
that was to install the regeneration provides no route parameters, as when the
app function renders the route without a `Router`. A work limit that refuses is
reported at its first refusal, and again only after a unit of it has become
free, not for each refused request. A generation whose task panics is reported
with its path. When a panic closes the request scope of a worker, or a request
waited for a generation that the scope ran as that generation ended with the
scope, one line reports how many of its generations ended with it.

Storage accounting includes existing assets, metadata, hidden locks, staging,
crash remnants and missing parent directories. It reserves the publication peak
while both old and new files exist. This bounds logical file lengths and named
entries, not physical disk blocks, unlinked files still open by readers, or
arbitrary memory allocations made by application rendering. Cached reads do not
scan storage. Managed publications take an exclusive root lock and wait for one
another, and a publication generation in the control record tells cooperating
processes when their cached inventory is stale. A process takes the inventory
of the site root when it installs the policy, and again, at a publication,
only when the generation in the record is not the one at which it kept its
inventory, as after another process began or ended a managed publication, or
when it cannot account for the changes of one of its own publications.
Otherwise it checks the limits against the inventory that it kept, so it does
not see what was added to the root or removed from it other than by a managed
publication: after files are removed from a root that reached a limit, a
process that kept its inventory before the removal still refuses the
publications that the removal made room for, until it takes the inventory
again. To have it taken again, restart the processes that publish into the
root. Installing a policy does not
wait for the root control file while another holder has it. The render permit
remains held until blocking I/O actually ends, even after request cancellation.
Unlimited publishers use the same root control file, without the inventory
scan, and refuse writing into a managed root unless they bind its policy.

The adapter takes each lock on a lock file of static pages, that is on the
`.leptos-static-policy.lock` of the site root, on the scratch bucket lock of a
page and on the `.leptos-static-publish.lock` of the directory of a page, with
a wait and without a time limit, with two exceptions: `StaticRoutePolicy::open`
does not wait for the `.leptos-static-policy.lock` of the root that it
installs a policy in, and can refuse the installation before it looks at
that lock (the section "Errors" of its rustdoc gives what it returns);
and the locks that the rustdoc of `FileLock` in `src/fs_boundary.rs` names
are refused at once.
The `.leptos-static-policy.lock` of a directory above the site root or under
it is looked at without a wait. A wait lasts while another holder has the
lock in a mode that excludes its own. The read of a stored page, for a
request or for a generation, and a publication wait in a task of
`ntex::rt::spawn_blocking` (see above). A holder that does not release such a
lock, such as a cooperating process that hangs in a publication, keeps each
read and publication that waits for the lock waiting, with the task or the
thread that waits. Stopping such a holder is left to the operator of the
deployment.

Installing a storage policy currently requires Unix. The policy is immutable
and stored in `.leptos-static-policy.lock`; all cooperating writers for that root
must use this adapter version and matching limits. Do not remove or replace
that file while publishers are running. Independent managed roots must not
overlap; install only while no publisher uses an overlapping, different root.
Installation coordinates publishers using exactly the same root. External
writers and overlapping roots cannot be used to obtain a global disk quota.
Opening a policy may create the root and control file before returning an error.
The default serving path continues to support prebuilt read-only artifacts.
The serving helpers do not open a file when a name of the request path below
the directory that they serve is `.leptos-static-metadata`; the paragraph about
whom a site root trusts above says how they can still serve a metadata record as
a file.

Outside Unix, one target is checked, `x86_64-pc-windows-gnu`, and only by
`cargo check`, which a workflow of this repository runs over the library,
without its tests, with no feature and with all features of this crate.
`cargo check` skips the final step of code generation, so it does not report an
error that the compiler emits only during that step; no test is built or run
for that target.

### Runtime and context

Inside a running ntex System the adapter opens the request scope of a thread
itself, on a worker and on the thread of the System alike; the documentation of
`RequestScope` says when it opens and closes such a scope. On the thread of the
System, where `test::init_service`, a test under `#[ntex::test]` and a
`try_generate` in `main` run, that scope closes when the System returns. The
documentation of `RequestScope` says what such a scope ends and what it
leaves until the process exits, which reactive scopes belong to a scope,
which closes of a scope end them, and, for a scope closed in the root future
of a System, as that documentation names it, what the page that
`handle_response_inner` renders answers and the body of its response sees
then.

`RequestRuntime` is optional. Wrapping the ntex runner in it opens a scope on
each thread of the System before the adapter would open one; that scope closes
after the runner returns and destroys what it holds, on the thread of the
System too. It supports ntex's default Neon backend and its Tokio backend;
enable `features = ["tokio"]` on the application's `ntex` dependency to select
Tokio. `RequestRuntime` preserves that selection and does not install a Tokio
executor.

On a thread without a running ntex System, open a `RequestScope` there, as
below: registering a route of the adapter that runs the application on such a
thread without one panics, and the documentation of `RequestScope` says what
such a route and `handle_response_inner` answer to a request there while no
scope is open.

A panic of application code while the adapter answers a request does not unwind
into the ntex runtime. That covers what the handler of a route that a function
of this crate builds runs, what the future that `handle_response_inner` returns
runs, the reactive scopes of a request that the documentation of `NtexExecutor`
lists, with the `on_cleanup` hooks that run when such a scope ends, the tasks
spawned through `NtexExecutor` or the `Server::spawn` of `NtexServerFnBackend`,
as their documentation says, the render of a page of a static route for the
cache misses that wait for its generation, and the service that
`get_server_fn_service` returns, as the documentation of that function says.
Apart from a panic of such an `on_cleanup` hook, the request is answered as the
documentation of `PanicResponse` says. A panic of an `on_cleanup` hook that the
`additional_context` callback of a route built by
`render_app_async_with_context` registers leaves the answer as it is and is
reported once. Another request in progress on the same worker is still answered.
A panic of the destructor of a value of the application while another panic
unwinds, whatever raised that other panic, can still end the process. That
holds as well for the destructors of the work that a page registered with
`SharedContext::defer_stream` and that its render never began to await: the
adapter leaves that work to Leptos.
A panic in a poll or in the destructor of the body of the request to such a route
or to that future, such as a stream that a middleware of the application puts in
place of that body, does not unwind into the ntex runtime when that route or that
future reads or drops that body at one of the times that the documentation of
`LeptosServerFnConfig::payload_limit` lists: the panic is reported once, and,
when it happens before that route or that future hands the head of its response
to ntex, the request is answered as the documentation of `PanicResponse` says. A
panic in the destructor of that body when it is dropped unread otherwise, while
that route or that future still holds it, is reported once and does not unwind
into the ntex runtime either. The reader of the body of a request over HTTP/1
whose head does not have the upgrade flag, which the route of a server function
hands to its service as the documentation of
`LeptosServerFnConfig::payload_limit` says, reports nothing of a panic in a poll
of that body, or in the destructor of that body at its end or at an error of it:
it resumes the panic in the poll of the reader in which it happened, and the
route reads nothing more of that body.
State that the application shares between requests may be left inconsistent by
the panic; report the failure from the application's own code if the process
must stop. The documentation of `NtexExecutor` says under which reactive Owner
the tasks spawned through it run and, for each scope that it names, that a panic
of such a task spawned in the scope stops it, and what sees that stop. The
documentation of `NtexServerFnBackend` says when a panic of a task of its
`Server::spawn` stops such a scope, and what the stop of the reactive scope of a
request does to the tasks that keep it.

`Request` is a clonable, transferable handle to a native request owned by that
scope. Access the native request through `request.with(|http| ...)`: access on
another thread or after scope closure returns `RequestAccessError`. The callback
must finish before its borrowed request data can be released. Return owned data
when it is needed later, for example `request.with(|http| http.path().to_owned())`.
There is no `Deref`/`DerefMut` access. These are breaking changes to the request
context API; see the migration example below.

The final handle releases its native entry on the origin thread. A final drop on
another thread wakes the root future of `RequestRuntime` to collect it, and in
the scope that the adapter opens the adapter collects it when it next uses that
scope; scope shutdown releases remaining
entries even if an application retained handles or the runtime retained a pending
task, except where the scope that the adapter opens leaves them, as above. Scope
closure makes those handles unavailable. This does not forcibly free
native `HttpRequest` clones explicitly obtained by application code.

For synchronous embedding, create a local `RequestScope` before constructing a
`Request`. Its `collect()` method processes foreign-thread retirements; dropping
it closes all of its entries. A manual scope must enclose the request's actual
work. Scopes are thread-wide, so enclose the whole local run, rather than one
yielding request future that shares the thread with other requests. Such
embedding must arrange `collect()` calls while running if foreign drops should be
reclaimed before scope closure.

Native requests and response bodies still require polling, access and
destruction on their origin thread; the rustdoc of `NtexRequest` says how its
values and those of `NtexServerResponse` move between threads, and the rustdoc
of `handle_response_inner` says the same of the future that it returns.

```rust
use leptos_ntex_unofficial::{Request, RequestScope};

let scope = RequestScope::new();
let native = ntex::web::test::TestRequest::with_uri("/account").to_http_request();
let request = Request::new(&native);
// Previously: request.path().to_owned()
let path = request.with(|http| http.path().to_owned()).unwrap();
assert_eq!(path, "/account");
drop(scope);
assert!(request.with(|http| http.path().to_owned()).is_err());
```

`Request::new` requires an active scope; `Request::try_new` returns an error
without one, and does not panic. `into_inner` returns an owned native request on
the origin thread, and `try_into_inner` returns an error when access is
unavailable. The application assumes responsibility for that native value,
including its thread and destruction.

Executor installation and server-function registration are process-wide.
`try_init_executor()` detects an already selected executor; it does not validate
that the calling thread is currently running a compatible runtime. The
rustdoc of `LeptosRoutes` says for which server functions of the process a
call that registers the routes of Leptos makes a route, and what an excluded
listing of that call changes. Name
`server = leptos_ntex_unofficial::NtexServerFnBackend` on every `#[server]`
function of the binary, and do not link another Leptos server integration
into it; the documentation of `NtexServerFnBackend` says why.

`leptos_server` 0.8.7 keeps the flag that suppresses the loading of resources
during a route walk in one static of the process. The rustdoc of
`generate_route_list` says which calls, polls and destructions of application
code that this adapter makes a walk of the `generate_route_list*` functions
does not overlap, and which lock not to hold while calling them or while
making those calls, polls and destructions.

### Proxy headers

The `ConnectionInfo` of ntex 4.8 uses `Forwarded`, `X-Forwarded-Host`, and
`X-Forwarded-Proto` only when the `WebAppConfig` of the request trusts them,
which it does not by default. Behind a reverse proxy, call
`WebAppConfig::set_forwarded` on the `WebAppConfig` that carries the values of
the adapter, and have the proxy overwrite these fields. The section "Form
redirect" of the rustdoc of `get_server_fn_service` gives the origin against
which the service of a server function reads a form redirect.

The HTTP/1 service of ntex 4.8 does not check the `Host` field by default: it
hands to the application a request over HTTP/1.1 that has no `Host`, more than
one, or one that is not a host with an optional port. With
`HttpServiceConfig::set_host_validation(true)` in the `SharedCfg` of the
listener, it answers `400 Bad Request` to a request over HTTP/1 with more than
one `Host` field line or with a `Host` that is not a host with an optional
port, and to a request over HTTP/1.1 without `Host`; it takes an empty `Host`
value, and a request over HTTP/1.0 without `Host`. The setting does not change
HTTP/2.

## Development

The shortest local feedback loop is:

```sh
cargo fmt --all -- --check
cargo test --locked
cargo test --locked --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --all-features --no-deps
```

See [`CONTRIBUTING.md`](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/CONTRIBUTING.md) for the repository workflow and
release checklist.

## Migrating from `leptos_actix`

The public API intentionally mirrors `leptos_actix`, so most code ports 1:1 by
switching the crate name and the `server = ...` backend:

| `leptos_actix` | `leptos-ntex-unofficial` |
|---|---|
| `use leptos_actix::{...}` | `use leptos_ntex_unofficial::{...}` |
| `server = leptos_actix::ActixServerFnBackend` | `server = leptos_ntex_unofficial::NtexServerFnBackend` |
| `actix-web` types (`HttpRequest`, `HttpResponse`) | `ntex::web::HttpRequest`, `ntex::web::HttpResponse` |
| `actix-files::Files` | `ntex-files::NamedFile` behind `site_pkg_dir_service` / `file_and_error_handler` |

[`ACTIX_TO_NTEX_NOTES.md`](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/ACTIX_TO_NTEX_NOTES.md)
in the repository maps the API of `leptos_actix` and `leptos_axum` to this
crate, compares this crate with the releases of them that it names, and names,
for the topics that it lists, where the behaviour of this crate is documented.

## License

Dual-licensed under either of

* MIT license ([LICENSE-MIT](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/LICENSE-MIT) or <https://opensource.org/licenses/MIT>)
* Apache License 2.0 ([LICENSE-APACHE](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)

at your option.

## Contributing

Bug reports and pull requests are welcome at
<https://github.com/AlexeyMatskevich/leptos_ntex>.

Unless explicitly stated otherwise, any contribution intentionally submitted
for inclusion in this crate by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
