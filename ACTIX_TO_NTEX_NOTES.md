# leptos_actix → leptos_ntex

This document describes what this adapter changes relative to
`leptos_actix`, and why. It is aimed at readers who already know the
actix integration and want to understand the ntex-specific pieces.

Baseline: `integrations/actix/src/lib.rs` from the `leptos` repository.
Several additions are lifted from `integrations/axum/src/lib.rs` when
axum solves a problem more cleanly than actix does.

## Ported from actix

Core public API mirrors `leptos_actix` so that porting an existing
actix app is close to a crate-rename:

- `ResponseParts`, `ResponseOptions`, `Request`, `redirect()`
- `handle_server_fns()` / `handle_server_fns_with_context()`
- `render_app_to_stream*`, `render_app_to_stream_in_order*`,
  `render_app_async*`,
  `render_app_to_stream_with_context_and_replace_blocks`
- `generate_route_list*` family (5 variants)
- `StaticRouteGenerator` and its constructor `new`
- the `LeptosRoutes` trait with impls for `App<M, T, Err>` and for
  `&mut ServiceConfig<Err>`
- `extract()` helper (for ntex extractors that operate on the request
  head)

Not a 1:1 copy — ntex-specific additions listed below have no actix
or axum counterpart.

Crate-root attributes match too: `#![forbid(unsafe_code)]`,
`#![deny(missing_docs)]`, doc comments on every public item.

## Borrowed from axum

Places where the axum integration has a better primitive than actix
does; all of them adapted to ntex types:

- **`file_and_error_handler` / `file_and_error_handler_with_context`.** A route
  that first tries to serve a file from `options.site_root`, and on miss renders
  the shell with `404 Not Found`; the documentation of `file_and_error_handler`
  names the methods that it takes. Serves the hit path with
  `ntex_files::NamedFile`; the sections "Status" and "Header fields" of the
  rustdoc of `ResponseOptions` say what the context of
  `file_and_error_handler_with_context` changes in that response. Actix's SSR
  integration doesn't ship an equivalent helper.
- **`site_pkg_dir_service(options)`.** Ready-to-use ntex scope for
  `options.site_pkg_dir` under `options.site_root`, analogous to
  axum's `ServeDir` wrapper. Both this helper and the catch-all
  `file_and_error_handler` serve adjacent `.br` / `.gz` variants when
  the request advertises support, while delegating MIME, ETag,
  and Last-Modified to `ntex_files::NamedFile`. The adapter applies
  conditional-request precedence and range corrections at this boundary.
- **`PinnedHtmlStream`.** Public type alias
  `Pin<Box<dyn Stream<Item = io::Result<NBytes>> + Send>>`.
- **`generate_request_and_parts(req, payload) -> (NtexRequest,
  HttpRequest)`.** Symmetric to the axum helper for decomposing a
  request into its server-fn form plus a cloned head.
- **`handle_response_inner(...)`.** Public low-level entry point for
  running the SSR pipeline on a single request (returns
  `PinnedFuture<HttpResponse>`), so it can be embedded in custom
  route handlers.
- **Filesystem I/O on the static path.** Lookup, digest verification and
  publication run on `ntex::rt::spawn_blocking`; ntex-files streams file contents
  through its blocking executor. Response construction still reads file metadata
  synchronously for the unsupported-date guard and range preview/size checks.
  Open directory capabilities anchor lookup and
  publication. A temporary file is named after the file it replaces and is
  created exclusively while its publisher holds the scratch lock of the page;
  a later publication of the page removes a temporary file of that page that a
  publisher left when its process ended. Static HTML and durable response
  metadata use a digest and an advisory lock shared by cooperating processes.
  Each file replacement is atomic, but the pair is not a power-loss
  transaction: an interrupted pair with a mismatching digest is rejected until
  regeneration. Identical old/new HTML bytes can match new metadata even before
  the HTML replacement.

## Original to this crate

The public API of this crate that has no counterpart in either `leptos_actix` or
`leptos_axum` includes:

- **`extract_with_err<T, Err>()`.**  Like `extract()` but
  parameterised over the ntex error renderer. Needed because ntex
  parametrises routes on `Err: ErrorRenderer`, unlike actix/axum.
