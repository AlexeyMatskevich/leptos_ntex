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
render of its page; the page
[`guide::static_routes`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/static_routes/index.html)
of the API docs says whether and by what each of these waits is bounded.

### Static routes and deployment

Generated static HTML is shared by requests for a static route.
Use it only for public representations: request-specific cookies, headers,
nonces or personal data captured during generation are also shared. Use dynamic
SSR for representations that depend on the requesting user.

Deploy each generated HTML file together with its hidden metadata, stored as
`.leptos-static-metadata/<HTML filename>` in the same parent directory.
`.leptos-static-metadata` is reserved for this protocol: when deploying it
separately, preserve the parent directory's case and Unicode lookup rules,
including any per-directory filesystem flags. HTML without metadata is treated
as a legacy plain file, so omitting all hidden files loses the captured status
and headers.

A site root trusts whoever can write into its directory or open one of the
lock files of its static pages, and the configuration of the operator; it does
not trust remote clients or other local users, and the directories above it
must not be writable by them.

The default has no automatic disk quota or eviction. The page
[`guide::static_routes`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/static_routes/index.html)
of the API docs is the reference for the rest: what the render of a static
page sees, the files and locks of a site root, the spelling of paths,
regeneration and what a serving process calls at each start, the limits of a
`StaticRoutePolicy`, and what bounds each wait of a request for a static
route.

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
