# leptos_actix → leptos_ntex

This file is for readers who know `leptos_actix` or `leptos_axum` and port an
application to ntex. It maps their API to this crate, says what ntex made
different, compares this crate with them and names, for the topics of its last
table, where the behaviour of this crate is documented. The comparisons are
with `leptos_actix` 0.8.8 and `leptos_axum` 0.8.10, called the reference
adapters below.

## Ported from actix

Items of this crate with the name of an item of `leptos_actix`, on ntex types:

- `ResponseParts`, `ResponseOptions`, `Request`, `redirect()`
- `handle_server_fns()` / `handle_server_fns_with_context()`
- `render_app_to_stream*`, `render_app_to_stream_in_order*`,
  `render_app_async*`,
  `render_app_to_stream_with_context_and_replace_blocks`
- `generate_route_list*` family (5 variants)
- `StaticRouteGenerator` and its constructor `new`
- the `LeptosRoutes` trait with impls for `App<St, In, Out, M, F>` and for
  `&mut ServiceConfig<St, In>`
- `extract()` helper (for ntex extractors that operate on the request
  head)

## Borrowed from axum

Items of this crate with the name of an item of `leptos_axum` that
`leptos_actix` does not have, on ntex types:

- **`file_and_error_handler` / `file_and_error_handler_with_context`.** A
  catch-all route; the section "Methods" of the rustdoc of
  `file_and_error_handler_with_context` gives to which request it answers
  with a file, to which with the shell and to which otherwise.
- **`site_pkg_dir_service(options)`.** An ntex scope for
  `options.site_pkg_dir`; see the rustdoc of `site_pkg_dir_service`.
- **`PinnedHtmlStream`.** The type of a stream of HTML bytes.
- **`extract_with_state(&state)`.** Runs an ntex extractor with an
  application state that the application passes; `extract` runs its
  extractor with the state `()`.
- **`generate_request_and_parts(req, payload)`.** Splits a request into its
  server-fn form and a clone of its `HttpRequest`.
- **`handle_response_inner(...)`.** Runs the SSR pipeline on one request, for
  custom route handlers.

## Original to this crate

Some of the public items of this crate that neither reference adapter has:

- **`register_leptos_routes(cfg, ...)`.**  Free-function shortcut for
  `LeptosRoutes` that avoids repeating the bounds of
  `LeptosRoutes for App<St, In, Out, M, F>` at every call site.
- **`leptos_routes_service` and `leptos_routes_service_with_context`.**  The
  routes that `LeptosRoutes` registers, as one service for the `service`
  method of an `App`, a `ServiceConfig` or a scope.
- **`LeptosServerFnConfig`.**  Per-app tunables (`payload_limit`,
  `ws_channel_buffer`, `ws_subprotocol`) registered as a value of the
  `WebAppConfig` of the application (`App::with_config`).
- **`PanicResponse`.**  The response to a request whose application code
  panicked before the adapter returned its response, registered as a value
  of the `WebAppConfig` of the application (`App::with_config`).
- **`register_explicit::<T>()`.**  Manual server-function registration
  for platforms where `inventory` auto-collection doesn't work
  (wasm, edge runtimes) and for test binaries.
- **`server_fn_paths()`.**  Iterator over registered `(path, method)`
  pairs; used internally by `leptos_routes*` and exposed for custom
  routing.
- **`get_server_fn_service()`.**  Returns the service that runs a server
  function, found by path and method, with its middleware, for advanced
  compositions; its documentation says how the service answers a panic,
  and its section "Status and body" what the handler that returns the
  response of the service is responsible for.
- **`try_init_executor()`.**  Fallible executor installation that
  returns `AlreadySet` instead of panicking, for apps that mix
  runtimes and want to fail fast at startup.
- **`StaticRoutePolicy`.** Opt-in limits for one static site root, built from
  `StaticStorageLimits` and `StaticWorkLimits`, which `configure_generator`
  binds to the runtime of a generator; its rustdoc describes them.
- **`RequestScope` and `RequestRuntime`.**  The scope that owns the native
  requests of a thread for a bounded lifetime, and the optional ntex runner that
  adds such a scope to a runtime backend; their rustdoc describes them.

## What had to change for ntex

These differences are forced by ntex's type system or runtime model —
not stylistic:

- **Crate routing.** `actix_web::{App, Route, HttpRequest,
  HttpResponse}` → the `ntex::web` family.
  `HttpServer::new(...).run().await` → `ntex::web::server(...)` with
  an async factory.
- **Application state and verbose bounds on `LeptosRoutes for App<...>`.**
  ntex 4.13 parametrises the application as
  `App<St: State, In, Out, M, F>`, where `St` is the one state type of the
  application and its `State::Error` selects the error domain of the
  application. The functions of the adapter that build a route take the
  type parameters `St: State` and `In` and return `Route<St, In>`. The
  `register_leptos_routes(cfg, ...)` shortcut exists precisely
  because repeating the bounds of `App` at every call site is noisy.