- **`register_leptos_routes(cfg, ...)`.**  Free-function shortcut for
  `LeptosRoutes` that avoids repeating the verbose
  `App<M, T, Err>` bounds at every call site.
- **`LeptosServerFnConfig`.**  Per-app tunables (`payload_limit`,
  `ws_channel_buffer`, `ws_subprotocol`) registered via
  `App::state`.
- **`PanicResponse`.**  The response to a request whose application code
  panicked before the adapter built its response, registered via
  `App::state`.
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
- **`StaticRoutePolicy` and `StaticRouteGenerator::with_static_policy`.** Opt-in
  limits for one static site root, built from `StaticStorageLimits` and
  `StaticWorkLimits`, to which `with_static_policy` binds a generator; "Optional
  static admission" below describes them.
- **`RequestScope` and `RequestRuntime`.**  The scope that owns the native
  requests of a thread for a bounded lifetime, and the optional ntex runner that
  adds such a scope to a runtime backend; "Managed request lifetime" below
  describes them.
- **Per-method server-fn routing.** When registered through
  `leptos_routes*`, every `(path, method)` gets its own `Route` with
  a method filter so a wrong method is rejected at the router level
  (ntex 3.12.3 returns 404 for an unmatched generated route method).
  The catch-all `handle_server_fns()` returns `405 Method Not Allowed`
  with `Allow` when the path is known but the method is wrong; unknown
  paths still return 400 with the migration-oriented diagnostic.

## What had to change for ntex

These differences are forced by ntex's type system or runtime model —
not stylistic:

- **Crate routing.** `actix_web::{App, Route, HttpRequest,
  HttpResponse}` → the `ntex::web` family.
  `HttpServer::new(...).run().await` → `ntex::web::server(...)` with
  an async factory.
- **Verbose bounds on `LeptosRoutes for App<...>`.** Actix has a
  tighter `App<T>` type; ntex parametrises it on
  `App<M, T: ServiceFactory<..., ntex::service::cfg::SharedCfg>,
  Err: ErrorRenderer>`. The
  `register_leptos_routes(cfg, ...)` shortcut exists precisely
  because repeating those bounds at every call site is noisy.
- **Generic error renderer.** ntex parametrises routes on
  `Err: ErrorRenderer`, so the route builders of the adapter take `Err`
  as a type parameter and build each route with `Route::<Err>::new()`.
- **`HeaderMap` is not `IntoIterator`.** ntex's `http::HeaderMap`
  doesn't implement an owned `IntoIterator`, so the adapter takes
  `ResponseParts` with `std::mem::take` and merges its fields into a
  response by their names, with cloned values.
- **`HttpRequest` / `HttpResponse` are `!Send`.** This drives most of
  the adapter's plumbing:
  - `Request` stores a transferable token; a local `RequestScope` owns the native request.
  - The `server_fn` backend (`NtexRequest`, `NtexServerResponse`,
    `NtexServerFnBackend`) uses `SendWrapper` throughout.
  - `extract()` and `handle_response_inner()` wrap their async
    bodies in `SendWrapper` because `PinnedFuture<HttpResponse>`
    requires `Send`.
- **Managed request lifetime.** Inside a running ntex System the adapter opens
  a local request scope on a thread itself, as the rustdoc of `RequestScope`
  says; `RequestRuntime<DefaultRuntime>` opens one outside each worker's runtime
  execution instead. Origin final-token drops release entries immediately;
  foreign drops wake the runtime of `RequestRuntime` to collect retired
  entries, and the adapter collects those of its own scope when it next uses
  that scope. Closing a scope
  invalidates its tokens even if a backend retains pending tasks; the rustdoc of
  `RequestScope` says which closes leave its remaining native handles instead
  of releasing them. The scope of `RequestRuntime` does not rely on TLS
  destructor order or a keeper task being destroyed.
  Callback access replaces `Deref`/`DerefMut`, and constructing request contexts
  requires a live scope. This is an intentional public compatibility change;
  the README explains access migration. A manually managed scope
  needs explicit collection of foreign retirements while it remains open.
  Native clones deliberately extracted by the application retain their own
  origin-thread lifetime requirements.
