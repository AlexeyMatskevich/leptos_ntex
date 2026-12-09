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

ntex 4.8 passes a response through the middleware of an `App` in the reverse
of the order in which they were added, so a middleware that is to see what
`Compress` made of a response is added before `Compress`. The page
[`guide::compress`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/compress/index.html)
of the API docs says which responses of this crate `Compress` encodes, and what
an encoding means for the `ETag` of a file, for a `Range` and for a conditional
request.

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

The rustdoc of `LeptosServerFnConfig` says which values apply when none is
registered, and the rustdoc of its field `ws_subprotocol` when the configured
subprotocol is echoed and how to choose one per request.

### Streaming and connection lifetime

The page
[`guide::connections`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/connections/index.html)
of the API docs is the reference on what a client receives of a response whose
body fails, on what ntex does with `Expect: 100-continue` and with a request
for `HEAD`, and on the waits of a request and of a WebSocket connection: what
bounds each of them, in the adapter and in ntex, and what bounds none.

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

The page
[`guide::runtime`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/runtime/index.html)
of the API docs is the reference on the runtime and the request context: when
the adapter opens and closes the request scope of a thread, what
`RequestRuntime` adds to an ntex runner, what a panic of application code does
to the answer of a request, what releases the native entry of a `Request`, and
what is process-wide. The rustdoc of `NtexServerFnBackend` says on which
`#[server]` functions of a binary to name it.

`RequestRuntime` supports ntex's default Neon backend and its Tokio backend;
enable `features = ["tokio"]` on the application's `ntex` dependency to select
Tokio. It does not install a Tokio executor.

Access the native request of a `Request` through `request.with(|http| ...)`;
the rustdoc of `Request` in the [API docs](https://docs.rs/leptos-ntex-unofficial)
says on which thread and until when that access works.
There is no `Deref`/`DerefMut` access. These are breaking changes to the request
context API; see the migration example below.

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

### Proxy headers

The page
[`guide::proxy_headers`](https://docs.rs/leptos-ntex-unofficial/latest/leptos_ntex_unofficial/guide/proxy_headers/index.html)
of the API docs says which forwarded fields ntex trusts, and what ntex checks
of the `Host` field and with which setting.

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