- **`HeaderMap` is not `IntoIterator`.** ntex's `http::HeaderMap`
  doesn't implement an owned `IntoIterator`, so the adapter merges the
  fields of `ResponseParts` into a response by their names, with cloned
  values.
- **`HttpRequest` / `HttpResponse` are `!Send`.** This drives most of
  the adapter's plumbing:
  - `Request` stores a transferable token; a local `RequestScope` owns the
    native request, and `Request::with` reads it in a callback. The rustdoc
    of `RequestScope` gives the lifetime of the native request.
  - `NtexRequest` and `NtexServerResponse` hold a handle to a value of the
    request scope, as `Request` does.
  - `handle_response_inner()` returns a future that is not `Send`.
- **Executor bridge.** `NtexExecutor` is the `any_spawner::CustomExecutor` of
  the adapter: its rustdoc describes it, the rustdoc of `try_init_executor`
  says what installing it returns, and the guide `src/guide/runtime.rs`
  says what the installation does not check.
- **HEAD.** A route of ntex 4.13 that `web::get()` builds takes only `GET`, so
  the adapter registers the route of a `GET` listing for `GET` and `HEAD`.
- **Server-fn mount.** Mount `handle_server_fns()` /
  `handle_server_fns_with_context()` at the tail pattern `/api/{tail}*`. In
  ntex-router 2.3, a tail segment matches the rest of the path, `/` included,
  and a dynamic segment with a custom regular expression, such as
  `{tail:.*}`, is not a tail segment.

### State threading

ntex 4.13 gives an `App` one application state type `St: State`, which
handlers registered with `Route::to_with_state` receive. Typed values are
kept apart from `St`: `WebAppConfig::set_value` stores one value per type,
and `HttpRequest::app_value` reads it. `ntex::web::types` has no `State`
extractor. The adapter reads `LeptosOptions`, `LeptosServerFnConfig` and
`PanicResponse` from the values of the `WebAppConfig` of the application,
and does not pass `St` to a server function. The adapter surfaces this with
three idioms:

- **Reading a value of the `WebAppConfig` from a server fn:**
  `extract::<HttpRequest>().await?`, then `app_value::<T>()` of that
  request, as the extractor in `examples/auth_extractor.rs` reads its
  `AuthState`.
- **Running an extractor that needs an application state:**
  `extract_with_state(&state)`, with a state that the application passes
  itself, for example through `additional_context` and `use_context`;
  `extract` runs its extractor with the state `()`.
- **Propagating state into SSR components:** via
  `leptos_routes_with_context`, the user supplies an
  `additional_context` closure that calls
  `provide_context(state.clone())`.

## Compared with the reference adapters

| This crate | The reference adapters |
|---|---|
| `StaticRouteGenerator` has no `generate`; `try_generate` returns its report or its failures. | `StaticRouteGenerator::generate` returns `()`. |
| The feature `islands-router` enables `leptos/islands-router`, which in `leptos` 0.8.23 enables `tachys/mark_branches`, and `tachys/islands`. | The feature `islands-router` enables only `tachys/islands`. |
| `render_app_to_stream_with_context_and_replace_blocks` builds the same route for either value of `replace_blocks`. | `render_app_to_stream_with_context_and_replace_blocks` discards `replace_blocks` (`_ = replace_blocks;`). |
| Static generation does not write a render whose status is `4xx` or `5xx`. | Static generation gives `leptos_router` the function `was_404`, which is true only for the status `404`. |
| `excluded_routes` do not narrow the `StaticRouteGenerator` of `generate_route_list_with_exclusions_and_ssg`. | `generate_route_list_with_exclusions_and_ssg_and_context` builds its `StaticRouteGenerator` before it removes the excluded listings, so the exclusions do not narrow it either. |
| `generate_request_and_parts` takes an `HttpRequest` and a `Payload` and returns `Result<(NtexRequest, HttpRequest), RequestAccessError>`. | `generate_request_and_parts` of `leptos_axum` takes a `Request<Body>` and returns `(Request<Body>, Parts)`; `leptos_actix` has no such function. |
| `PinnedHtmlStream` is `Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>`, with the `Bytes` of ntex. | `leptos_axum` has an alias of the same name and form; `leptos_actix` has none. |
| `handle_response_inner` returns `Pin<Box<dyn Future<Output = HttpResponse>>>`, which is not `Send`. | `handle_response_inner` of `leptos_axum` returns a `PinnedFuture<Response<Body>>`, which is `Send`; `leptos_actix` has no such function. |
| `site_pkg_dir_service` is an ntex scope for `options.site_pkg_dir`; its rustdoc gives the requests for which the adapter looks for a `.br` or `.gz` sibling of a file. | `site_pkg_dir_service` of `leptos_axum` returns a `ServeDir` of `tower_http` for `options.site_root` with `precompressed_gzip()` and `precompressed_br()`; `leptos_actix` has neither it nor `file_and_error_handler`. |
| The arm of the route registration for an `SsrMode` that has no route builder, which no mode of `leptos_router` 0.8.17 reaches, reports an error and registers a route that answers `500`. | The same arm of `leptos_routes_with_context` is `_ => unreachable!()`. |
| After the service of a server function returns, its handler does not set a `Location` from the `Referer` of the request; the section "Form redirect" of the rustdoc of `get_server_fn_service` gives what the service does with the `Location` of a form post. | `handle_server_fns_with_context` sets the status `302` and the `Referer` of the request as `Location` on the response of the service when `HeaderValue::to_str` gives the first `Accept` field of the request as a string that contains `text/html`, the request has a `Referer` and the response of the service has no `Location`. |
| `redirect` sets `302 Found` in the contexts of a page whatever the `Accept` of the request is. | `redirect` of `leptos_axum` 0.8.10 and of `leptos_actix` 0.8.8, the server redirect of each page that they render, sets `302` only when the first `Accept` line of the request passes `HeaderValue::to_str` and contains `text/html`; otherwise it leaves the status and writes `Location` and `serverfnredirect`. |
| The route of a `GET` listing answers `HEAD` with the handler of `GET`. | `leptos_routes_with_context` of `LeptosRoutes for actix_web::App` in `leptos_actix` registers `web::head().to(HttpResponse::Ok)` on the path of each listing that is neither excluded nor static; the impl for `&mut ServiceConfig` does not. |
| `Request` gives the native request to the callback of `Request::with` and does not implement `Deref`. | `Request` of `leptos_actix` implements `Deref` and `DerefMut` to `HttpRequest`; `leptos_axum` has no `Request` type and provides the `Parts` of the request as a context. |
| The guide `src/guide/static_routes.rs` gives the path that the Leptos router of a page reads and the requests for which no page is rendered. | `leptos_actix` builds the URL of the `RequestUrl` context from `HttpRequest::path` and the query string (`leptos_corrected_path`); `handle_response_inner` of `leptos_axum` builds it from the `path_and_query` of the URI of the request. |
| A static route answers `/x/index` with `404` without rendering it, and `try_generate` lists such a path among its failures; the page of `/x/` is stored in `x/index.html`. | `static_path` adds `index` to a path that ends with `/`, so `/x/` and `/x/index` name one file, and refuses neither. |
| A static route renders a page only when the path that ntex hands to it is in the canonical spelling, which the guide `src/guide/static_routes.rs` gives, and answers a path in another spelling with `404`. | `handle_static_route` passes `req.uri().path()` unchanged to `static_path` and to `ResolvedStaticPath::new`. |