- **Executor bridge.** ntex supports three runtimes (`tokio`, `compio`, the
  default `neon`) and `any_spawner` knows about none of them. `NtexExecutor`
  implements `any_spawner::CustomExecutor` by delegating `spawn` / `spawn_local`
  to `ntex::rt::spawn`, which abstracts all three backends and keeps the spawned
  task on the same arbiter that handles the request. The tasks of the route walk
  that the rustdoc of `generate_route_list` defines are the exception, as it
  says. `tests/executor_clean_start.rs` checks that each public name of the
  classes `Start` and `ApplicationRoute` of `tests/support/surface.rs` installs
  `NtexExecutor`, and the rustdoc of `try_init_executor` says what repeated
  calls of that helper do; it lets apps that mix runtimes fail fast at startup
  with `ExecutorError::AlreadySet`. Installation does not check whether the
  caller is currently inside a compatible runtime. When another executor was
  installed first, `try_init_executor` returns that error; `entry::process` in
  `src/entry.rs` says when the adapter warns about another executor, and the
  header of `src/diag.rs` says where the diagnostics of the adapter go.

## State threading

ntex handles state differently from axum (which attaches a single
type parameter `S` to the whole `Router`). In ntex, app state is
typed per value via `.state::<T>(value)` and multiple types can
coexist. The adapter surfaces this with two idioms:

- **Reading state from a server fn:**
  `extract::<ntex::web::types::State<T>>().await?`.
- **Propagating state into SSR components:** via
  `leptos_routes_with_context`, the user supplies an
  `additional_context` closure that calls
  `provide_context(state.clone())`. Identical to actix.

## HEAD routing (RFC 9110 §9.3.2)

Dynamic and statically pre-rendered routes bind HEAD to the GET
handler via `guard::Any(guard::Get()).or(guard::Head())`. ntex's h1
encoder then strips the body at the wire when the request method is
HEAD. The response describes the selected representation without sending its
body. File responses ignore `Range` on HEAD, as required by RFC 9110 §14.2:
a HEAD can therefore return the full representation's `200` and metadata where
the corresponding ranged GET returns `206` and `Content-Range`. This is not a
promise of byte-for-byte identical GET and HEAD headers.

`Route::method()` was intentionally not used for this: `take_guards()`
turns it into an AND-combined `MethodGuard` on the owning Resource,
which would prevent multi-method matching on a single route.

A HEAD on a path that isn't registered falls through to the app's
configured 404 instead of returning a synthetic 200 — that keeps
monitoring honest.

## Server-fn dispatch

Two paths, chosen at registration time:

- **Catch-all.** `handle_server_fns()` / `handle_server_fns_with_context()`
  mount at a single wildcard route and look the target up in
  `REGISTERED_SERVER_FUNCTIONS` per request. Mount it at the ntex tail
  pattern `/api/{tail}*` — **not** actix's `/api/{tail:.*}`, which matches
  only a single segment in ntex-router and would 404 any server-fn endpoint
  containing a slash. Useful for prefix-style mounting and migration from the
  actix shape.
- **Per-path.** When you register via `LeptosRoutes::leptos_routes*`,
  each `(path, method)` gets its own handler closing over a
  pre-resolved `ServerFnTraitObj` with a cached
  `Arc<[Arc<dyn Layer>]>` middleware list. No `HashMap` lookup, no
  per-request `Vec` allocation for the layer list — just one atomic
  increment per request.

Both paths share `dispatch_server_fn(...)`, which sets up the reactive
`Owner`, provided contexts (`Request`, `ResponseOptions`), and the
`Location` header merge from `ResponseOptions` (singleton response
headers replace earlier values; list overrides such as `Cache-Control`
replace the old set while preserving all new values; `Set-Cookie` and
other append-policy fields retain earlier values).

The redirect that `server_fn` gives an HTML form post is settled inside
the service of the function, in a service that sits directly around the
function and inside its middleware; the section "Form redirect" of the
rustdoc of `get_server_fn_service` gives the rule. The service leaves a
`Location` that a server-fn middleware sets as it is. `leptos_axum` 0.8.10 and
`leptos_actix` 0.8.8 answer a request whose `Accept` contains
`text/html` and that carries a `Referer` with a `302` to that `Referer`
when the response of the service has no `Location`; the handlers of this
crate do not.

## Payload limits and 413

`server_fn` 0.8 has no dedicated "request too large" error variant, so
translating overflow into a proper `413 Payload Too Large` needs a
crate-specific path:

- Tunables live in `LeptosServerFnConfig` (register via
  `App::state`). Defaults: `payload_limit = 2 MiB`,
  `ws_channel_buffer = 2048`, `ws_subprotocol = None`.
- **Preflight.** If the request declares `Content-Length` and it
  exceeds the limit, the handler returns 413 without reading any of
  the body.
- **Streaming / chunked overflow.** `collect_payload` and the
  `try_into_stream` adapter enforce the limit as bytes arrive. On
  overflow they stash a request-scoped `PayloadTooLarge` marker into
  `req.extensions_mut()` and surface the underlying error as
  `ServerFnErrorErr::Args` (semantically "error reading arguments
  from the request"). The outer handler observes the marker after the
  `server_fn` pipeline returns and rewrites the response to 413 with
  a human-readable body that states the limit. A lazy streaming input may be
  read only after the function returned its response. Such a later error stays
  a body error even before the first response bytes reach the client. Once the
  response has committed, its status cannot be replaced. A propagated body error aborts
  an HTTP/1 connection; HTTP/2 retains ntex's native stream-error handling.
  Unconditional 413 would require buffering before dispatch and
  would change streaming and duplex behavior.

## WebSocket bridge

`NtexRequest::try_into_websocket` checks the handshake and gives `server_fn`
its incoming stream, outgoing sink and a response that carries the prepared
upgrade. When the connection switches protocols, the outermost
server-function service of the request takes it with `take_io` and writes the
`101`, built with ntex's public handshake builder, after the function and its
middleware have returned; the rustdoc of `NtexRequest::try_into_websocket`
states which response decides. The axum and actix requests of `server_fn`
0.8.13 return their upgrade as the response of the handler as well, so the
function runs before the `101` there too. A private codec validates fields
that ntex's decoded `Frame` loses: reserved bits, control-frame completeness,
minimal lengths and Close payloads.
The normal codec still handles masking, framing and encoding. Its frame limit
is configured from `payload_limit`, with space for valid control frames.

One pump polls both directions and the connection-disconnect signal. It owns
one incoming sender and polls transport flushing before taking another outgoing
message; the rustdoc of `NtexRequest::try_into_websocket` states when it reads
the client. This avoids both per-frame pending tasks and an ever-growing encoded
output buffer. Channel
capacity is a message count plus futures' sender reservations; fragment
assembly, the incoming message that the pump holds for the input channel, one
current output message, ntex watermarks and OS buffers are extra.
Application-created sender clones and arbitrarily large outgoing messages are
not bounded by the incoming message limit.

Fragment assembly is private to the pump. Text is validated after complete
assembly, so a Unicode scalar may span fragments. The rustdoc of
`NtexRequest::try_into_websocket` states the close code of a frame that the
exchange of a connection refuses, and what a connection reads and sends after
its exchange ends.
Sending a typed input error is best effort during teardown and never waits for
an application that has stopped reading. A blocked input or transport can delay
a control frame behind queued data; the adapter does not create another
unbounded control queue to bypass backpressure.

The rustdoc of `NtexRequest::try_into_websocket` states when a disconnect that
ntex reports drops the future of the function and its middleware. The rustdoc of
`NtexServerFnBackend` states when tasks spawned through `Server::spawn` in an
adapter dispatch are cancelled, and that detecting a transport disconnect can be
delayed while the input of the function stays full. The adapter currently has no
inactivity deadline that ends such a connection. The reactive scope of the
dispatch stays alive until those tasks are dropped, then it is cleaned up even
if application code retained an Owner clone.
Direct callers of `Req::try_into_websocket` own their own spawned application
tasks and must manage them themselves.

What a handshake must satisfy, in the order it is checked, and the protocol
versions it accepts are declared once, by `Requirement` and
`SUPPORTED_VERSIONS` in `src/server_fn/websocket.rs`, and the reason phrase of
the refusal of each requirement by `Requirement::reason`. The configured
subprotocol is echoed only when offered. The upgrade explicitly disables HTTP
chunking: removing `Transfer-Encoding` alone does not prevent the HTTP/1
encoder of ntex 3.12.3 from writing it for a 101 response.

Origin policy, authentication and CSRF checks can run in middleware or in the
function: the WebSocket server-function body executes before the 101 response.
The rustdoc of `NtexRequest::try_into_websocket` states when the service of the
function switches the connection and which header fields go with the 101.
Headers that an ntex middleware adds to the returned response are not part of
the 101: ntex discards that response once the connection is taken.

## File serving and static publication

URL components are decoded once and reject `..`, hidden names, separators
and control characters; `.well-known` is allowed only as the directory in the
first segment. The actual opens are relative to directory capabilities:
canonicalization alone is not an authorization check across a concurrent path
replacement. Internal symlinks remain usable when their resolved target is
inside the root. On Unix, nonblocking opens followed by regular-file checks
prevent a FIFO from parking a blocking worker indefinitely.

A shared response builder adapts `NamedFile` semantics at the ntex boundary:
preconditions precede ranges, HEAD ignores Range, `If-Range` gates ranges, and
empty files do not enter ntex-files' zero-length range path. Unknown range units
are ignored. Ranges only modify an otherwise 200 GET response; a captured 201
is a complete 201. Conditional/range requests keep a captured redirect without
range artifacts; ordinary redirects retain the existing HTML-body behavior.
Asset serving, the files of `file_and_error_handler` and generated static
routes serve a stored file through one function, so repeated validators are
handled consistently by all three; the first two also negotiate the encoding.
Identity rejection can yield 406; the rustdoc of `site_pkg_dir_service` gives
the `Vary` of the negotiated file responses and of that 406.

Generated HTML is accompanied by hidden digest/status/header metadata. Readers
use the publication lock when present. If it is absent, they verify a pinned
snapshot and check again for a newly created lock before accepting the result;
a new lock requires reopening the pair under its shared lock. Writers create
the lock before publishing and never delete it. Deploy HTML and metadata
together; immutable/read-only deployment need not include the lock files.
The digest binds metadata to HTML bytes, not to an inode generation. Preparation
uses 32 lock buckets per physical directory to retain one active metadata
serialization buffer and temporary pair per bucket. SHA happens before that
lock. A separate `.leptos-static-publish.lock` coordinates the commit within
each physical parent, including case and Unicode aliases that can choose
different preparation buckets. Its exclusive section covers metadata destination
selection, both replacements and directory synchronization; hashing and staging
are already complete. Readers hold the shared publication lock only while
opening both files and validate the pinned contents after releasing it.
Legacy HTML without metadata keeps plain-file behavior. Changing a root symlink
requires rebuilding the file-serving handler, which caches the canonical root.
Directory capabilities are opened for individual filesystem operations.
Already cached canonical roots are not resolved again when opening the
capability. Compressed siblings still pass through its containment check.
Conditional/range request projection contains only fields consumed by
ntex-files; requests without those controls use the original request directly.

On-demand work and regeneration are owned by the route listing's shared runtime.
A persisted HTML hit does not recreate a regeneration callback or its reactive
Owner after restart. Call `try_generate` in the serving process at startup to
resume the regeneration of the pages for which its rustdoc says it installs
regeneration subscriptions; running a generator in a separate pre-build process
does not move its live subscriptions into the server.
The `isr_startup` example shows both startup paths. Skipping startup generation
does not disable on-demand rendering for a missing or inconsistent artifact;
read-only deployment requires complete artifacts and filesystem permissions.
Concurrent misses share generation; cancellation of the last waiter can cancel
unused pending work. Regeneration streams are dropped before their Owner is
cleaned. Default path cardinality and disk usage remain unlimited; applications
can opt into `StaticRoutePolicy` for named storage and process work budgets.
Static responses are shared
representations, including their captured headers, and must not contain
request-specific private data or nonce values.

Response-body I/O errors preserve their original error and terminate an HTTP/1
connection before ntex's error handler can serialize a second HTTP response.
HTTP/2 retains ntex's native stream-error handling.
Remove this containment, the `NamedFile` request projection and extra WS checks
only after supported dependency versions satisfy the corresponding wire and
lifecycle regressions.

## Feature flags

```toml
[features]
default = []
cookie = ["ntex/cookie"]
tracing = ["dep:tracing"]
islands-router = ["leptos/islands-router", "dep:tachys", "tachys/islands"]
```

- `cookie` enables ntex's cookie support (`ntex/cookie`), giving
  `HttpRequest::cookie(...)` for cookie-reading `FromRequest` extractors.
  Required to build `examples/auth_extractor.rs`.
- `tracing` adds the `tracing` dependency and compiles the code that the
  sources condition on `feature = "tracing"`, including code that opens
  `tracing` spans and records `tracing` events; the code under
  `cfg(not(feature = "tracing"))` is compiled only without it. Where the
  diagnostics of the adapter go is said by the header of `src/diag.rs`.
- `islands-router` switches the stream builders to the
  `*_branching()` variants and activates header-based
  island-navigation detection. It forwards to `leptos/islands-router`,
  which in `leptos` 0.8.20 enables `tachys/mark_branches`, and enables
  `tachys/islands`.
  `leptos_axum` 0.8.9 and `leptos_actix` 0.8.8 enable only
  `tachys/islands` under their `islands-router` feature.

## Known remaining divergences

- `LeptosRoutes for App<...>` carries more verbose type bounds than
  actix; the `register_leptos_routes(cfg, ...)` shortcut is the
  ergonomic escape hatch.
- The managed `Request` context uses scoped callback access instead of the
  native request's `Deref` API. Inside a running ntex System the adapter manages
  that lifetime and retirement collection itself, and `RequestRuntime` is
  optional; manual scopes cover threads without a System.
  Other `SendWrapper` values still require origin-thread polling and destruction.
- `leptos_server` 0.8.7 keeps the flag that suppresses the loading of
  resources during a route walk in one static of the process. The rustdoc of
  `generate_route_list` says which calls, polls and destructions of
  application code that this adapter makes a walk of the
  `generate_route_list*` functions does not overlap.
- The `replace_blocks` argument on
  `render_app_to_stream_with_context_and_replace_blocks` is accepted
  for API parity with `leptos_actix` / `leptos_axum` but is currently
  a no-op — the Leptos HTML-stream APIs don't yet expose a toggle
  for retrojecting blocking `<Suspense/>` fragments into the initial
  payload. This means
  `SsrMode::PartiallyBlocked` produces the same stream as
  `SsrMode::OutOfOrder` across all three integrations today.
- `StaticRouteGenerator` has no `generate` method: static generation runs
  through `try_generate`, which returns its report or its failures, where
  `generate` of `leptos_actix` 0.8.8 and `leptos_axum` 0.8.9 returns `()`.
- Static page paths: a static route answers a path whose last segment is
  `index`, a path with a segment ending in `.html` before its last segment,
  and a path with an empty segment before its last segment with 404 without
  rendering, and `try_generate` returns such a resolved path among its
  failures without publishing it. `leptos_actix` 0.8.8 names the file of such
  a path without refusing it and stores the page of `/x/index` in
  `x/index.html`, the file of `/x/`.
- A static page is rendered for its path percent-encoded in one way, which
  the section Static routes and deployment of [README.md](README.md) gives,
  so spellings of a path whose segments decode to the same text name one page
  and one file, which is named by the decoded segments, and a static route
  answers a request that spells the path in another way with 404 without
  rendering. `leptos_actix` 0.8.8 renders a static page for the path as it was
  requested or resolved and names its file by that spelling.


### Optional static admission

`StaticRoutePolicy` adds opt-in logical file-byte and namespace-entry budgets
for cooperating processes using one non-overlapping Unix site root, plus shared
process-local render, regeneration-stream and waiter counters. Default operation
is unlimited. Storage admission counts the publication peak and never evicts
existing artifacts. A root control lock coordinates installation and publication;
its persisted policy must not be removed while writers run. Managed publication
can return 503 on capacity refusal. Cache hits remain readable.
`try_generate` exposes typed partial failures.