## WebSocket bridge

`try_into_websocket` of `NtexRequest` checks the handshake and gives
`server_fn` its incoming stream, outgoing sink and a response that carries
the prepared upgrade. When the connection switches protocols, the outermost
server-function service of the request takes it with `take_io` and writes the
`101`, built with ntex's public handshake builder, after the function and its
middleware have returned.

One pump polls both directions, and ntex IO wakes it when it reads the end
of the stream of the client and at a failure of the transport. It owns
one incoming sender and polls transport flushing before taking another outgoing
message. This avoids both per-frame pending tasks and an ever-growing encoded
output buffer. Fragment assembly is private to the pump. A blocked input or
transport can delay a control frame behind queued data; the adapter does not
create another unbounded control queue to bypass backpressure.

What a handshake must satisfy, in the order it is checked, and the protocol
version it accepts are declared once, by `Requirement` and
`SUPPORTED_VERSION` in `src/server_fn/websocket.rs`, and the reason phrase of
the refusal of each requirement by `Requirement::reason`.

## Where behaviour is documented

| Topic | Where |
|---|---|
| Body limit of a server function and `413` | README "Configuring server-fn limits"; rustdoc of `LeptosServerFnConfig::payload_limit` |
| WebSocket handshake, frames, close and cancellation | rustdoc of `try_into_websocket` of `NtexRequest`, of `LeptosServerFnConfig::ws_channel_buffer` and `LeptosServerFnConfig::ws_subprotocol`, and of `NtexServerFnBackend` |
| Files, encodings, conditional requests and ranges | rustdoc of `site_pkg_dir_service` and `file_and_error_handler_with_context`; sections "Status" and "Header fields" of the rustdoc of `ResponseOptions`; the guide `src/guide/range_requests.rs` |
| Static routes, publication files, locks, deployment and regeneration | README "Static routes and deployment" for a first deployment; the guide `src/guide/static_routes.rs`; rustdoc of `StaticRouteGenerator::try_generate` |
| Limits of static work and storage | rustdoc of `StaticRoutePolicy`, `StaticStorageLimits` and `StaticWorkLimits` |
| Features | README "Feature flags" |
| `HEAD`, response bodies and connection errors | The guide `src/guide/connections.rs` |
| Lifetime of a request | The guide `src/guide/runtime.rs`; rustdoc of `RequestScope` and `RequestRuntime` |
| Executor | rustdoc of `NtexExecutor` and `try_init_executor` |
| Form redirect and `redirect` | section "Form redirect" of the rustdoc of `get_server_fn_service`; rustdoc of `redirect` |
| What a walk of the route list does not overlap | rustdoc of `generate_route_list` |
| Proxy headers | The guide `src/guide/proxy_headers.rs` |
| Wiring an application | README "Recommended ntex wiring" |
