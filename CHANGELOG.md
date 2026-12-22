# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Breaking

- Require `ntex` 4.13 and `ntex-files` 4.8, and Rust 1.97, the
  `rust-version` of both; an application depends on `ntex = "4"`. With 0.8.0,
  the crate required `ntex` 3, `ntex-files` 3 and Rust 1.88.
  Migration:
  - Over HTTP/1.1, send one valid `Host` line with each request, health
    checks included, percent-encode bytes outside ASCII in the path and the
    query, and send `Connection: upgrade` with `Upgrade: websocket` in
    WebSocket handshakes alone. The guides `src/guide/proxy_headers.rs` and
    `src/guide/static_routes.rs` say when ntex 4.13 answers `400`.
    Over HTTP/2, it resets a request whose `content-length` is empty or
    repeated with another value.
  - For slow clients over HTTP/1, raise
    `HttpServiceConfig::set_write_timeout`, 10 seconds by default
    (`Seconds::ZERO` turns it off); the guide `src/guide/connections.rs` says
    how much of a response a client has to take in that time.
    `IoConfig::set_write_backpressure` is now about 256 KiB, and
    `thread_pool_limit` 64 threads for each arbiter.
  - Type parameters `Err: ErrorRenderer` are now `St: State`, and the
    functions that build an ntex route or service also take `In`, the
    request state of the place that registers them; drop
    `::<_, DefaultError>`.
  - Replace `App::state(value)` with
    `App::with_config(WebAppConfig::new().set_value(value))`, with every
    value in one `WebAppConfig`.
  - In a server function, read such a value with `app_value::<T>()` of the
    request that `extract::<HttpRequest>()` returns, in place of
    `extract::<ntex::web::types::State<T>>()`.
  - `LeptosRoutes` gains the associated type `Routed`; on `App` it is
    `AppServices`.
  - `site_pkg_dir_service` returns
    `ScopeServices<St, In, In, Identity, Filter<St, In>>`, which has no
    `guard` and no `middleware`.
  - `App::service` and `App::configure` return `AppServices`, which has no
    `configure` and no `leptos_routes`: there, and in a scope, register the
    routes with `.service(leptos_routes_service(paths, app_fn))`.
  - `extract_with_err` is removed; `extract` takes `T: FromRequest<()>`, and
    `extract_with_state(&state)` takes `T: FromRequest<St>`.
  - Give a scope that holds the routes
    `.default_service(file_and_error_handler(shell))`: a scope without a
    `default_service` does not hand a request that it took and none of its
    services takes to the `default_service` of the `App`, as the rustdoc of
    `LeptosRoutes` says. With 0.8.0, `PUT /app/page` to a page of `GET`
    registered in the scope `/app` went to the `default_service` of the `App`.
- Read a form redirect of a server function against the origin that ntex 4
  gives, as the section "Form redirect" of the rustdoc of
  `get_server_fn_service` says. With 0.8.0, `Forwarded` and `X-Forwarded-*`
  were trusted, `Host` came before the authority of an absolute-form target,
  and a `Host` that is not a `host[:port]` was taken: a form post with
  `X-Forwarded-Proto: https` kept a redirect to its `https://` page, which
  now loses its `Location` by default.
  Migration: behind a reverse proxy, call `WebAppConfig::set_forwarded` on the
  `WebAppConfig` that carries the values of the adapter.
- Return `Pin<Box<dyn Future<Output = HttpResponse>>>`, which is not `Send`,
  from `handle_response_inner`: code that requires `Send` of the future, such
  as `tokio::spawn`, no longer compiles. With 0.8.0 the future had a `Send`
  type, and polling it on another thread panicked.
  The `send_wrapper` dependency is removed.
  Migration: await the future on the thread that calls `handle_response_inner`,
  and name its type as above where code names it.
- Require `T: 'static` of `extract`.
  Migration: extract a type that owns its data.
- Make the fields of `NtexRequest` and `NtexServerResponse` private, and keep
  their native values in the request scope, as the rustdoc of `NtexRequest`
  says: `try_take` returns a `RequestAccessError` on another thread or after
  the scope has closed, and `From` panics where `try_new` returns one.
  `generate_request_and_parts` returns a `Result`, and `RequestAccessError`
  gains `InUse`. With 0.8.0, taking or dropping these values on another thread
  panicked, and a request stayed readable after its scope closed.
  Migration: replace `value.0.take()` with `value.take()`, and handle the
  error of `generate_request_and_parts`.
- Make the field of `ResponseOptions` private, and commit the options once.
  `ResponseOptions::is_committed` tells whether the adapter took their parts,
  and `ResponseOptions::snapshot` returns a copy of the parts recorded so far,
  `None` once the options are committed. A write to committed options is not
  applied, and the first such write of each kind in a process is reported once;
  the section "Commit" of the rustdoc of `ResponseOptions` gives where the
  adapter commits the options and the kinds of writes. With 0.8.0, a write to
  the `ResponseOptions` of a server function after its response arrived was not
  reported.
  Migration: read the parts recorded through `ResponseOptions` with
  `options.snapshot()` in place of `options.0.read()`, and write them with
  `set_status`, `insert_header`, `append_header` and `overwrite` in place of
  `options.0.write()`.
- Give the shell of `file_and_error_handler` and of
  `file_and_error_handler_with_context`, and the context callback that runs
  for it, `ResponseOptions` without a status; the status of its answer is the
  same. With 0.8.0, these options held `404` before the callback and the shell
  ran.
  Migration: code that read that `404` from these options reads no status
  there; the answer is `404` unless the application sets a status other than
  `200`.
- Make `NtexExecutor` `#[non_exhaustive]`, so that code outside this crate
  can construct it neither as `NtexExecutor` nor as `NtexExecutor {}`. With
  0.8.0, code outside the crate could construct it and pass it to
  `any_spawner::Executor::init_custom_executor`.
  Migration: remove that call; `try_init_executor()` installs the executor of
  the adapter.
- Render a static page for the path that its file is named after. A static
  route parses the request path, and `StaticRouteGenerator::try_generate` each
  resolved path, once into the path that the page is rendered for and the file
  that the page is stored in, which is named by the percent-decoded segments
  of that path. The path is percent-encoded in one way, so spellings of a path
  whose segments decode to the same text name one page and one file, and a
  static route answers a request whose path is in another spelling with 404
  (see the next entry). 0.8.0 named the file by the decoded segments but
  rendered the path as it was spelled: a first request for `/%61bout` that a
  static route answered stored in `about.html` the page of the route that
  Leptos matched for `/%61bout` (with the routes `/about` and `/:slug` and
  `leptos_router` 0.8.17, the page of `/:slug`), and later requests for
  `/about` were served that page. The render of a resolved path
  that held a space panicked, and a resolved path that held `?` or `#` was
  rendered as the path before that character; such paths are now rendered in
  their percent-encoded form, and the page reads a parameter value that holds
  a space, `?` or `#` as it was resolved. A resolved path whose
  percent-encoded form is longer than 65535 bytes, the most that
  `ntex::url::Url::parse_target` accepts, is not rendered: `try_generate`
  returns it among its failures; the render of a resolved path longer than
  65534 bytes, the most that `http::Uri` accepts, panicked in 0.8.0. 0.8.0
  also left empty segments out of the name of the file: a request for
  `/files//a/x` that a static route answered stored the page rendered for that
  path in `files/a/x.html`. A static route now answers a path with an empty
  segment before its last segment with 404 without rendering, and
  `try_generate` returns such a resolved path among its failures without
  publishing it.
  Migration: resolve, and link to, paths without an empty segment before the
  last segment, for example `/files/a/x` in place of `/files//a/x`.
- Answer a request with 404 when a static route receives it and its path is
  not in the canonical spelling that static routes render the page of that
  path for, which the guide `src/guide/static_routes.rs` gives. A static
  route compares the request path with
  its canonical spelling before it reads a published page or starts a render,
  so a cache hit and a cache miss are answered alike: a request for
  `/%61bout`, whose canonical spelling is `/about`, is answered with 404, and
  so are requests for `/caf%c3%a9` and, over HTTP/2, for `/café` sent without
  percent-encoding, whose canonical spelling is `/caf%C3%A9`. In 0.8.0, a
  cache hit for `/%61bout` read the page published in `about.html`, and a
  cache miss for `/%61bout` went on to the render of `/%61bout` as it was
  spelled; the same held for `/caf%c3%a9` and `/café` with the page in
  `café.html` (see the previous entry).
  Migration: link to static pages in the canonical spelling of their paths,
  for example `/about` in place of `/%61bout` and `/caf%C3%A9` in place of
  `/caf%c3%a9`.
- Keep a static page out of the file of another static page and out of a
  directory at the name of the file of another page. A static route answers a
  path whose last segment is `index`, or a path with a segment ending in
  `.html` before its last segment, with 404 without rendering, and
  `StaticRouteGenerator::try_generate` returns such a resolved path among its
  failures without publishing it. 0.8.0 stored the page of `/index` in
  `index.html`, the file of `/`, and the page of `/x/index` in the file of
  `/x/`: a first request for `/index` that a static route answered stored in
  `index.html` the page of the route that Leptos matched for `/index` (with
  the routes `/`, `/about` and `/:slug` and `leptos_router` 0.8.17, the page
  of `/:slug`), and later requests for `/` were served that page. 0.8.0 stored
  the page of `/docs/guide.html/x` in the directory `docs/guide.html`: after a
  request for it, requests for `/docs/guide` were answered with 500, and after
  a request for `/docs/guide`, requests for `/docs/guide.html/x` were.
  `index` and `.html` are matched in any ASCII case and without the code
  points that HFS Plus ignores in names (U+200C to U+200F, U+202A to U+202E,
  U+206A to U+206F and U+FEFF), so `/Index`, `/ind%E2%80%8Cex` and
  `/docs/guide.HTML/x` are refused as well. On a file system that opens one
  file for names that differ only in case, in Unicode normalization or in
  code points that it ignores, other paths whose names differ only in that
  way, such as `/About` and `/about`, still share one file: once the page of
  one of them is published, requests for the other are served that page. Keep
  the site root of static pages on a file system that distinguishes case and
  Unicode normalization and ignores no code points in names.
  Migration: serve the page of a path whose last segment is `index` at the
  path that ends with `/` in its place, for example `/x/` in place of
  `/x/index`, which stores its page in `x/index.html`, and give a segment
  before the last one that ends with `.html` another name, for example
  `/docs/guide/x` in place of `/docs/guide.html/x`.
- Refuse a path whose decoded segments hold a control character in static
  routes, `file_and_error_handler` and `file_and_error_handler_with_context`,
  and a path below the package directory whose decoded segments hold one in
  `site_pkg_dir_service`. A static route answers such a request with 404
  without rendering, and `StaticRouteGenerator::try_generate` returns such a
  resolved path among its failures without publishing it. 0.8.0 refused only
  NUL among the control characters: a static route rendered a request path
  such as `/blog/a%1Bb` and published the page under a file name that held
  the character, and `try_generate` published a resolved path that held
  U+0085 and panicked on one that held U+001B.
  Migration: give the paths that a static route resolves, and the files that
  these handlers serve, names without control characters.
- Exempt `.well-known` from the refusal of hidden names only as a directory
  in the first segment of the path, where RFC 8615 defines well-known URIs.
  0.8.0 exempted a `.well-known` segment at any position: a static route
  rendered and published a page under `.well-known` below the first segment,
  `try_generate` published such a resolved path, `file_and_error_handler`
  served `/a/.well-known/x`, and `site_pkg_dir_service` served files from a
  `.well-known` directory inside its own directory.
  Migration: serve well-known resources from the directory `.well-known` at
  the top of the site root, and give other pages and files directories whose
  names do not begin with `.`.
- Refuse as hidden a name that begins with `.` once the code points that HFS
  Plus ignores in names (U+200C to U+200F, U+202A to U+202E, U+206A to U+206F
  and U+FEFF) are removed, in static routes, `file_and_error_handler`,
  `file_and_error_handler_with_context` and `site_pkg_dir_service`. A static
  route answers such a request with 404 without rendering, and
  `StaticRouteGenerator::try_generate` returns such a resolved path among its
  failures without publishing it. 0.8.0 hid a name only when it began with
  `.` as it was spelled, so `file_and_error_handler` opened a request for
  `/%E2%80%8C.env` as the file named U+200C followed by `.env`, and a
  case-insensitive HFS Plus volume, which compares names without these code
  points, opens `.env` for that name. Other names that hold these code points
  are accepted as they are.
  Migration: give the paths that a static route resolves, and the files that
  these handlers serve, names that do not begin with `.` once these code
  points are removed.
- With the `islands-router` feature, also enable `tachys/islands`, through a new
  optional dependency on `tachys`, required as `0.2.19`. With `tachys/islands`,
  `tachys` 0.2.19 wrote the key of each item of a keyed list, serialized as
  JSON, into the branch marker of the item, for example `<!--bo-item-1-->`, both
  in its streamed rendering (`to_html_async_with_buf`) and in its synchronous
  rendering (`to_html_with_buf`), which `leptos` 0.8.23 uses for the fallback of
  a pending `<Suspense>` in an out-of-order stream and for the fallback of an
  `<ErrorBoundary>`. In these fallbacks and with `tachys/islands`, `tachys`
  =0.2.18 wrote the marker without the key, `<!--bo-item-->`, and the key as
  text before the item, so `0.2.19` is required. 0.8.0 enabled only
  `leptos/islands-router`, and its streamed rendering wrote these markers with
  an empty key, `<!--bo-item--->`. `leptos_axum` 0.8.9 and `leptos_actix` 0.8.8
  enable `tachys/islands` under their `islands-router` feature. `<For>` of
  `leptos` 0.8.23 requires its key type to implement `SerializableKey`; with
  `tachys/islands`, `tachys` 0.2.19 implements it only for types that implement
  `serde::Serialize`, and without it for every type. `tachys` 0.2.19 wrote the
  key into the marker, an HTML comment, without escaping it, so a key whose JSON
  contains `-->` ends the comment, and the rest of the key is parsed as markup
  of the page. With this feature, key `<For>` items by values that hold no user
  input, such as numeric ids. Migration: implement `serde::Serialize` for the
  key type of each `<For>`, for example by deriving it; the note on `<For>` keys
  in [README.md](README.md) names what to do for a key type of another crate.
- Run a WebSocket server function before the `101` response. In the service of a
  server function, which the handlers of this crate and `get_server_fn_service`
  build, `NtexRequest::try_into_websocket` now checks the handshake without
  taking the connection, and the connection is taken and the `101` written after
  the function and its server-function middleware have returned. The handshake
  can now be answered over HTTP, for example for an error of the function, for a
  status set through `ResponseOptions`, for a server-function middleware that
  sets another status or answers with a response of its own, and for the `302`
  that the form redirect of `server_fn` gives a handshake with `Accept:
  text/html` when the service of the function keeps its `Location`; the rustdoc
  of `try_into_websocket` gives the rule. The `101` now carries the header
  fields that the application sets through `ResponseOptions` and on the response
  of the function, except the fields that the section "Header fields" of the
  rustdoc of `ResponseOptions` does not make application fields, such as
  `Upgrade`, `Sec-WebSocket-Accept`, `Content-Type` and `ETag`. Fields that an
  ntex middleware adds to the response of the handler are not part of the `101`.
  Since the connection is read only after the `101`, a function that waits for a
  message of its input stream before it returns its output stream now does not
  return; the rustdoc of `try_into_websocket` gives the response that decides
  whether the service switches the connection, and when the function is
  dropped because its client left before the `101`. The end of the stream of
  the client alone does not drop the function when the application polls the
  service of `get_server_fn_service` in a task of its own, and need not when the
  application keeps the payload of the request from that service. The service
  that is to switch the connection now hands its server-function middleware
  `Payload::None` with a request that meets the requirements of the handshake.
  Tasks spawned through
  `Server::spawn` of `NtexServerFnBackend` while the handlers of this crate
  dispatch a WebSocket server function are now also cancelled when the
  connection that `try_into_websocket` prepared for the handshake is released
  without switching protocols; the rustdoc of `NtexServerFnBackend` gives the
  rule. 0.8.0 took the connection and wrote the `101` in `try_into_websocket`,
  before the function ran and without the fields of the application. With 0.8.0,
  the client of a function that returned an error received the `101` and a Close
  frame without a status code, and so did the client of a function that
  suspended twice before it returned its output stream, in place of the messages
  of the function. Migration: return the output stream of a WebSocket server
  function without waiting for a message of its input stream, for example by
  building the output stream from the input stream. To refuse the handshake in
  the function, for example for a request that is not authenticated, set a
  status through `ResponseOptions` before the function returns.
- Refuse a WebSocket handshake for the draft versions 8 and 7 of the
  protocol, which the version check of 0.8.0 accepted besides version 13, the
  version that RFC 6455 defines. `NtexRequest::try_into_websocket` returns an
  error for a handshake whose one `Sec-WebSocket-Version` field holds `8` or
  `7` when the call checks the handshake. The adapter builds the
  `Unsupported version` refusal as a `400` whose `Sec-WebSocket-Version` field
  is `13`, in place of `13, 8, 7` in 0.8.0. The rustdoc of
  `handle_server_fns_with_context` gives when its handler answers a handshake
  with the refusal of the requirement that the handshake missed.
- Return a future that is not `Send` from
  `StaticRouteGenerator::try_generate`. The future holds the reactive scopes
  in which it calls the application, which belong to the thread that polls
  the future. In 0.8.0 the future was `Send`.
  Migration: await the future on the thread that created it instead of
  passing it where `Send` is required.
- Panic when a route of the adapter that runs the application is registered
  on a thread without a running ntex System and without an open
  `RequestScope`: a route of `render_app_*`, `file_and_error_handler*` or
  `handle_server_fns*`, or the routes of `LeptosRoutes` and
  `register_leptos_routes`. In 0.8.0 such a registration returned; the
  registration of a page, a static route or `file_and_error_handler*`
  reported the missing scope once. The rustdoc of `RequestScope` gives the
  rule. Migration: register the route inside an ntex System, or open a
  `RequestScope` on that thread before registering it.
- Stop passing a request to the path of a server function on to a route that
  the application registers with `App::route` after the routes of
  `LeptosRoutes::leptos_routes`, `LeptosRoutes::leptos_routes_with_context`
  or `register_leptos_routes`, for a method that no server function at that
  path takes, at that path or at the pattern that puts a parameter (`{name}`)
  or a tail match (`{tail}*`) in place of the last segment of that path. The
  route that these register for the path of a server function takes every
  method of its path; the rustdoc of `LeptosRoutes` gives which routes of the
  application a request to that path reaches. The route that 0.8.0 registered
  for a path and method of a server function took that method alone, so such
  a request reached the route of the application. Migration: register the
  route of the application before the routes of `leptos_routes*` or
  `register_leptos_routes`.
- Take a request of every method in the route of `file_and_error_handler`
  and `file_and_error_handler_with_context`, which in 0.8.0 took `GET` and
  `HEAD` alone. The section "Methods" of the
  rustdoc of `file_and_error_handler_with_context` gives how the route
  answers a request of another method, and the rustdoc of
  `LeptosServerFnConfig::payload_limit` what it does with the body of a
  request that nothing reads. Such a request no longer passes the
  route by. With the route of `file_and_error_handler*` registered at
  `/{tail}*`, a route that
  the application registers with `App::route` after it receives a request
  whose method is neither `GET` nor `HEAD` only as the section "Methods"
  of the rustdoc of
  `file_and_error_handler_with_context` says. Migration: register
  the route of the application before the route of
  `file_and_error_handler*`.
- Answer a `GET` or `HEAD` request in the route of `file_and_error_handler`
  and `file_and_error_handler_with_context` with `405 Method Not Allowed`
  and an `Allow` field as the section "Methods" of the rustdoc of
  `file_and_error_handler_with_context` gives. With a page that
  `LeptosRoutes::leptos_routes` registered at `/user/{id}` for `POST`
  alone, 0.8.0 answered a `GET` request for `/user/7` with the shell and
  `404 Not Found`.
- Take the body of the request in `handle_response_inner`, as its fourth
  argument, `payload: ntex::http::Payload`, before `stream_builder`. What
  the future that it returns does with that body, the rustdoc of
  `LeptosServerFnConfig::payload_limit` gives. In 0.8.0 the function took no
  body.
  Migration: take `ntex::web::types::Payload` in the handler that calls
  `handle_response_inner` and pass `payload.into_inner()`, as the example in
  the rustdoc of `handle_response_inner` does.
- Find no file to serve in `file_and_error_handler`,
  `file_and_error_handler_with_context` and `site_pkg_dir_service` at the
  paths that the guide `src/guide/static_routes.rs` names. In 0.8.0,
  `file_and_error_handler_with_context` answered a `GET` for `/go.html`, the
  file of the page `/go` published with the status `302`, with `200`.
- Write the path of the listing of a route of `generate_route_list*` as the
  rustdoc of `NtexRouteListing::path` gives, and register the route of such
  a listing, for a route that ends with a wildcard, also at the path that
  the rustdoc of `LeptosRoutes` gives. With 0.8.0,
  `ResourceDef::new` of ntex-router =1.1.0 panicked on the path of the
  listing of a route whose parameter or wildcard name held `-` or `.`, began
  with a digit or was empty, which `LeptosRoutes` registered; the listings
  of the route `/files/*rest` did not serve `/files`; and the listing of the
  route `/a*` served `/a*x`.
  Migration: name an excluded route as `NtexRouteListing::path` returns it,
  `/p/{post_id}` for the route `/p/:post-id`; for a route of the application
  at that second path of a listing to receive the requests whose method
  that listing lists, register it before `leptos_routes*` or exclude that
  path.
- Register the route of a server function at the path of the function, and
  the scope of `site_pkg_dir_service` at `site_pkg_dir`, as text, as the
  rustdoc of `LeptosRoutes` and of `site_pkg_dir_service` gives. In 0.8.0,
  the function of `endpoint = "files*"` also answered `/api/filesX` and
  `/api/files/a/b`, `{x}` in an `endpoint` or in `site_pkg_dir` took any
  segment, and a `{` without its `}` there panicked the registration.
  Migration: pass as an argument of the function a value that its
  `endpoint` took as a parameter.
- Write the path of a server function, `site_pkg_dir` and the text of a
  static segment of a route into their patterns percent-decoded, as the
  rustdoc of `NtexRouteListing::path` gives; server functions that are not
  excluded and whose paths have one pattern, `/api/a%41` and `/api/aA`,
  share the route of the path first in byte order, and the function of
  `endpoint = "a%%41"` answers `/api/a%%41` and `/api/a%25A`. The route of
  `/api/m%25FE` does not take `/api/m%FE`, whose last segment is not UTF-8
  once percent-decoded and which ntex-router reads as `m%FE`; a route that
  ends with a wildcard and the scope of `site_pkg_dir` do not take a request
  with such a segment anywhere in its path. In 0.8.0, the
  function of `endpoint = "a%20b"` answered `/api/a%2520b` and not
  `/api/a%20b`.
  Migration: name an excluded route of the app as `NtexRouteListing::path`
  returns it, `/a b` for the route `/a%20b`; an exclusion still names a
  server function by its path, `/api/a%20b`.
- List a static route that has no listing among the failures of
  `StaticRouteGenerator::try_generate`, with the new variant
  `StaticPolicyError::UnlistedRoute`, as the rustdoc of `try_generate` gives.
  In 0.8.0, `try_generate` called the `prerender_params` of such a route and
  rendered the paths that they resolved to.
- Return static work that has no request scope, or that the close of its
  request scope stops, as `StaticPolicyError::Request`, an incomplete
  blocking step as `StaticPolicyError::Blocking`, and a resolved path that
  cannot name the file of a static page as `StaticPolicyError::InvalidPath`.
  `StaticPolicyError` no longer converts from `String` or `&str`, and its
  `Storage` and `StaticStorageError::Io` return the `source()` of the
  wrapped error. 0.8.0 returned the step and the path as `Render`, and the
  wrapped error from `source()`.
  Migration: match the new variants, write `StaticPolicyError::Render(text)`
  for `text.into()`, and match `StaticStorageError::Io` for the `io::Error`.
- Replace `StaticRouteGenerator::with_static_policy` with
  `StaticRoutePolicy::configure_generator`, which borrows the generator and
  the policy. In 0.8.0, `with_static_policy` took both by value, and a caller
  whose binding failed no longer had the generator.
  Migration: write `policy.configure_generator(&generator)?;` in place of
  `let generator = generator.with_static_policy(policy)?;`.
- Write the path of the listing of a route with a name in each parameter
  that no parameter before it in the path has, as the rustdoc of
  `NtexRouteListing::path` gives: the listing of the route `/:id/:id` is
  `/{id}/{id_}`. In 0.8.0, it was `/{id}/{id}`.
  Migration: name an excluded route as `NtexRouteListing::path` returns it.
- Let the work of a handler that waits before its answer go on to that
  answer when the client ends or resets the connection of its request over
  HTTP/1, unless that cuts a request body that the route reads, in the routes
  that the functions of this crate build and in the future of
  `handle_response_inner`, for a request whose head does not have the
  upgrade flag that `RequestHead::upgrade` reads, as the rustdoc of
  `NtexExecutor` says. In 0.8.0, on ntex 3, the HTTP/1 service dropped that
  work once it found the connection closed while no body of the request was
  left to it.
  Migration: bound in the application the work that must not outlive its
  client, such as with a timeout around the wait for a resource; the code
  after an `.await` of a handler now runs for a client that left.
- Let ntex IO buffer more of a server-function WebSocket connection before
  pressing back: with ntex-io 4.10.5 defaults, writes press back at the
  capacity of a 256 KiB page and reads of a 32 KiB page.
  An exchange that ends at the Close frame of a client now answers it also
  when the client ended its stream right after it. With 0.8.0, on ntex-io
  =3.13.1, both watermarks were 16360 bytes, and that client received no
  Close frame.
- Answer with `413`, in the service that `get_server_fn_service` returns,
  before the middleware of the function is evaluated, a request whose
  `Content-Length` the routes of server functions refuse, as the rustdoc of
  `LeptosServerFnConfig::payload_limit` gives. In 0.8.0, the service handed
  such a request to the middleware and to the function.
- Refuse with `StaticStorageError::PolicyNotInstalled` a publication under a
  policy that finds `.leptos-static-policy.lock` empty, or absent from a site
  root whose directory has not been removed.
  Migration: match `PolicyNotInstalled` where code matched `PolicyMismatch`
  for such a root.

### Security

- Render no page in the routes that render a page for each request for a
  request whose path is not in its canonical spelling or has a segment that
  decodes to `.` or `..`. The guide `src/guide/static_routes.rs` names
  these routes, gives the
  canonical spelling, and gives their answer to such a request. 0.8.0 handed
  the Leptos router of these routes the path as the request spelled it.
  `leptos_router` 0.8.17 reads that URL with `url` 2.5.9, which removes a `.`
  segment and a `..` segment with the segment before it, with
  their dots spelled `.`, `%2e` or `%2E`, and reads `\` as `/`: for a request
  for `/<prefix>/../admin`, `/<prefix>/%2e%2E/admin`, `/<prefix>/.%2e/admin`
  or `/<prefix>/..\admin` to one of these routes mounted at
  `/<prefix>/{tail}*`, with a `<prefix>` of ASCII letters, `-` and `_`, the
  Leptos router read the path `/admin`.
  `leptos_router` 0.8.17 matches the Leptos routes against the path as it
  reads it: with the Leptos routes `/:prefix/about` and `/:prefix/:slug`, a
  request for `/<prefix>/%61bout`, whose canonical spelling is
  `/<prefix>/about`, rendered `/:prefix/:slug`.
  The canonical spelling writes `^` as `%5E`, as `url` 2.5.9 does in a path;
  2.5.8 leaves `^` as it is, and both leave `%5E`, so the Leptos router reads
  the canonical spelling alike under either.
- Refuse the path value `/<TAB>/other.test/form` in the same-origin check of
  the form redirect of a server function, which accepted it in 0.8.0: against
  an `http` base, the `url` crate, a parser of the WHATWG URL Standard,
  resolves that reference to another origin. The section "Form redirect" of
  the rustdoc of `get_server_fn_service` gives what the service of a server
  function does with a `Location` that this check refuses.

### Added

- Add the module `guide` with seven pages of the API docs that are the
  reference for an operator: `guide::static_routes` on static routes and
  deployment, `guide::compress` on the `Compress` middleware of ntex,
  `guide::connections` on streaming and connection lifetime, `guide::runtime`
  on the runtime and the request context, `guide::range_requests` on a `Range`
  with `If-Range`, `guide::proxy_headers` on proxy headers, and
  `guide::dependencies` on the dependencies whose items the public API holds.
  The README keeps what a first deployment needs and links to the pages. 0.8.0
  had no `guide` module.
- Add `PanicResponse`. An application registers it with `App::with_config` to set
  the response to a request whose application code panicked before the
  adapter returned the response of that request; without it, that response
  stays `500 Internal Server Error` with an empty body. The documentation of
  `PanicResponse` gives when the adapter calls it, what a panic in it does
  and what the adapter does with a response of it whose status is
  informational (`1xx`). `PanicResponse::is_answer` tells that response
  apart, for a handler that runs the service of `get_server_fn_service` and
  applies `ResponseOptions` to its response.
- Add `REQUEST_RUNTIME`, the constant
  `RequestRuntime::new(ntex::rt::DefaultRuntime)`. The `rt` argument of
  `#[ntex::main]` takes a path, so
  `#[ntex::main(rt = leptos_ntex_unofficial::REQUEST_RUNTIME)]` builds the
  System of `main` on that runner.
- Add `leptos_routes_service` and `leptos_routes_service_with_context`, which
  return the routes of `LeptosRoutes` as one service, and
  `extract_with_state`, which runs an extractor with an application state
  that the application passes.

### Fixed

- Return the error that the error type of the function builds from
  `ServerFnErrorErr::Response` from the `TryRes` constructors of
  `NtexServerResponse` for a media type that is not a header value, so that
  server_fn answers the call as a failed one.
- Look the path up once more when a read of `file_and_error_handler`,
  `file_and_error_handler_with_context` or `site_pkg_dir_service` cannot
  open the file that its lookup found, or a read of a stored page cannot
  open its HTML or its metadata record, or, on Unix targets, does not open
  the metadata record, or a read of a stored page the publication lock, in
  the directory of the file after that directory was removed, and answer by
  that second lookup;
  the guide `src/guide/static_routes.rs` gives the rule.
- Return an error from the futures and the stream that `Req` builds from an
  `NtexRequest`, and from the future of `extract`, when polled on another
  thread or after the request scope closed, and let them drop on any thread,
  as their rustdoc says. In 0.8.0, a poll on another thread panicked, except
  the first poll of an `extract` future. The rustdoc of
  `get_server_fn_service` says when its service gives an unavailable response
  instead.
- Name no ntex runtime in the rustdoc of `NtexExecutor`. In 0.8.0, it
  named compio, on which no test of the adapter runs.
- Name in the rustdoc of `try_init_executor` each function of the adapter
  that makes the installation attempt of the process, with the moment of the
  attempt, say which tasks `any_spawner` hands to the executor of an earlier
  installation of its `init_custom_executor` or `init_local_custom_executor`,
  and refer for access to a `Request` on another thread to the rustdoc of
  `Request`; the rustdoc of `NtexExecutor` refers to it. In 0.8.0, the
  rustdoc of `try_init_executor` named the rendering helpers and the
  server-function handlers at their first run, said that async work uses the
  executor that won the installation of the process, and said that such
  access panics.
- Name in the rustdoc of `Request::with` the errors that it returns and when,
  and in the rustdoc of `Request::try_new` its error; the rustdoc of
  `try_into_inner` refers to `with`, and that of `into_inner` to
  `try_into_inner`. In 0.8.0, none of these rustdocs had an errors section.
- State in the rustdoc of `RequestScope` that `RequestRuntime` collects the
  entries whose final handle was dropped on another thread for its own scope
  alone, and that such entries of a scope opened by hand, on a thread of
  `RequestRuntime` too, stay until `RequestScope::collect` or the drop of
  that scope. In 0.8.0, the sentence on `RequestRuntime` followed the one on
  a scope opened by hand and read as a statement about its entries.
- State in the rustdoc of `generate_route_list_with_exclusions` that a string
  of `excluded_routes` names a listing by its `NtexRouteListing::path`, and
  which listing the list has for each string; the rustdoc of
  `generate_route_list_with_exclusions_and_ssg` refers to it, and that of
  `generate_route_list_with_exclusions_and_ssg_and_context` to
  `generate_route_list_with_exclusions_and_ssg`. In 0.8.0, none of the three
  said how an exclusion is written, and that of
  `generate_route_list_with_exclusions_and_ssg` named the private field
  `exclude`.
- State in the rustdoc of `redirect` the condition of each write that it
  makes to `ResponseOptions`, `Vary` among them, and that the adapter
  provides it as the server redirect of each page that it renders. In
  0.8.0, that rustdoc described the `Accept` rule for a server function and
  did not name the server redirect of a page.
- Serve `path!("post")` nested in `path!("/blog/")` at `/blog/post`, the
  path that the Leptos router matches, and publish its page from
  `try_generate` in `blog/post.html`; the rustdoc of `NtexRouteListing::path`
  gives when a static segment `/` is left out of a listing. In 0.8.0, the
  listing of that route was `/blog//post`.
- Report, as one error that names the method and the path, a server function
  that replaces another at a path and method: two `#[server]` declarations,
  or two types passed to `register_explicit`. The function registered last
  still serves them; the rustdoc of `register_explicit` says which
  replacements are not reported. In 0.8.0, the later function replaced the
  earlier one without a report.
- Write the first wildcard of a route as the tail match of the path of its
  listing, and give no listing to a route whose path has a required
  parameter, or a static segment with a text, after a wildcard, as the
  rustdoc of `generate_route_list` gives. In 0.8.0, the listing of the route
  `(files, *rest, edit)` was `/files/{rest}*/edit` and served
  `/files/a*/edit`, and that of the route `(files, *a, *b)` was
  `/files/{a}*/{b}*`.
- Give no listing to a route with a static segment whose text is not in the
  canonical spelling of a path or is not UTF-8 once percent-decoded, and
  report it with a warning, as the rustdoc of `generate_route_list` gives.
  In 0.8.0, the route `a%41b` had a listing, and no request reached its
  page. The route `a^b` had a listing as well, and a request for `/a^b`
  reached its page while the application resolved `url` to 2.5.8.
  Migration: write the text of such a segment as `a%5Eb` and link to
  `/a%5Eb`.
- Copy into a buffer of its length each chunk of the body that the stream
  returned by `try_into_stream` of `NtexRequest` yields. In 0.8.0, an item of
  that stream could share the allocation of a larger `ntex::util::BytesMut`
  that its chunk was cut from.
- Register a request with `Request::try_new` also in a request scope that has
  already registered `usize::MAX` requests. In 0.8.0, that registration
  panicked.
- Open a request scope also in a process that has already opened
  `usize::MAX - 1` request scopes. In 0.8.0, that opening panicked.
- Give the `/` listing that `generate_route_list*` returns for an app without
  routes, and the listing of each path that it excludes, the runtime of the
  generator of the same call. In 0.8.0, these listings had a runtime other than
  that of the generator, so a storage policy bound through one of them did not
  govern the generator, and one bound through the generator did not govern
  them. The guide `src/guide/static_routes.rs` says how a policy is bound.
- With the `tracing` feature, run the future that answers a request to a
  route of the adapter, and the future that `handle_response_inner` returns,
  inside a span named `request`, of level `TRACE`, with the target
  `leptos_ntex_unofficial::diag` and the fields `method` and `path`. The
  calls that the adapter makes to the subscriber for that span run in a panic
  guard. In 0.8.0, no span of the adapter covered the future that answers a
  request: the seven `render_app_*` builders, `handle_server_fns` and
  `handle_server_fns_with_context` opened a span of level `TRACE` named after
  the function, with the target `leptos_ntex_unofficial::render` or
  `leptos_ntex_unofficial::server_fn::handlers`, each time they were called
  to build a route.
- Remove the compile errors of 0.8.0 on non-Unix targets. 0.8.0 called two
  Unix-only storage methods from portable code, so the crate did not compile
  for Windows. Outside Linux the crate is not supported, as README, "Static
  routes and deployment", says.
- Render the page when the registry of lazy routes to prefetch or the split
  manifest cannot be read because its lock is held by a writer or was
  poisoned by a panicking writer. 0.8.0 read both with `read_value`, which
  panicked during the render; they are now read with `try_read_value`, as in
  `ExtendResponse::from_app` of `leptos_integration_utils` =0.8.9.
- Write `crossorigin="anonymous"` on the prefetch links that a page registers
  for its lazy routes: the `preload` link of each module and the
  `modulepreload` link of the script that the split manifest names. 0.8.0
  wrote the nonce of the page from `use_nonce()` into that attribute.
- Write the nonce of the page, as `use_nonce()` returns it, into the `nonce`
  attribute of the `modulepreload` link that a page registers for its lazy
  routes, so that a Content Security Policy whose `script-src` allows scripts
  by nonce allows the preload. In a build with `--cfg erase_components`,
  `leptos_meta` 0.8.7 drops the attribute. 0.8.0 wrote no `nonce` attribute.
- Keep a failed write to stderr and, when panics unwind, a panicking `tracing`
  subscriber from turning the report about a missing request scope or the
  warning about a foreign executor into a panic. 0.8.0 emitted each inside a
  `std::sync::Once`, and the handler registration, request, static render or
  route listing that made the report panicked when the report met a failed
  write to stderr (the report about the scope only without the `tracing`
  feature, the warning with or without it) or a `tracing` subscriber that
  panicked.
  `Once::call_once` panics on every call after its closure has panicked, so
  every later attempt panicked as well. Both are now emitted under a panic
  guard, and a failed write to stderr is ignored.
- Keep a panic of an `on_cleanup` hook registered on the reactive Owner of a
  page whose reactive scope the documentation of `NtexExecutor` lists inside
  the cleanup of that Owner, and keep it from aborting the process when the
  hook panics while another panic unwinds. 0.8.0 cleaned up that Owner without
  catching a panic, so when the page's `app_fn` panicked as well, the hook's
  panic left a destructor during that unwind and the process aborted. The
  hook's panic is now reported once and does not leave the cleanup, and the
  response keeps its status: `200` for a page that rendered, and the status of
  the response to a panic of application code for a page whose `app_fn`
  panicked (see the entry about panics of application code under Changed). A
  panic in the destructor of the rest of the stream of a page whose response
  is dropped before the end of its body does not leave the drop of the
  response either, also while another panic unwinds.
- Do not render a page with the callbacks of a cache miss that was cancelled
  before a render began for it, when no other caller of the page's generation
  waits. When such a miss joined the generation of a page with a regeneration
  subscription, 0.8.0 rendered and published the page with the miss's app
  function and `additional_context` and kept them for the page's later
  regeneration events; the generation now keeps the callbacks it had.
- Under `StaticWorkLimits::with_renders`, render a cache miss of a page
  without regeneration with its own callbacks when it arrives while the
  generation destroys a render that every caller left. 0.8.0 refused such a
  miss with `StaticPolicyError::WorkCapacity` for the render slot that the
  destroyed render still held.
- Refuse with `StaticPolicyError::WorkCapacity` a cache miss that arrives
  while the regeneration of its page waits for a render slot under
  `StaticWorkLimits::with_renders`, when its `site_root` resolves to the
  root of the policy of that regeneration or to a root for which no policy
  is bound. 0.8.0 panicked for a cache miss that arrived while that
  regeneration waited and whose `site_root` could not be canonicalized,
  such as one spelled through a directory that does not exist, while it
  held the lock of that generation; the next use of the lock panicked as
  well, and the process aborted.
- Destroy the app function and `additional_context` that a static generation
  stops using after the generation releases its lock. 0.8.0 destroyed the
  callbacks it replaced for a new render while it held that lock.
- Return the `StaticWorkLimits::with_waiters` unit of a cache miss or a page
  of `try_generate` when its static generation hands it the result. In 0.8.0
  the unit stayed taken while the future of the request, or of
  `try_generate`, was neither polled after the result arrived nor dropped.
- Count a cache miss or a page of `try_generate` that joins a static
  generation against `StaticWorkLimits::with_waiters` of the policy that
  governs the generation. 0.8.0 counted such a caller against the policy of
  its own `site_root`, so a caller whose `site_root` could not be
  canonicalized, such as one spelled through a directory that does not
  exist, joined a generation under a policy without taking a waiting unit
  of that policy. The same rule changes the count in the other direction: a
  caller whose own `site_root` has a policy and that joins a generation
  started without a policy is no longer counted; 0.8.0 counted it against
  the policy of its own `site_root`.
- End a static generation when the ntex runtime of the thread that started
  it stops, or when the request scope that owns it closes while that runtime
  runs: the outermost open `RequestScope` of that thread, which on a worker
  is the scope that the adapter or `RequestRuntime` opens. Closing a
  nested scope does not end it. When the generation ends, a cache miss
  that waits for the generation on another worker is answered with `500`,
  the render slot and the waiting and regeneration-stream units of the
  generation return to its policy, no more of its render runs, and the next
  cache miss of the page starts a new generation. With ntex's default Neon
  backend, 0.8.0 kept a generation open after the worker that ran it stopped
  or panicked, and a later cache miss of the page joined that generation and
  waited without an answer. A cache miss or a page of `try_generate` on a
  thread without a request scope no longer starts a generation: when it
  finds no open generation of its page, it is refused for the missing scope
  before it takes any capacity that the `StaticWorkLimits` of its policy
  bound, whatever of that capacity is left, so a cache miss is answered
  with `500` and a page of `try_generate` fails with
  `StaticPolicyError::Request`. 0.8.0 refused such a caller with
  `StaticPolicyError::WorkCapacity`, and a cache miss with `503`, when its
  policy had no waiting unit left for it, when its route declared
  regeneration and fewer stream units were left than its regeneration
  streams, or when no render slot was free for the first render of its
  generation.
- Register the `Request` that a static render provides to the application in
  the request scope that owns its generation, so that closing a nested
  `RequestScope` while the page renders does not close that request. 0.8.0
  registered it in the most recently opened request scope that was open on
  the thread when the render began; when that scope closed before the render
  read the request, `Request::with` returned `RequestAccessError::Closed`.
- Drop what a static generation holds of the application when it ends, as
  the entry above says: its rendering callbacks, the app function and
  `additional_context`, its regeneration streams, and the reactive scopes of
  its renders, whose `on_cleanup` callbacks run then. A scope that the
  adapter opens leaves them instead where the rustdoc of `RequestScope` says
  that it leaves what its static generations hold. With ntex's default
  Neon backend on ntex-rt =3.17.2, 0.8.0 kept them, with the task of the
  generation, after the worker that ran the generation stopped or panicked
  while that task waited: that runtime does not destroy a waiting task when
  it stops.
- Keep the regeneration subscription of a page of `try_generate` under a
  `StaticRoutePolicy` when the first publication of its static generation
  fails while an earlier process left the page on disk and the generation
  reads it there, so that the next event of its regeneration stream
  publishes the page again. Under a policy, a failed first publication of a
  page that is not on disk still installs no subscription. 0.8.0 installed
  none in both cases, so the regeneration events of a page already on disk
  did not refresh the page that cache hits kept serving.
- Remove the temporary file that a static publisher left when its process
  ended during a publication, in a later publication of the same page. A
  temporary file is now named `.leptos-<digest>.tmp`, where the digest is the
  SHA-256 of the path of the file that it replaces relative to the directory
  of the page, and is created and removed while its
  publisher holds the scratch bucket lock of the page, so a regular file under
  that name while the lock is held was left by a publisher that ended before
  removing it, and is removed. An entry of another type under that name is
  left in place, and the publication fails with an error that names it:
  `cannot stage <file>: the staging entry .leptos-<digest>.tmp beside <page
  file> is not a regular file`. 0.8.0 named a temporary file
  `.leptos-<digest>.tmp.<process id>.<number>` and removed only the temporary
  files that its own process created, so a killed publisher left its
  temporary file on disk, where it counted against the `StaticStorageLimits`
  of a policy, and a publication of a later process with the same process
  identifier failed when it chose the name of that file. Files named in that
  form are not removed. Under a `StaticRoutePolicy`, a publication removes the
  temporary files of its page before the policy checks the publication
  against its storage limits, so they do not count toward that publication,
  and they are removed even when the limits then refuse it. When such a file
  cannot be removed, the publication fails with an error that names the file:
  `cannot remove .leptos-<digest>.tmp beside <page file>, a temporary file
  that an earlier publication of the page left: <error>`, and publications
  of the page fail while the file stays.
- Count, in the inventory of the site root that a `StaticRoutePolicy` checks
  its storage limits against, the metadata record that the first publication
  of a page in the site root writes through a metadata directory
  `.leptos-static-metadata` that is a symlink to an empty directory beside
  it. 0.8.0 kept, after such a publication, an inventory without that record.
- Go on with the inventory of the site root that a `StaticRoutePolicy` checks
  its storage limits against past a regular file, symlink, FIFO or directory
  that is removed after the listing of its directory named it and before the
  scan looks up its status, and past a directory that is removed, or an empty
  directory that is replaced by a regular file, before the scan opens it. The
  scan ended there with `NotFound` or `NotADirectory`.
- Upgrade a server-function WebSocket when
  `LeptosServerFnConfig::ws_channel_buffer` is larger than the largest buffer
  that a `futures` channel accepts, `(usize::MAX >> 2) - 1`: such a value is
  now taken as that largest buffer. 0.8.0 passed the value to
  `futures::channel::mpsc::channel` as it was, which panics for a buffer of
  `usize::MAX >> 2` or more in futures-channel 0.3.34, and the upgrade
  panicked after it had taken the connection from ntex.
- Deliver to the input of a server-function WebSocket the messages that the
  client sent right before its stream ended, and the error for an invalid
  frame among them, while the input has room for them. 0.8.0 ended the
  connection as soon as ntex reported the disconnect, before it decoded the
  frames that the transport had already read, so they were lost.
- Keep a server-function WebSocket connection open when a read of it reports
  a timeout that was flagged on its transport; the connection arms no timer
  on its transport. 0.8.0 ended the connection on such a report.
- Deliver a message that arrives in fragments to the input of a
  server-function WebSocket in a buffer of its own length. 0.8.0 delivered
  it in the buffer that had collected its fragments, at the capacity to
  which that buffer had grown.
- Answer, while the transport has not stopped, a Ping or a Close that the
  client of a server-function WebSocket sends right after
  `ws_channel_buffer` + 1 messages that are its first frames on the
  connection, while the function retains its receiver without reading it and
  keeps its output open without giving it a message. 0.8.0 read no frame
  while the input channel was full.
- Answer, while the transport has not stopped, a Ping or a Close that is the
  only frame that the client of a server-function WebSocket has sent on the
  connection, and that the connection takes in full from the transport while
  the transport presses back on the writes of a server function that retains
  its receiver without reading it and keeps its output open and ready,
  before the connection encodes another output message after taking that
  frame. In 0.8.0 a pass that read a frame of the client had first encoded
  the output message that the function had ready, if the transport took
  writes at the start of the pass, and a pass read a frame only if the
  transport still took writes after that. The rustdoc of
  `NtexRequest::try_into_websocket` gives the order in which a connection
  reads and writes.
- Close the transport of a server-function WebSocket connection whose
  exchange ends at a Close frame of the client without reading the client
  after the exchange. Close the transport of one whose exchange ends at the
  end of its outgoing stream once the connection decodes a Close frame of
  the client after its own Close frame. In both cases 0.8.0 read and
  discarded the bytes of the client after its own Close frame until the
  stream of the client ended, a read failed or reported a flagged timeout,
  or one second passed, and closed the transport then. After the Close
  frame of a connection whose exchange ends at the end of its outgoing
  stream or at a frame of the client that the connection refuses, a read
  that reports a timeout flagged on the transport no longer ends the wait
  of the connection for the client; in 0.8.0 it did. The rustdoc of
  `NtexRequest::try_into_websocket` defines where an exchange ends and
  gives the rule.
- Discard what the client of a server-function WebSocket connection sends
  after the Close frame of the connection, until the end that the rustdoc
  of `NtexRequest::try_into_websocket` gives, also while the transport
  presses back on writes. Before this change the connection stopped reading such a client
  until the client took the output of the server.
- Give close code `1009` to the refusal, by the reading step of the
  exchange of a server-function WebSocket connection, of the frame after the
  first fragment of a fragmented message when that frame is a complete text
  or binary frame or the first fragment of another message, is larger
  than the larger of `LeptosServerFnConfig::payload_limit` and 125 bytes,
  and the check that refuses it is the check of its size. 0.8.0 closed the
  connection with `1002` in these cases: it refused a text or binary frame inside a fragmented message from the header of the frame,
  before any check of its size. The refusal, by that reading step, of such a
  frame that is larger than `payload_limit` and at most 125 bytes long still
  has close code `1002`. The rustdoc of
  `NtexRequest::try_into_websocket` states what a connection sends after a
  refused frame.
- Close a server-function WebSocket connection whose exchange ends at a
  failure of the function with close code `1011` and no reason. The rustdoc
  of `NtexRequest::try_into_websocket` now defines that end through a panic
  in the reactive scope of the dispatch of the handlers of this crate that
  prepared the connection, and states what a connection sends
  after each end of its exchange. `server_fn` 0.8.13 forwards the outgoing
  stream of a WebSocket server function in a task of `Server::spawn`. A
  connection whose exchange ends at the end of the outgoing stream sends a
  Close frame without a code, so its client can tell the two ends apart.
- Answer a Close frame with the code `1010` from the client of a
  server-function WebSocket connection with a Close frame with the code
  `1000` and no reason, as RFC 6455 leaves `1010` to clients. 0.8.0
  answered with `1010` and the reason of the client.
- Refuse the WebSocket upgrade of a request whose connection this crate has
  taken for a WebSocket upgrade, and a second upgrade in one dispatch of the
  handlers of this crate. `NtexRequest::try_into_websocket` now returns the
  error of a handshake whose connection is not available when it is called for
  a request, or a clone of it, whose connection this crate has taken for a
  WebSocket upgrade. It returns that error as well when it is called after an
  upgrade was prepared in the same dispatch of the handlers of this crate, as
  by a server-function middleware that runs the function a second time; the
  rustdoc of `handle_server_fns_with_context` gives how its handler answers the
  handshake then. 0.8.0 took the connection of the request again, and with
  `ntex` =3.12.3 and `ntex-io` =3.13.1, taking it a second time panicked inside
  `ntex-io`.
- Install the executor of the adapter on `any_spawner` in
  `StaticRouteGenerator::try_generate` and in `get_server_fn_service`, as the
  `generate_route_list` functions install it. 0.8.0 installed it in neither:
  when no function of the adapter that installs it had run before them, the
  application code that `try_generate` of a generator built with
  `StaticRouteGenerator::new`, or the service that `get_server_fn_service`
  returned, ran found no executor of the adapter installed, and an executor
  that the application installed afterwards with
  `any_spawner::Executor::init_custom_executor` was accepted. When another
  executor was installed first, `try_generate` and `get_server_fn_service`
  now also write the warning about an executor installed outside the
  adapter, at most once per process.
- Answer a request to `file_and_error_handler`, to
  `file_and_error_handler_with_context` or to a static route that
  `leptos_routes_service*`, `LeptosRoutes` or `register_leptos_routes`
  registered with an empty `500` when the `WebAppConfig` of the application
  holds no `LeptosOptions`, and write an error
  about the missing options to stderr once per process. For a request that
  its route took, 0.8.0 took the
  options with the `State` extractor of ntex, so the error renderer of the
  application answered: with `DefaultError` of `ntex` =3.12.3, `500` with the
  body `App state is not configured, to configure use App::state()`, and the
  adapter reported nothing; `file_and_error_handler`,
  `file_and_error_handler_with_context`, `register_leptos_routes` and
  `LeptosRoutes` required `Err::Container: From<StateExtractorError>`. The
  route of `file_and_error_handler*` took `GET` and `HEAD` alone in 0.8.0, as
  the entry on its methods under Breaking says.
- Correct the dependency requirements of 0.8.0. With the source of the
  `v0.8.0` tag, `cargo check` of the application in `ci/consumer`, run
  without `--locked` from the `Cargo.lock` of the `v0.7.1` tag, failed on
  macOS with Rust 1.92.0-beta.4: Cargo kept `ntex` =3.9.6 and updated
  `ntex-bytes` to 1.10.0, and `ntex` =3.9.6 did not compile (no method named
  `writer` found for `BytesMut`). The requirements of this release are listed
  under Breaking and Changed. With them, the same application, built without
  `--locked` with Rust 1.100.0 on Linux from the `Cargo.lock` of the `v0.8.0`
  tag and from that of the `v0.7.1` tag, answered a page, a server function and
  a statically generated page with status 200 and the expected body. The
  application depended on `leptos`, `leptos_meta`, `leptos_router`, `ntex`,
  `server_fn`, `serde` and, by path, on this crate.
- Correct the 0.8.0 release notes, which left out or only partly described
  these changes from 0.7.1:
  - `Request::into_inner` panics when it is called after the request scope of
    its `Request` has closed. `Request::try_into_inner`, added in 0.8.0,
    returns `RequestAccessError` instead.
  - `redirect()` emits a warning and leaves the response unchanged when the
    current request cannot be read because its scope has closed or the call
    runs on another thread. `extract` and `extract_with_err` return
    `ServerFnErrorErr::ServerError` in the same cases. In 0.7.1 all three
    panicked when they ran on another thread with the request in their
    reactive context.
  - When 0.8.0 merges a header set through `ResponseOptions` into a response,
    it replaces any value already on the response for `Content-Digest`,
    `Digest`, `Repr-Digest`, `Content-Language`, `Content-Location`,
    `Sec-WebSocket-Version`, `Retry-After`, `Age`, `Date`, `Server`,
    `Strict-Transport-Security`, `X-Frame-Options`, `X-Content-Type-Options`
    and `Referrer-Policy`; when 0.7.1 merged one of these fields, it added
    the application's values beside the existing ones. When 0.8.0 merges
    several values the application set for one of these fields, it keeps
    only the last of them, except for `Content-Language`, where it keeps them
    all; when 0.7.1 merged them, it kept them all. The notes named three of
    these fields as examples of fields merged by replacement.
  - A static page served from its published file no longer carries
    `Content-Digest` or `Digest` set through `ResponseOptions`. 0.7.1 added
    both to the page when the serving process held, in memory, the headers
    it had captured while rendering that page.
  - Static generation needs the request scope that the Breaking entry of 0.8.0
    requires for request contexts, in a separate pre-build process as well.
    Without one, `StaticRouteGenerator::generate` publishes nothing, and
    `StaticRouteGenerator::try_generate`, added in 0.8.0, publishes nothing
    and returns an error that lists every path.
  - 0.8.0 added the dependencies `base64`, `cap-std`, `fs4`, `sha2` and, on
    Unix targets, `rustix`, and made `serde_json`, until then a development
    dependency, a dependency of the library. The notes listed the added
    `ntex-rt` dependency but not these additions.
  - When an outbound send fails, the server-function WebSocket bridge stops
    without attempting to send a Close frame. 0.7.1 attempted to send one with
    close code `1011` in that case, as the 0.7.0 notes describe.
- Correct the 0.8.0 note "Share on-demand generation and regeneration per
  route listing". 0.8.0 shares a generation and its regeneration subscription
  per directory entry that the HTML is published to, not per route listing:
  URLs of one parameterized listing that are published to different entries
  each have their own, and URLs published to the same entry, such as `/x/`
  and `/x/index`, share one.
- Correct the 0.8.0 note "Strip `Content-Digest`, `Repr-Digest` and `Digest`
  with the other representation fields from adapter-generated error
  responses". 0.8.0 strips them, with `Content-Language` and
  `Content-Location`, from the `413` and the WebSocket handshake errors of
  the server-function handlers. From each error response that a static route
  builds from its published file, 0.8.0 strips `Content-Digest` and `Digest`
  but keeps the `Repr-Digest`, `Content-Language` and `Content-Location` that
  the page set through `ResponseOptions`. With
  `file_and_error_handler_with_context`, 0.8.0 applies every header that the
  context callback sets through `ResponseOptions`, the three digest fields
  included, to each response that this handler serves from a file under the
  site root and to the `406` that it answers when the request accepts no
  encoding in which it can serve the file.
- Correct the 0.8.0 note "open served files through one cached root
  capability instead of resolving the root and file paths per request". In
  0.8.0, `file_and_error_handler`, `file_and_error_handler_with_context` and
  `site_pkg_dir_service` kept the directory that they serve, with its
  canonical path, and resolved the path of each requested file through the
  paths then on disk before they opened the file through that directory. A
  static route resolved the path of `site_root`, opened that directory and
  resolved the path of its page for each read of a stored page. The entry "Make `file_and_error_handler`,
  `file_and_error_handler_with_context`, static routes and
  `site_pkg_dir_service` read their files and stored pages through a
  directory that each of them keeps from a first read" gives what this release does.
- Correct the 0.7.0 note "The `Content-Length` payload preflight now rejects
  a **present but malformed** declaration — non-numeric, or a number larger
  than `usize` can hold — up-front with `413`": the note describes the check
  of the route of a server function. The rustdoc of
  `LeptosServerFnConfig::payload_limit` gives what the services of ntex 4.13 do
  with such a request before any route runs.
- Correct the 0.5.0 release notes that describe five changes as mirroring
  `leptos_axum` or `leptos_actix`: the LRU bound on the static header cache,
  the `Accept` parsing, the `Content-Type` hardening, the atomic static writes
  and the `500` for an unsupported `SsrMode`. None of them is in
  `leptos_axum` 0.8.9 or 0.9.0-alpha or in `leptos_actix` 0.8.7 or
  0.9.0-alpha, the releases of those lines published last before 0.5.0 was
  released on 2026-06-08, nor in `leptos_axum` 0.8.10 or `leptos_actix`
  0.8.8. `leptos_actix` 0.9.0-beta and 0.9.0-beta2 contain all five.
  `leptos_axum` 0.9.0-beta and 0.9.0-beta2 contain the cache bound, the
  `Accept` parsing and the atomic writes, but not the `Content-Type`
  hardening that the 0.5.0 notes also attribute to `leptos_axum`.
- Withdraw the 0.5.0 statement that the local replacement of
  `ExtendResponse::from_app` is removed once `leptos_integration_utils` ships
  a `Drop`-based cleanup. 0.8.0 made its removal depend on further
  guarantees, such as restoring the caller's context.
- Run a task that `Server::spawn` of `NtexServerFnBackend` starts in a reactive
  scope of a request that the documentation of `NtexExecutor` lists, other than
  the dispatch of a server function, while a static route renders a page, or
  while `StaticRouteGenerator::try_generate` calls the `additional_context`
  callback or resolves the paths of a static route outside the render of a
  page, inside the reactive scope of that request, render, call or route, and
  run a task that it starts in the scope of a regeneration function of a
  static page, which the documentation of `NtexExecutor` defines, under the
  reactive Owner of the render that installed the function, and keep the scope
  in which it started for as long as the rustdoc of `NtexServerFnBackend` says,
  as in a dispatch of a server function. In 0.8.0 such a task ran under the
  Owner that was current on the thread when it was polled, and `Server::spawn`
  did not keep the Owner that was current where it was called for the task,
  although the
  rustdoc of `NtexServerFnBackend` said that `Server::spawn` retained the
  request context until the task finished.
- Return an error from `Server::spawn` of `NtexServerFnBackend` for a task that
  ntex refuses when it is spawned, and report such a task of `NtexExecutor`,
  for example one of `leptos::task::spawn`, as an error. With 0.8.0, both
  panicked on a thread without a runtime.
- Answer HEAD without polling the body of the response on the shell that
  `file_and_error_handler` and `file_and_error_handler_with_context` render
  for a path without a file. 0.8.0 handed this body to `ntex` =3.12.3, whose
  HTTP/1 dispatcher polls a sized or streamed body to its end for HEAD
  although it writes none of it; the HTTP services of `ntex` 4.13 do not poll
  it.
- End the route walk of `generate_route_list*` before the function returns, as
  the documentation of `generate_route_list` describes. The Owner that was
  current where the function was called is current again. The adapter cleans
  up the root Owner of the walk, with no Owner current, before the function
  returns. The tasks of the walk, which that documentation defines, such as
  the task of a `Resource` created outside the routes, are destroyed before
  the function returns instead of being handed to the ntex runtime, so the
  walk needs no running ntex runtime for them. `Server::spawn` of
  `NtexServerFnBackend` returns an error for a task spawned on the calling
  thread while the walk ends, as that documentation says. After a panic of
  the app during the walk, `RouteList::is_generating` returns `false` on the
  calling thread. In 0.8.0 the adapter created the Owner of the walk with
  `Owner::new_root`, which made it the current Owner, and dropped its own
  handle of that Owner as the function returned or the panic left it, without
  making the Owner of the caller current again; the Owner of the walk was
  cleaned up when its last handle was dropped, and the adapter caught no
  panic of that cleanup. 0.8.0 handed each such task to `ntex::rt::spawn`,
  and `Server::spawn` returned `Ok(())` once that call returned. After a
  panic of the app during the walk, `RouteList::is_generating` returned
  `true` on the calling thread.
- Answer with `406` and leave out the content and selection fields set through
  `ResponseOptions` when `file_and_error_handler_with_context` refuses a request
  that accepts none of the codings in which the file is stored. 0.8.0 applied
  the status and each header field that the context callback set there to this
  `406`. The sections "Status" and "Header fields" of the rustdoc of
  `ResponseOptions` give the rule.
- Answer a request that the evaluation of a stored file refuses, for a
  static page served from its published file and for a file that
  `file_and_error_handler`, `file_and_error_handler_with_context` or
  `site_pkg_dir_service` serves, with a `412`, `416` or `500` of the
  adapter that keeps its status and leaves out the content and selection
  fields set through `ResponseOptions`. To these responses of a static page,
  0.8.0 applied the selection fields that the page set, and to these
  responses of a file that `file_and_error_handler_with_context` finds, the
  status and each header field that its context set. The `412` no longer
  carries the `Content-Type`, `ETag`, `Last-Modified`, `Accept-Ranges` and
  `Content-Disposition` of the file, which 0.8.0 sent with it. The sections
  "Status" and "Header fields" of the rustdoc of `ResponseOptions` give the
  rule.
- Evaluate a file that `file_and_error_handler_with_context` finds from the
  status set in its context as its base status, and apply the header
  fields set there to its responses, by the rules that the sections
  "Status" and "Header fields" of the rustdoc of `ResponseOptions` give for
  a stored file. 0.8.0 evaluated that file from `200` and the media type
  of its name and then applied the status and each header field set in
  its context to the response of that evaluation, so a status set there
  replaced the status that the evaluation gave.
- Send the `Content-Encoding` of a precompressed `.br` or `.gz` sibling only
  with the responses for the file that the rustdoc of `site_pkg_dir_service`
  names as carrying it. 0.8.0 sent it with each response that it built
  from the evaluation of the file.
- Name `Accept-Encoding` in the `Vary` of the responses for a file that
  `file_and_error_handler_with_context` finds and of its `406` after the
  members of `Vary` that its context sets, by the rule that the rustdoc of
  `site_pkg_dir_service` gives. 0.8.0 named `Accept-Encoding` there first,
  before the members that the context set, whatever they were.
- Send a response whose status is `204`, `205` or `304` without content:
  a page or a server function for which that status is set through
  `ResponseOptions`, a static page whose render set it, a file that
  `file_and_error_handler_with_context` finds when its context sets it, and
  the `304` of a file that the adapter serves. The body of such a page is
  dropped without a poll. 0.8.0 sent such a response with the body that the
  page, the server function or the static page had for it, a streamed body
  in chunks, also after the head of a `204`, which carries no
  `Transfer-Encoding`; for a file that `file_and_error_handler_with_context`
  finds, it evaluated the file from `200` and then applied the status set
  in its context; and it sent the `304` of a file with `Content-Length: 0`.
  The section "Status" of the rustdoc of `ResponseOptions` gives the rule.
- Send the `404` of the adapter, the `500` that it answers in place of an
  informational status and the `304` of a stored file without
  `Content-Encoding` under the `Compress` middleware of ntex 4.13, which does
  not encode an absent or empty body; the guide `src/guide/compress.rs` says
  which responses it leaves unencoded. 0.8.0, on ntex 3, handed their empty
  body to ntex as `ResponseBody::Body`, which the `Compress` middleware of
  ntex 3 encoded when it negotiated a coding for the request; such a response
  then carried `Content-Encoding` and a streamed body.
- Answer `500` in place of a response whose status, set through
  `ResponseOptions`, is informational (`1xx`), and report the first such
  status in a process once. This `500` leaves out the content and the
  selection fields set there, as the other refusals of the adapter do, and
  the body of a page is dropped without a poll. 0.8.0 sent the response
  with that status. The sections "Status" and "Header fields" of the
  rustdoc of `ResponseOptions` give the rule.
- Send a streamed response of a handler of the adapter to an HTTP/1.0
  request without chunked transfer coding, which a response to HTTP/1.0 must
  not use (RFC 9112, section 6.1): ntex 4.13 writes the status line of a
  response to HTTP/1.0 as `HTTP/1.1`, and when it sends a streamed body
  without a length there, it sends `connection: close`, the close of the
  connection ends that body, and a request that the client sent before that
  close gets no response. 0.8.0 sent such a response in chunks, with
  `transfer-encoding: chunked`.
  The head of the response that a handler of the adapter hands to ntex no
  longer carries `Transfer-Encoding` or `Content-Length` lines.
- Remove the `Transfer-Encoding` and `Content-Length` lines from the head of
  the response that the service of `get_server_fn_service` returns. The
  rustdoc of `get_server_fn_service` gives the rule. 0.8.0
  returned that response with the head that the function or its middleware
  gave it.
- Over HTTP/1, send a response of the service of `get_server_fn_service`
  with the status `204` or `304` without its body and `Content-Length`, send
  one with `205` without its body and with `Content-Length: 0`, answer `500`
  in place of one with an informational status other than `101`, and send a
  `101` without `Transfer-Encoding`, as ntex 4.13 does. With 0.8.0, a body
  of known length followed the head of a `204` or `304`, where the client
  read the status line of its next response, and a streamed `103` or `101`
  went in chunks.
- Turn chunked coding on for a streamed body to an HTTP/1.1 request when
  the head of its response turned it off (`no_chunking`), as a
  server-function middleware can do, and the status of that response is
  neither informational (`1xx`) nor `204`, `205` or `304`, in the
  responses of the handlers of the adapter and of the service of
  `get_server_fn_service`: that head no longer carries a `Content-Length`
  line, so chunks end such a body. The rustdoc of `get_server_fn_service`
  gives the rule for its service. 0.8.0 sent such a body without chunks and
  with the `Content-Length` line of the head, when the head had one.
- Release the body of a response of a handler of the adapter, and the reactive
  `Owner` that the body holds, while that body waits for its next chunk on an
  HTTP/1 connection, once ntex finds that connection no longer active, as
  after a read of it failed, or once ntex has read the end of the stream of
  the client, holds no undecoded byte of the connection and does not keep
  half-closed connections (`HttpServiceConfig::set_half_close`). The HTTP/1
  dispatcher of ntex 4.13 watches the connection while a body waits; the
  adapter sets no timer for it. Known limitation: while ntex holds an
  undecoded byte of the connection, such as a later request, the end of the
  stream of the client does not release a waiting body; while such bytes hold
  the read backpressure (`IoConfig::set_read_backpressure`), ntex reads
  neither that end nor an error such as a reset. In 0.8.0 the close
  of the connection did not always wake ntex while a body waited, for example
  after a streamed server function without arguments returned its stream without
  an `.await` before it, and the body and the `Owner` were kept until the next
  chunk came.
- Leave, in the service of a server function, the `Location` and the status
  of the response that a server-function middleware gives as the middleware
  sets them, for example a `302` to an identity provider of another origin.
  The section "Form redirect" of the rustdoc of `get_server_fn_service` gives
  the redirect that the service settles. The server-function handlers of
  0.8.0 removed each
  `Location` of the response of the service that their same-origin check
  refused, and then gave a `3xx` response the status `500` when it carried
  the `serverfnerror` header and `200` otherwise.
- Add a gate for the route walks of the `generate_route_list*` functions. The
  rustdoc of `generate_route_list` says which walks, and which calls, polls
  and destructions of application code that the adapter makes, these walks do
  not overlap, which lock not to hold while calling these functions or while
  making those calls, polls and destructions, and what such a walk inside the
  app of another leaves. The
  rustdoc of `try_init_executor` says when a resource that a task of an
  executor other than `NtexExecutor` creates during a walk of these functions
  on another thread does not load. `leptos_server` 0.8.8 keeps the flag that
  suppresses the loading of resources during a walk in one static of the
  process. In 0.8.0 a resource that a page created on another thread while a
  walk ran did not load, and a page that awaited such a resource did not end
  its response; a walk that ended while a walk on another thread ran let the
  resources that the app of that walk created afterwards load.
- Stop the reactive scope of static generation in which application code
  panics instead of letting the panic leave the call or the poll of that
  code. The documentation of `NtexExecutor` names these scopes, among them a
  scope for each static route in the calls of
  `StaticRouteGenerator::try_generate` into the application, and says what
  sees their stop, including the render of a page that installed a
  regeneration function whose call panics. In 0.8.0 a panic in the
  `additional_context` callback or in the `prerender_params` of a route left
  the future of `try_generate`, and a panic in the render of a page, in a
  poll of the stream of a regeneration function, or in a regeneration
  function, which the task of the static generation of the page called after
  it had rendered the page, left that task.
- Answer in the route of `site_pkg_dir_service` a request whose method is
  neither `GET` nor `HEAD`. In 0.8.0 the route took `GET` and `HEAD` alone,
  and with ntex =3.12.3 its scope, registered with `App::service`, handed such
  a request to the `default_service` of the `App`. The section "Methods
  other than `GET` and `HEAD`" of the rustdoc of `site_pkg_dir_service`
  gives the paths that the route takes and how it answers such a request,
  and the rustdoc of `LeptosServerFnConfig::payload_limit` what it does with
  the body of a request that nothing reads.
- Answer in the scope of `site_pkg_dir_service` a request for the path of
  the served directory without a trailing `/`: `/pkg` or `/pkg?x=1` with the
  `site_pkg_dir` `pkg`, `/pkg`, `pkg/` or `/pkg/`, and `/a/pkg` or
  `/a/pkg?x=1` with `a/pkg`. In 0.8.0 no route of the scope answered such a
  request, which ntex =3.12.3 then sent on to the `default_service` of the
  `App`. The section "Methods other than `GET` and
  `HEAD`" of the rustdoc of `site_pkg_dir_service` gives the routes of the
  scope and how they answer.
- Answer a request whose head has the upgrade flag that
  `RequestHead::upgrade` reads without reading its body first, in the route
  of `handle_server_fns_with_context` when no server function at its path
  takes its method; the rustdoc of `handle_server_fns_with_context` gives
  the answer. ntex 4.13 sets that flag for a WebSocket handshake, which
  declares no body, and gives the rest of the connection to the handler as
  its body. 0.8.0 read that body before the route answered a handshake to a
  path without a server function, or to a path whose functions do not take
  `GET`, so the `400` or `405` came only after the body ended, yielded an
  error or exceeded the payload limit.
- Read and drop, in the routes that this crate builds and as the rustdoc of
  `LeptosServerFnConfig::payload_limit` gives, the body of a request whose
  head does not have the upgrade flag that `RequestHead::upgrade` reads,
  when nothing else reads it, except the body that the HTTP/2 service of
  ntex 4.13 makes for a request (`Payload::H2`): the body of a request over
  HTTP/1, or a stream that a middleware of the application put in place of
  the body of a request over HTTP/1 or HTTP/2. In 0.8.0 only
  the route of `handle_server_fns_with_context` read such a body, before
  the `400` or the `405` that it gave a request that no server function at
  its path took by its method, as far as the payload limit and with no
  bound on the wait for its next piece.
- Drop the work of a handler and answer `400 Bad Request` with an empty body
  when the body of its request yields an error to the read of the route
  before the handler answered, such as when the client ends the connection
  before the end of a body that the HTTP/1 service of ntex 4.13 handed to
  the route, in the routes that the functions of this crate build and in
  the future of `handle_response_inner`, for a request whose head does not
  have the upgrade flag, whose body is not the one that the HTTP/2 service
  of ntex 4.13 makes (`Payload::H2`) and whose body no reader holds, as the
  rustdoc of `LeptosServerFnConfig::payload_limit` gives; the rustdoc of
  `ResponseOptions` gives what that `400` takes of it.
  In 0.8.0 the routes of `render_app_*`, `file_and_error_handler*` and
  `site_pkg_dir_service`, and the pages and static routes of `LeptosRoutes`,
  did not read the body of their request, so an error of that body did not
  drop the work of their handler.
- End the reactive scopes that belong to a `RequestScope`, and that a value
  still holds, when that scope closes in one of the ways that the rustdoc of
  `RequestScope` names, before it releases its native requests: their
  reactive Owners are cleaned up then. That rustdoc says which reactive
  scopes belong to a scope and which closes of a scope end them, and, for a
  scope closed in the root future of a System, as that rustdoc names it,
  what the page that `handle_response_inner` renders answers and the body
  of its response sees then, and when the regeneration streams of a static
  page that wait then are dropped. In 0.8.0 the close of a `RequestScope`
  marked it closed and released its native requests.
- Name the file in the route of `site_pkg_dir_service` by the part of the
  request path that the tail match of its own resource took, not by the
  request path after `/` and the name of the directory. For the
  `site_pkg_dir` `pkg`, 0.8.0 answered `GET /app/pkg/app.js` with 404 inside
  `scope("/app")`, and looked for the file `pkg/pkg/app.js` of the site root
  for `GET /pkg/pkg/app.js` inside `scope("/pkg")`.
- Keep the installation of a policy and generation without a policy in one
  site root apart within a process. `StaticRoutePolicy::open` returns
  `StaticPolicyError::AlreadyStarted`, without writing the policy, when a
  runtime of this process has started generating into that site root without
  a policy (the rustdoc of `StaticRoutePolicy::open` says for how long), and
  generation that a cache miss or `StaticRouteGenerator::try_generate` starts
  without a policy into the site root of a running installation by
  `StaticRoutePolicy::open` of this process fails with
  `StaticStorageError::BindingRequired` before the page renders (the rustdoc
  of `BindingRequired` says which site root that is). In 0.8.0
  `StaticRoutePolicy::open` did not check whether a runtime of the process
  had started generating into its site root without a policy, and the start
  of generation without a policy did not check for a running installation;
  a runtime that had started generating without a policy into a site root
  whose path resolved then could not bind a policy installed there
  afterwards, and its later publications into that site root failed with
  `StaticStorageError::BindingRequired`.
- Use one directory for a `site_root` in the generation and the
  publication of a static page, the installation of a policy and the reads
  of the handlers, as the guide `src/guide/static_routes.rs` says.
  `StaticRouteGenerator::try_generate` makes a `site_root` that
  does not exist before the render of its first static page; a cache miss or
  `try_generate` whose generation starts into a `site_root` that does not
  exist below a directory that a policy manages fails with
  `StaticStorageError::BindingRequired` before the page renders. For the
  generation and publication of a static page, `StaticRoutePolicy::open`
  and the file fallback, `site/missing/..`, a `site_root` spelled through a
  directory that does not exist and `..`, names `site`, and `site/missing`
  is not made. In 0.8.0 a cache miss or `try_generate` without a policy
  published into the new target of a `site_root` symlink re-pointed after
  its generation started, a publication without a policy through
  `site/missing/..` made `site/missing`, the file fallback found no file of
  `site` through that spelling, a cache miss or a page of `try_generate`
  that joined a generation under a policy while the generation waited for
  an event of its regeneration stream, through a `site_root` one or two
  directories above or one directory below the site root of that policy,
  failed with `StaticStorageError::UnsupportedRoot`, and a generation into a
  `site_root` that did not exist below a directory that a policy manages
  rendered its page before its publication was refused.
- Derive the `ETag` of the stored page of a static route, when the page has
  a metadata record, from the bytes of the record whose status and header
  fields the page is sent with, as the rustdoc of `RecordTag` in
  `src/representation.rs` gives it.
  For example, for a page whose application set the status `200` and a
  header field, 0.8.0 answered `304` to a `GET` or `HEAD` that carried only
  the `If-None-Match` of the `ETag` of an earlier answer for the page, after
  the pair was rewritten in place with an HTML body of the same length, with
  `201` in place of `200` in its record, or with another value of that
  header field in its record, while the HTML file kept its time of
  modification.
- Bound in time the trust that the memory of verified static pairs gives an
  entry of a pair whose files each have a time, when it recorded the entry
  within 2 seconds after the latest of those times, and make the memory
  remove one entry instead of all of them when it is full and records a pair
  at a path that it does not hold, as the rustdoc of `verified::Memo::lookup`
  and `verified::Memo::remember` in `src/static_routes.rs` gives it. For
  example, 0.8.0 answered from the memory, without hashing the HTML, a read
  an hour later of a pair whose files kept their device, inode, length and
  times, after a read had recorded the pair one second after the latest time
  of its files, and a memory that held 4096 pairs held only the pair that it
  recorded next at another path.
- Take the steps of a static publication in the order that the rustdoc of
  `publication::Step` in `src/static_routes/publication.rs` gives, and look
  up the names of the path of the page as the rustdoc of `Directory::probe`
  in `src/fs_boundary.rs` gives it. For example, 0.8.0 failed a publication
  whose HTML and metadata record it had both renamed into place when the
  sync of the directory of the page then failed; created entries below the
  site root for a page `/folder/` followed by a name of 251 bytes, and under
  a `StaticRoutePolicy` announced the publication, before it failed on the
  name of the file of that page; renamed the metadata record of a page into
  place before it failed on a directory at the name of the page; and failed
  the publication of a page whose metadata record was an empty directory.
- Look at the `.leptos-static-policy.lock` of a directory above the site root
  or under it without waiting for its holder when `StaticRoutePolicy::open`
  installs a policy and when a static page is published (the guide
  `src/guide/static_routes.rs`). 0.8.0 waited until a holder that had the file
  exclusively released it. The message of `StaticStorageError::Busy` names the
  control file of the site root that a policy is being installed in; 0.8.0
  named a busy publication.
- Provide application code in three places with the contexts that 0.8.0 did
  not provide there. With the generator that
  `generate_route_list_with_exclusions_and_ssg_and_context` returns, 0.8.0
  provided no `leptos_router::Method` to the pages of `try_generate`, and no
  `RequestUrl`, `ResponseOptions` and `ServerMetaContext` to the
  `additional_context` of `try_generate` and the `prerender_params` of its
  static routes, which it ran before its renders; with the `islands-router`
  feature, it provided no `IslandsRouterNavigation` to the shell of
  `file_and_error_handler_with_context` for a `GET` request with the header
  `Islands-Router`. The adapter now provides `Method::Get` to these pages; to
  that callback and those parameters, the contexts that the walk of the routes
  of that function provides to its callback; and `IslandsRouterNavigation` to
  that shell.
- Pass over a `.br` or `.gz` sibling that is a symlink to a file with a
  metadata record under its name in the metadata directory beside it, in
  `file_and_error_handler`, `file_and_error_handler_with_context` and
  `site_pkg_dir_service`, as these handlers pass over an absent sibling.
  `file_and_error_handler_with_context` answered a `GET` for `/hello.txt`
  with `Accept-Encoding: gzip`, where `hello.txt.gz` was a symlink to
  `go.html`, the file of the page `/go` published with the status `302`, with
  `200` and `Content-Encoding: gzip`.
- Read each field line of `Accept` in `redirect` and in `NtexRequest::accepts`,
  and take no origin for the form redirect of a server function from a request
  with more than one `Host` field line, which ntex 4.13 hands on over HTTP/2
  alone. Both now decode each line of `Accept`
  by `String::from_utf8_lossy`, and `NtexRequest::accepts` gives the lines in
  their order, joined with `", "`; the section "Form redirect" of the rustdoc of
  `get_server_fn_service` gives the rule of the origin. For the lines
  `Accept: application/json` and `Accept: text/html`, 0.8.0 set no `302` in
  `redirect`, and `accepts` returned `application/json`; for a form post with
  `Accept: text/html`, `Referer: http://example.test:8080/form` and the lines
  `Host: example.test:8080` and `Host: other.test`, 0.8.0 kept the `302` of the
  form redirect.
- Keep the form redirect of a server function to a page of the origin of the
  request when the authority of the page or the host of that origin names
  the default port of the scheme and the other names no port, as the section
  "Form redirect" of the rustdoc of `get_server_fn_service` gives. In 0.8.0,
  a form post with `Host: example.test:80` and
  `Referer: http://example.test/form` lost its `Location`.
- Read the weights `q=-0`, `q=+0`, `q=0e9`, `q=.0` and `q=0.0000` of a
  `text/html` range of `Accept` in `redirect` and of a `br`, `gzip`,
  `identity` or `*` member of `Accept-Encoding` as no weight, since they are
  outside the `qvalue` production of RFC 9110 §12.4.2. The parameters `q =0`
  and `q= 0` of a `br`, `gzip`, `identity` or `*` member of `Accept-Encoding`
  are read as no weight. 0.8.0 read each of these as the weight 0, which
  refuses the range or the member.
- Name fields of the request in `Vary`: with the `islands-router` feature,
  `Islands-Router` in the response of each page that the adapter renders for
  the request, other than the page of a static route, whether or not the
  request carries that field; `Accept` in the response of the service of its
  own around a server function, which the section "Form redirect" of the
  rustdoc of `get_server_fn_service` names, when a server-function handler
  of the adapter sends that response, and `Referer` too when that service
  settled a redirect of `Res::redirect` on it; and `Accept` in the
  `ResponseOptions` whose `Location` `redirect` sets outside the contexts of a
  page that the adapter renders. 0.8.0 named none of them.
- Upgrade the connection of a server-function WebSocket handshake whose
  `Connection` field is `keep-alive, Upgrade` and whose `Content-Length: 0`
  line follows its `Upgrade` line by the rules for any other handshake, which
  the rustdoc of `NtexRequest::try_into_websocket` gives; ntex 4.13 flags such
  a request of HTTP/1.1 as an upgrade. With 0.8.0, on ntex =3.12.3, which did
  not, such a handshake that met the other requirements was refused with the
  reason phrase `No WebSocket UPGRADE header found`.
- Generate at startup the pages of a static route with optional parameters,
  such as `/blog/:page?`, as the rustdoc of
  `StaticRouteGenerator::try_generate` gives. In 0.8.0, `try_generate`
  panicked with `not yet implemented` for such a route.
- Write no warning about an executor installed outside the adapter from a
  lazy installation after `try_init_executor()` returned `AlreadySet`, as its
  rustdoc says. In 0.8.0, the first lazy installation wrote it then too.
- Account a publication under a policy over what the site root holds after
  `StaticRoutePolicy::open` installed a lost record of
  `.leptos-static-policy.lock` again, also for a publisher bound before the
  loss. In 0.8.0, that publisher could admit a publication past the limits
  by its inventory from before the loss. A record of 0.8.0 is read, but
  0.8.0 refuses a record that this version installs with
  `StaticStorageError::InvalidPolicy`.
- Provide `leptos_router::Method::Get` to the page of a static route whose
  render a request starts, and to its regenerations, also when the route is
  listed for another method (the guide `src/guide/static_routes.rs`). In
  0.8.0, these renders provided no `leptos_router::Method`.
- Write the `Display` of `StaticGenerationError` as
  `1 static generation failure, 1 page completed`, each count with its own
  noun. In 0.8.0, it was `1 static generation failures after 1 completed
  paths`.
- Report a temporary file that a static publication staged when the
  publication fails and cannot remove the file: `cannot remove
  .leptos-<digest>.tmp beside the static page <page file>, a temporary file
  that its publication staged: <error>`. In 0.8.0, the file was left without
  a report.
- Refuse a lock or control file of static pages whose name a symlink holds
  when it is opened without opening the file that the symlink names, also on
  Unix targets where cap-std resolves the path itself, such as macOS. There,
  0.8.0 opened that file when it opened the lock or control file through a
  handle of its directory and the symlink was relative and did not leave the
  directory. No job of this repository runs on such a target; README, "Static
  routes and deployment", says what is checked.

### Changed

- Set `302 Found` in `redirect` called in the contexts of a page that the
  adapter renders, whatever the `Accept` of the request is, and write there
  no `serverfnredirect`; the rustdoc of `redirect` gives the rule of each
  context. In 0.8.0, a `GET` with `Accept: */*` or without `Accept` of a
  page that renders `<Redirect/>` got `200`, the page, its `Location` and
  `serverfnredirect`.
- Send the part of a file that the `Range` of a request selects with the
  `Content-Length` of that part: to `GET` of a file of six bytes with
  `Range: bytes=1-2`, the `206` carries `Content-Length: 2` and no
  `Transfer-Encoding`. 0.8.0, on ntex-files =3.2, sent a part shorter than the
  file as a stream without a `Content-Length`.
- Hand out the body of a response to HEAD as the body of any other response,
  so a middleware of the application that reads it reads what the handler
  built for that request. For HEAD, 0.8.0 ended the body of a page, of a
  file, of a server function and of a page of a static route at its first
  poll, so such a middleware read no byte of it.
- On Unix, when the static generation of an existing page with one name is
  keyed, take whether the directory of the page folds ASCII case from a
  lookup of the page under the opposite ASCII case where that lookup shows
  it, rather than from a listing of the directory. 0.8.0 listed that
  directory twice to key the generation. The rustdoc of `ascii_case_rule` in `src/static_routes.rs`
  gives where the rule is observed.
- Limit the metadata record of a static page to 1 MiB (1048576 bytes): a
  read of a stored page takes a longer metadata record as damaged, and the
  publication of a page whose metadata record would be longer fails with the
  new `StaticStorageError::MetadataTooLarge`. 0.8.0 served a stored page
  whose metadata record was 1 MiB and 1 byte long without a render, and
  published a page with such a record. The rustdoc of `MetadataRecord` in
  `src/static_routes/record.rs` gives the limit.
- Open a lock file of static pages that has another name: the
  `.leptos-static-policy.lock` of a directory, the scratch bucket lock of a
  page and the `.leptos-static-publish.lock` of the directory of a page.
  0.8.0 refused such a file, so `StaticRoutePolicy::open` failed with
  `StaticStorageError::InvalidPolicy` for a site root whose
  `.leptos-static-policy.lock` had a second name. The locks that the rustdoc
  of `FileLock` in `src/fs_boundary.rs` names are refused at once.
- Answer a request for a static page whose read before a render finds the
  page absent with an empty 404 without rendering when the lookup of the
  names of the path of its file that the rustdoc of `unstorable` in
  `src/static_routes.rs` gives fails with the error kind `InvalidFilename`,
  and list among the failures of `StaticRouteGenerator::try_generate`,
  without rendering them, the paths that its rustdoc names for that error
  kind. The read of a stored page that found it absent and the static
  generation of a startup page did not make that lookup before the render.
- Evaluate the conditional and range header fields of a request for a
  stored file in the adapter, against the `ETag` that the adapter gives the
  file and the `Last-Modified` and the length that one read of the status
  of the file gives when the file is opened; `ntex-files` still streams the
  bytes. For example, to a `GET` of a file with two `If-Modified-Since`
  lines, the first after the last modification of the file, 0.8.0 answered
  `304`; with two `If-Unmodified-Since` lines, the first before it, `412`;
  with `Range: bytes=-5` for an empty file, `416`; with `Range: bytes=é`,
  `400`; and the `304` for a current copy of the client carried the
  `Content-Disposition` of the file.
- Record the pair of a static page that the adapter publishes in the memory
  of verified pairs of the process that published it. A read of the page in
  that process can then use the record instead of hashing the HTML and
  parsing the metadata; 0.8.0 recorded a pair only after a read had verified
  it. The guide `src/guide/static_routes.rs` says when a read may skip the
  check of the digest.
- Make a static route give the file of its page that has its metadata,
  when the application selected no media type for the page, and the
  response of a render that set an error status, `4xx` or `5xx`, when the
  application set no `Content-Type` for it, the media type
  `text/html; charset=utf-8`: the adapter holds the HTML of both renders as
  a `String`. 0.8.0 gave both `text/html`. A static route keeps the media
  type of the name for the file of its page that has no metadata. The
  section "Header fields" of the rustdoc of `ResponseOptions` gives the
  rule.
- Close a server-function WebSocket connection whose exchange ends at the
  close of the request scope with close code `1001` (Going Away) and no
  reason. The rustdoc of `NtexRequest::try_into_websocket` defines that end
  and gives the rule.
- Describe a frame of a server-function WebSocket client refused by the
  check of its mask, opcode, continuation start or minimal 16-bit length as
  `frame without a mask`, `unknown frame opcode`, `fragment not started` or
  `invalid extended frame length`, in that order; 0.8.0 used `Received an
  unmasked frame from client`, `Invalid opcode: <opcode>`, `Continuation is
  not started.` and `nonminimal frame length`. Check the UTF-8 of fragmented
  text at each frame, not at the last. The order of the checks changed; an
  unmasked Close that 0.8.0 refused with `1007` gets `1002`.
- Read `ws_channel_buffer` + 2 messages of a client of a
  server-function WebSocket whose first frames on the connection are more
  messages than that, while the server function retains its receiver
  without reading it and keeps its output open without giving it a
  message, and the transport takes writes. 0.8.0 read
  `ws_channel_buffer` + 1 of them and then paused the reads of its
  transport. The rustdoc of `NtexRequest::try_into_websocket` gives the
  rule.
- Let a server function served by `handle_server_fns_with_context` over a
  WebSocket connection, whose output stream maps its input stream, read a
  message that the client writes together with its Close frame or right
  before the end of its stream, and read the messages that precede a frame
  that the connection refuses, followed by the error of the refusal, also
  when those messages fill its input. Once the transport has stopped, the
  connection reads no frame of the client after a message for which the
  input has no room, so the function gets neither the messages nor the error
  of a refused frame after that message. 0.8.0 sent that error only when the
  input had room for it, and cancelled the tasks of the dispatch, among them
  the task of `Server::spawn` in which `server_fn` 0.8.13 forwards the output
  stream, as soon as the exchange ended. The rustdoc of
  `NtexRequest::try_into_websocket` gives what the connection gives the input
  stream after its exchange ended, how long it waits for the function, and
  what it does with the output stream meanwhile.
- Check the path and query of an absolute URI of the origin of the
  connection, in a `Location` value, by the rule of the same-origin check of
  the form redirect of a server function for a path value. In
  0.8.0 the check returned them unchecked, so for
  `http://<origin>//other.test/form` it returned `//other.test/form`, a
  reference that it refused when it was given as a value.
- Narrow the bytes that the same-origin check of the form redirect of a server
  function accepts in a path value, a `Location` value that begins with `/`,
  to printable ASCII other than space (`!` to `~`). In 0.8.0 the check
  accepted each path value that held only visible ASCII, spaces and tabs and
  whose second byte was neither `/` nor `\`, while it refused an absolute URI
  of the origin that held a space or a tab in its path or query, which `Uri`
  of `http` 1.6.0 does not parse.
- Settle the redirect that `server_fn` gives an HTML form post in the service
  of the server function, inside its middleware, by the rule of the section
  "Form redirect" of the rustdoc of `get_server_fn_service`. The service that
  `get_server_fn_service` returns now settles it too; in 0.8.0 that service
  left it as `server_fn` set it. The `Location` that the rule keeps is now the
  reference relative to the origin also for the redirect of an error of the
  function and for a request whose `Accept` gives `text/html` the weight 0,
  where the handlers of 0.8.0 kept an absolute URI of the origin as it was.
  The handlers no longer redirect a successful response without a `Location`
  to a `Referer` of the origin of a request that accepts HTML, which the
  handlers of 0.8.0 did, for example for a response that a server-function
  middleware gave in place of the response of the function.
- Raise the minimum versions of direct dependencies to the versions that this
  repository's `Cargo.lock` held when they were raised: `leptos` 0.8.23,
  `leptos_meta` 0.8.7, `leptos_router` 0.8.17, `server_fn` 0.8.13,
  `hydration_context` 0.3.2, `base64` 0.23.1, `bytes` 1.12.2, `fs4` 1.1.1,
  `futures` 0.3.34, `serde_json` 1.0.157, `sha2` 0.11.3, `mime` 0.3.18,
  `percent-encoding` 2.3.2, on Unix `rustix` 1.1.6 and, with the `tracing`
  feature, `tracing` 0.1.45. `hex`, which `ntex-tls` already brings in, is
  now a direct dependency. A requirement on `server_fn_macro_default`
  excludes =0.8.5, which the `Cargo.lock` of the `v0.8.0` tag and that of the
  `v0.7.1` tag hold and which does not compile with the `server_fn_macro` that
  `leptos` 0.8.23 brings in.
  On the manifest of 0.8.0, `cargo update -Z direct-minimal-versions` found no
  resolution: the requirement `2.3` on `percent-encoding` selected 2.3.0, while
  `url` =2.5.0, which `leptos_router` =0.8.13 required as `2.5`, required
  `percent-encoding` >=2.3.1.
- Hold every ntex crate in `Cargo.lock` to its minor release line there. The
  requirements on `ntex` and `ntex-files` are now tilde requirements, and the
  manifest states a tilde requirement for each other ntex crate in
  `Cargo.lock` in a dependency table conditional on `cfg(any())`.
- Require `leptos_integration_utils` `>=0.8.8, <=0.8.9` instead of `0.8.8`.
  This crate renders pages with its own pipeline in place of
  `ExtendResponse::from_app` of `leptos_integration_utils`, and that pipeline
  was compared with `from_app` of 0.8.8 and of 0.8.9. The previous
  requirement, `0.8.8`, was the caret requirement `>=0.8.8, <0.9.0`.
- Publish only the paths that the `include` list in `Cargo.toml` names and
  the files that Cargo adds itself, such as `Cargo.lock`. The package of
  0.8.0 held every file of the repository that its `exclude` list did not
  name, among them `.github/workflows/rust.yml`, `.gitignore` and
  `CONTRIBUTING.md`.
- Start the stderr line of the report about a missing request scope with
  `error: `, as the line of the warning about a foreign executor starts with
  `warning: `; in the default build, 0.8.0 wrote the report without a prefix.
  With the `tracing` feature, the report is now written to stderr in addition
  to its `tracing` error event, as the warning already was, so it is visible
  before a subscriber is installed. This includes static generation run
  without a request scope, which 0.8.0 reported only as a `tracing` event.
  The `tracing` events of the report and of the warning now have the target
  `leptos_ntex_unofficial::diag`; 0.8.0 recorded the report with the target
  `leptos_ntex_unofficial::request` and the warning with
  `leptos_ntex_unofficial::routes`. The event of the warning no longer has a
  separate `error` field; the error remains part of its message.
  The report now ends with "requests that need one are answered with 500,
  and static paths are not generated without one". 0.8.0 ended it
  with "affected requests are answered with 500", which was not what
  happened when static generation made the report.
- Give the request that a static render observes the header
  `Host: localhost:8080`. Its header lines are now `Host: localhost:8080` and
  `Accept: text/html`, its method is `GET` and ntex resolves its scheme as
  `http`, also when a visitor's request with a host, a cookie and a forwarded
  scheme of its own starts the render. The request in 0.8.0 had only the
  header line `Accept: text/html`, so a page that read the `Host` header during
  a static render found none.
- Check `StaticWorkLimits::with_subscriptions` when a cache miss or a page
  of `try_generate` would create a static generation: a refused caller
  receives `StaticPolicyError::WorkCapacity` and no generation is created.
  0.8.0 created the generation and checked the limit when its task started,
  then answered the callers that had joined it by then with the refusal.
- Refuse a cache miss that arrives while the static generation of its page
  waits for a render slot under `StaticWorkLimits::with_renders` with the
  `StaticPolicyError::WorkCapacity` of that render slot, also when no
  `StaticWorkLimits::with_waiters` unit is free. 0.8.0 took the caller's
  waiting unit first and refused the caller for `with_waiters` when none was
  free. A cache miss or a page of `try_generate` now takes its waiting unit
  when a generation admits it, after it has looked up the file of its page in
  a blocking task, so `with_waiters` does not bound these lookups and a caller
  over the limit is refused after its lookup. 0.8.0 took the unit before that
  lookup.
- Hand a render slot of a `StaticRoutePolicy`, bounded by
  `StaticWorkLimits::with_renders`, that returns while static generations
  wait for a slot of that policy to the generation that has waited longest.
  A generation waits for a slot to regenerate its page, or to render a page
  of `try_generate` as the next entry describes, from the moment it queues
  for the slot until the queue hands it one or it leaves the queue, and it
  can queue again for a later render. The slot stays with that generation
  until its render starts, the generation ends, or neither its regeneration,
  nor a page of `try_generate`, nor a cache miss that joined it waits for
  that render any longer. While a generation waits, no render slot of its
  policy is free: another static generation under that policy that needs one
  for a cache miss is refused it, so the cache miss is answered with `503`,
  as when every slot is in use, and another generation that needs one for a
  page of `try_generate` queues behind it. In 0.8.0 a returned slot was free,
  and the first generation that asked for a slot after the return took it,
  whether a waiting regeneration or a generation for a cache miss or a page
  of `try_generate`; a waiting regeneration that did not take it waited for
  the next returned slot.
- Under `StaticWorkLimits::with_renders` with a limit above zero, let the
  static generation of a page of `try_generate` wait for a render slot while
  every slot of its policy is in use, and let a page of `try_generate` that
  meets the generation of its page waiting for a slot wait with it, instead
  of failing the page. 0.8.0 failed such a page with the
  `StaticPolicyError::WorkCapacity` of the render slot, also when the slot was
  held by the regeneration of a page that the same `try_generate` call had
  just published. The adapter sets no time limit on the wait. Under a limit
  of zero, the page still fails with that error.
- Report a failed static generation from the generation, once, instead of
  from each cache miss that received the failure. A generation whose render or
  publication fails is reported in one line that names its page,
  `static generation of <path> failed: <error>`, however many cache misses
  wait for it, and also when none does, as for a regeneration that an event of
  its regeneration stream started. A path refused before a generation starts
  for it is reported the same way when it is a path of `try_generate` that
  cannot name the file of a page, or when the blocking lookup of its
  generation did not complete. A refusal by a limit of `StaticWorkLimits` is
  reported as a later entry describes. 0.8.0 wrote
  `static rendering or storage failed: <error>` once for each cache miss that
  received a failure, and nothing for a regeneration that no cache miss waited
  for, nor, under `try_generate`, for a failed path.
- Report an error render, such as a `404`, that leaves a published page in
  place: a page that the same static generation published earlier, or a page
  that an earlier process left on disk when a path of `try_generate` renders
  it and the generation reads that page: `static generation of <path>
  rendered the status <status>; the published page was not replaced`. 0.8.0
  reported nothing.
- Report a static generation that looks for the stored page of its path and
  cannot read it: `static generation of <path> could not read the stored
  page: <error>; it proceeded as if no page were stored`. A generation that
  has not learned yet that the page is on disk looks for it after a render of
  a path of `try_generate` that publishes nothing, and under a
  `StaticRoutePolicy` after a failed publication while the regeneration that
  its route declares is not installed yet. When the read fails, the
  generation reports no error render that leaves a published page in place
  and, under a policy, installs no regeneration subscription after the failed
  publication.
- Report a static generation whose route declares regeneration while the
  render that was to install it provides no route parameters, as when the
  app function renders the route without a `Router`: `static generation of
  <path> installed no regeneration: its render provided no route parameters
  to subscribe with`. The page is still served. 0.8.0 installed no
  regeneration and reported nothing.
- Report the refusals of a limit of `StaticWorkLimits` once for each episode
  of refusals. A refusal while no episode is open opens one and writes
  `static <resource> capacity exhausted (limit <n>); further refusals are not
  reported until a unit of it returns and no waiting generation takes it`;
  the episode closes when a unit returns to the limit and no generation
  waiting for a unit takes it. 0.8.0 wrote
  `static rendering or storage failed: static <resource> capacity exhausted
  (limit <n>)` for each refused cache miss.
- Report how many static generations ended with the request scope that ran them
  when a panic closes that scope, `static generations ended with the request
  scope that ran them, which a panic closed: <n>`, or when a caller on any
  thread waited for one of them as it ended, `static generations ended with
  the request scope that ran them while callers waited: <n>`. A panic closes the scope when the scope
  closes while its thread unwinds, after the runner of `RequestRuntime`
  returned the panic of its thread, or, for a scope that the adapter opens,
  when the runner of its thread returned a panic or unwound, or its thread
  ended or started a later System with the scope still open. A scope that
  no panic closes reports nothing when no caller waited for any of them as it
  ended. The count includes the
  generations whose task the runtime destroyed before the scope closed. A static
  generation whose task panics while it is polled, or takes a step out of turn,
  reports `static generation of <path> ended before it completed`, whether or
  not callers wait for it, and the scope does not count it.
- Fail a step of static generation whose blocking task did not complete with
  `<step> did not complete: its blocking task panicked or its thread pool
  stopped`, where the step is the lookup of the generation of a path,
  `static work key lookup`, or the publication of a page,
  `static page publication`. 0.8.0 failed both with `All threads are busy`,
  the message of `BlockingError` of `ntex-rt`, which ntex-rt =3.17.2 also
  returns for a blocking task that panicked.
- Return a panic that unwinds out of the installation that
  `StaticRoutePolicy::open` runs as `StaticPolicyError::Blocking` with a
  message that names the installation, given in the rustdoc of
  `StaticRoutePolicy::open`, inside a running ntex System and where none
  runs. Where no ntex System was running, 0.8.0 ran the
  installation on the thread that polled the future, and its panic unwound
  into the caller. Inside a System, 0.8.0 with `ntex-rt` =3.17.2, the version
  in its `Cargo.lock`, returned `StaticPolicyError::Render` with
  `All threads are busy`, the message of `BlockingError` of that release.
- Report a failed read of a stored static page for a request as `static
  page <path> could not be served: <error>`, once for each read; 0.8.0 wrote
  `static rendering or storage failed: <error>`. A read whose blocking task
  did not complete is reported the same way, with the error `static page read
  did not complete: its blocking task panicked or its thread pool stopped`;
  0.8.0 wrote `static file open: blocking task failed: <error>`, with the
  `tracing` feature as an error event with the target
  `leptos_ntex_unofficial::files`, and without it through `eprintln!`
  without a prefix. A request that finds no file of the page that its static
  generation has just published reports `static page <path> could not be
  served: static representation unavailable after publication`. When the
  read of that page fails instead, only the failed read is reported; 0.8.0
  also wrote `static rendering or storage failed: static representation
  unavailable after publication` for it.
- Write the reports that start with `static generation`, `static
  generations`, `static <resource> capacity exhausted` and `static page`
  through the diagnostics of the adapter. With the `tracing` feature they are
  `tracing` warning events with the target `leptos_ntex_unofficial::diag`;
  0.8.0 recorded them with the target `leptos_ntex_unofficial::static_routes`,
  apart from the read of a stored page whose blocking task did not complete,
  as described above.
  Without it they are stderr lines that start with `warning: `, and a failed
  write to stderr is ignored; 0.8.0 wrote them without a prefix through
  `eprintln!`, which panics when the write fails.
- Refuse three kinds of server-function WebSocket handshake with a reason
  phrase that names the requirement that the handshake missed first:
  `WebSocket requires HTTP/1.1`, `Invalid Sec-WebSocket-Protocol` and
  `Connection upgrade is not available`. The handlers of 0.8.0 refused them
  with the reason phrase `No WebSocket UPGRADE header found`, which names
  another requirement. ACTIX_TO_NTEX_NOTES.md names where the requirements,
  the order in which they are checked and their reason phrases are declared.
  For such a handshake, `NtexRequest::try_into_websocket` returns the error
  that the error type builds from `ServerFnErrorErr::Request` with the reason
  phrase of the refusal, which is `ServerFnError::Request` for
  `ServerFnError`; in 0.8.0 the message was the description of the handshake
  error of ntex. For a request whose connection this crate has taken and for
  a second upgrade in one dispatch, the entry on the refusal of the upgrade of
  such a request gives what 0.8.0 did instead. A request of the test request
  builder of ntex carries no connection, so it misses the requirement whose
  refusal is `Connection upgrade is not available`.
- Write the error about an optional parameter left in a route path after the
  expansion of optional segments, which the adapter reports before it writes
  the segment into the ntex path as a required parameter, through the
  diagnostics of the adapter. With the `tracing` feature it is a `tracing`
  error event with the target `leptos_ntex_unofficial::diag`; 0.8.0 recorded
  it with the target `leptos_ntex_unofficial::routes`. Without it, it is a
  stderr line that starts with `error: `, and a failed write to stderr is
  ignored; 0.8.0 wrote it without a prefix through `eprintln!`.
- Write the error that starts with `unsupported SSR mode` and the warnings
  of `redirect` and `NtexServerResponse` through the diagnostics of the
  adapter: with `tracing`, as events with the target
  `leptos_ntex_unofficial::diag`; without it, as stderr lines that start
  with `error: ` or `warning: `. `redirect` opens no span. 0.8.0 used the
  targets `leptos_ntex_unofficial::render`, `leptos_ntex_unofficial::response`
  and `leptos_ntex_unofficial::server_fn::response` respectively, or
  `eprintln!` without a prefix, outside a panic guard, so a failed write to
  stderr or, when panics unwind, a panicking subscriber panicked the caller;
  `redirect` opened a `TRACE` span named `redirect`.
- Run without a current reactive Owner the `on_cleanup` hooks that run when
  the adapter ends a reactive scope of a request that the documentation of
  `NtexExecutor` lists, or the reactive scope in which a static route renders
  a page, whichever code registered them, such as the `additional_context`
  callback, the `app_fn` of a page, the shell or a server function, and those
  that the regeneration functions of a static page and the polls of their
  streams register. In 0.8.0 such a hook of a page, of the shell or of a
  served file ran under the Owner that was current where the response body was
  dropped or where the file was served, and without one when the future that
  rendered a page was dropped before its response existed; a hook of a server
  function whose response body was the last to hold its scope ran under the
  Owner that was current where that body was dropped; a hook of a static
  render that completed, or of its regeneration functions and their streams,
  ran, unless the static generation of the page panicked, under the Owner that
  was current where that generation started, or under an Owner of its own when
  none was. The `additional_context` callback for a served file and for a
  server function now runs under a root Owner; in 0.8.0 its Owner was a child
  of the Owner that was current in the handler, whose contexts the callback
  could read.
- Answer a request with `500 Internal Server Error`, or with the response of the
  `PanicResponse` that the application registered (see Added), when application
  code panics in the handler of a route of the adapter or in the future of
  `handle_response_inner` while the adapter prepares its response, as
  the guide `src/guide/runtime.rs` says, instead of letting the panic unwind
  out of the handler into the ntex runtime, as 0.8.0 did. A panic in the
  destructor of the `additional_context` callback or of the `app_fn` of
  `handle_response_inner`,
  when the future that it returns is dropped before its first poll, is reported
  once and does not leave the drop, as the documentation of that function says;
  in 0.8.0 it left the drop. When the panic begins after the headers of the
  response were sent, as in a `<Suspense>` of an out-of-order stream, the body
  of the response ends with an error, and the client reads a response that ends
  early. Each such panic is reported once, and another request in progress on
  the same worker is answered. A panic of a task that
  `leptos::task::spawn_local` or `Server::spawn` of `NtexServerFnBackend`
  started in the reactive scope of such a request is reported once, ends the
  task and stops that scope while the scope exists: the request is then answered
  with that response when the adapter has not built its response yet, the body
  of the response ends with an error when it is being sent, and otherwise the
  answer stays as it is. A panic that stops the reactive scope of such a
  request cancels the tasks of `Server::spawn` that keep that scope; the
  rustdoc of `NtexServerFnBackend` says how long such a task keeps that scope
  and when the end of that scope by its `RequestScope` cancels the task. When
  nothing holds the scope any more, the panic of a task of
  `leptos::task::spawn_local` is reported once
  and ends the task, and the runtime goes on. The documentation of
  `NtexExecutor` lists the reactive scopes of a request, what holds each of them
  and what sees its stop, and that of `NtexServerFnBackend` what a stop does to
  its tasks. Such a panic of a task spawned in the reactive scope of the render
  of a page of a static route, in the scope of a regeneration function of a
  static page that the documentation of `NtexExecutor` defines, or in one of
  the reactive scopes of the calls of `StaticRouteGenerator::try_generate` into
  the application, stops that scope as well, and the documentation of
  `NtexExecutor` says what sees that stop. A panic of a task that
  `leptos::task::spawn_local` or `Server::spawn` started outside the reactive
  scopes in which the adapter runs application code is reported once and ends
  the task, and the runtime goes on.
  A panic in the destructor of the future of a task that
  `leptos::task::spawn_local` started outside those scopes, when the task
  destroys that future after it ended, is reported once as well, and the runtime
  goes on. In 0.8.0 the panic of a task that `leptos::task::spawn_local` or
  `Server::spawn` started unwound out of the task into the ntex runtime.
- Keep a panic in a poll or in the destructor of the body of the request to a
  route of the adapter or to the future of `handle_response_inner`, such as a
  stream that a middleware of the application puts in place of that body, from
  unwinding into the ntex runtime in the cases that the guide
  `src/guide/runtime.rs` lists.
- Contain a panic of a server function or of its server-function middleware in
  the service that `get_server_fn_service` returns, and terminate the HTTP/1
  connection of its request when the body of its response yields an error, as
  the documentation of `get_server_fn_service` says. When a server-function
  middleware returns the answer of that service to a panic, the handler of
  `handle_server_fns_with_context` answers with it as it is, as the
  documentation of that function says. Another request in progress on the same
  worker is answered after such a panic. In 0.8.0 such a panic unwound out of
  `get_server_fn_service`, out of the future of the service or out of the body
  of its response, and an error of that body did not terminate the connection,
  which 0.8.0 did for the responses of the handlers of the adapter. The service
  now wraps the function in the `layer` of each middleware at its first run
  with a request that it can read, not in `get_server_fn_service`.
- Keep a panic in the destructor of a native request inside the root future
  of `RequestRuntime` when the runtime destroys that request on its own
  thread because the last `Request` handle of it was dropped on another
  thread: the root future goes on to its end. In 0.8.0 the panic left the
  root future of the runtime.
- Make no reactive Owner current in a poll of a task that
  `leptos::task::spawn_local` starts, or of a task that `Server::spawn` of
  `NtexServerFnBackend` starts outside the reactive scopes in which the adapter
  runs application code. In 0.8.0 such a task ran under the Owner that was
  current on its thread when it was polled. A future that makes its own Owner
  current when it is polled, as the future of `leptos::task::spawn` does,
  still runs under that Owner.
- Treat each header field set through `ResponseOptions` by one rule of its
  name: its class, which says which responses leave it out, and the way its
  values join the values that the response already has. The section "Header
  fields" of the rustdoc of `ResponseOptions` gives the rule. The changes from
  0.8.0:
  - `Connection`, `Keep-Alive`, `Proxy-Connection`, `TE`, `Trailer`,
    `Transfer-Encoding`, `Upgrade`, `Content-Length` and the fields whose names
    begin with `Sec-WebSocket-` are no longer copied into a response, and the
    first of them in a process is reported once. 0.8.0 merged them into a
    response as it merged the other fields.
  - A static page served from its published file, and the `413` and the
    WebSocket handshake errors of the server-function handlers, also leave out
    the content fields whose names begin with `Content-` and that 0.8.0 did
    not name, such as `Content-MD5`; the `413` and the handshake errors also
    leave out `Content-Disposition`.
  - In a response that carries them, the values set for `Content-Digest`,
    `Repr-Digest`, `Digest`, `Referrer-Policy` and for the content fields
    whose names begin with `Content-` and that 0.8.0 did not name replace the
    values of the response, and each of them is sent. When 0.8.0 merged them,
    it kept only the last value set for the first four, and added the values
    set for the others beside the values of the response.
  - The last value set for `Access-Control-Allow-Origin`,
    `Access-Control-Allow-Credentials`, `Access-Control-Max-Age`,
    `Cross-Origin-Opener-Policy`, `Cross-Origin-Embedder-Policy` and
    `Cross-Origin-Resource-Policy` replaces the values of the response. When
    0.8.0 merged them, it added each value set beside the values of the
    response.
- Declare `StaticRouteGenerator::try_generate` as a function that returns
  `impl Future`; in 0.8.0 it was an `async fn`. The rustdoc of
  `generate_route_list` names the polls and the destruction of this future,
  also before its first poll, in its list of the calls, polls and
  destructions of application code that, as it says, a walk of the
  `generate_route_list*` functions does not overlap.
- Open the request scope of a thread in the adapter itself inside a running
  ntex System, so that an application no longer needs `RequestRuntime`: on a
  System built on `DefaultRuntime`, as `#[ntex::main]` without a runtime
  argument and `#[ntex::test]` build it, the routes of the adapter answer their
  requests and `StaticRouteGenerator::try_generate` publishes its pages. In 0.8.0 such
  a System needed `RequestRuntime`: without it, the handlers of the adapter
  answered the requests that they register in a request scope with `500`,
  and static generation published nothing. The rustdoc of `RequestScope`
  says when the adapter opens and closes such a scope, and what it leaves
  undestroyed when its thread ends with it open; `RequestRuntime` stays optional,
  as its rustdoc says.
- Make the attempt to install the executor of the adapter on `any_spawner`
  when `render_app_async`, `render_app_async_with_context`,
  `render_app_to_stream`, `render_app_to_stream_in_order`,
  `render_app_to_stream_in_order_with_context`,
  `render_app_to_stream_with_context` or
  `render_app_to_stream_with_context_and_replace_blocks` builds its route, as
  `file_and_error_handler*` and `handle_server_fns*` make it when they build
  theirs. The warning about an executor installed outside the adapter, which
  the attempt writes at most once per process when another executor was
  installed first, is written at that point too. In 0.8.0 the routes of the
  `render_app_*` functions made the attempt, and wrote the warning, when they
  answered a request.
- Make the route that `LeptosRoutes::leptos_routes`,
  `LeptosRoutes::leptos_routes_with_context` and `register_leptos_routes`
  register for the path of a server function the route of
  `handle_server_fns_with_context`, as the rustdoc of `LeptosRoutes` says.
  The route that 0.8.0 registered for a path and method of a server function
  took that method alone, held the function registered at that path and
  method when the route was registered, and evaluated the `#[middleware]`
  expressions of the function once, when the route was registered. The route
  now takes every method of its path; a request whose method no function at
  that path takes and that declares no body longer than the payload limit is
  answered with `405` and `Allow`, as the rustdoc of
  `handle_server_fns_with_context` says. The route serves a function that
  `register_explicit` registers at its path after the route was registered,
  whether that function replaces the function of its method at that path or
  adds a method to that path, and it evaluates the `#[middleware]`
  expressions of a function for each request that it dispatches to the
  function.
- Stop evaluating the `#[middleware]` expressions of a server function in the
  route of `handle_server_fns_with_context` for a request that the route
  answers with `500` because no request scope is open on its thread. In 0.8.0
  the route evaluated them before it answered such a request.
- Make `file_and_error_handler`, `file_and_error_handler_with_context`,
  static routes and `site_pkg_dir_service` read their files and stored
  pages through a directory that each of them keeps from a first read, as the
  guide `src/guide/static_routes.rs` says. After the directory at
  `site_root` was renamed, 0.8.0 answered `404` from
  `file_and_error_handler` and `site_pkg_dir_service` for a file of that
  directory that no directory at the path held, and a static route rendered
  its page again, or, when a directory with the page was made at the path,
  read the page of that directory. Below the directory that they read, or
  that a static page is published into, a symlink in the path of a file that
  they serve, or of the directory of the page, is followed as the rustdoc of
  `Directory::below` in `src/fs_boundary.rs` gives; 0.8.0 resolved the target
  of such a symlink through the paths then on disk, and followed it when that
  gave a path below the canonical path of that directory.
- Publish static pages and install a `StaticRoutePolicy` into the directory
  that the guide `src/guide/static_routes.rs` names for `site_root`; a
  publication under a policy requires the directory that
  its policy was installed in. After the directory at `site_root` was
  renamed and another made at the path, or the root symlink was re-pointed,
  0.8.0 published without a policy and installed a policy into the
  directory then at the path, and refused publication under a policy with
  `StaticStorageError::UnsupportedRoot`; after the directory was removed,
  0.8.0 made it again and published there without a policy or installed a
  policy there, and a publication without a policy or an installation
  into the kept directory now fails. After the root symlink was
  re-pointed, 0.8.0 also started generating without the policy bound for
  the root before.
  `StaticRoutePolicy::open` now refuses with
  `StaticPolicyError::AlreadyStarted` a policy for a `site_root` that did
  not exist, or that was spelled through a directory that did not exist
  and `..`, when a cache miss or `try_generate` of the same process started
  generating into it (the rustdoc of `StaticRoutePolicy::open` says for how
  long); 0.8.0 bound it, and for such a spelling it also rendered the page
  without the policy bound before for the directory that the spelling names.
  A cache miss or a page of `try_generate` whose `site_root` cannot be
  resolved because it is below a regular file or below a directory that the
  process cannot search fails before its page renders; 0.8.0 rendered the
  page.
- Answer a request in `file_and_error_handler`,
  `file_and_error_handler_with_context` and `site_pkg_dir_service` with `500`
  and an empty body when the guide `src/guide/static_routes.rs` gives it
  for a failed read of a file, and report the failure as
  `file <path> could not be served from <directory>: <error>`; a read whose
  blocking task panicked gives the error `file lookup did not complete: its
  blocking task panicked or its thread pool stopped`. 0.8.0 answered a `GET`
  or `HEAD` request for a file whose mode is `000`, for a file in a directory
  whose mode is `000`, for a file of a served directory in a directory whose
  mode is `000`, and a request whose lookup task panicked, as a request for a
  path without a file: `file_and_error_handler*` rendered the shell and
  `site_pkg_dir_service` answered `404`. For a request with
  `Accept-Encoding: br, gzip`, 0.8.0 served the `gzip` file in place of a
  `br` file whose mode is `000`. Of these lookups, 0.8.0 reported only one
  whose task did not complete, as `static asset open task: blocking task
  failed: <error>` or `file fallback open task: blocking task failed:
  <error>`.
- Answer a `GET` or `HEAD` request for a page of a static route with `500`
  and an empty body, without rendering the page, when, at the read of the
  stored page that the request makes before a render, the HTML of the
  stored page, the metadata record of that page, the
  `.leptos-static-publish.lock` of its directory or that directory has the
  mode `000`, and when the blocking task of that read panics. 0.8.0
  answered each of these requests as a cache miss.
- Give `Cache-Control: no-store` to each refusal that the adapter builds in
  place of the response of a page, of a server function or of a stored file,
  and leave out of it the `Cache-Control` and `Expires` set through
  `ResponseOptions`. 0.8.0 set no `Cache-Control` of its own on a response,
  and sent the `Cache-Control` and `Expires` set through `ResponseOptions`
  with the `413` and the WebSocket handshake errors of the server-function
  handlers and with the `406` of `file_and_error_handler_with_context`. The
  section "Header fields" of the rustdoc of `ResponseOptions` gives which of
  these responses take the other fields set there.
- Return `Ok` from `StaticRoutePolicy::configure_routes` and
  `StaticRoutePolicy::configure_generator` for the handle that is bound for
  the site root, and `StaticPolicyError::ConflictingPolicy` for another
  handle, also after the runtime has started generating into that root; the
  rustdoc of `configure_routes` gives the outcomes. In 0.8.0,
  `configure_routes` and `StaticRouteGenerator::with_static_policy` returned
  `StaticPolicyError::AlreadyStarted` for both handles once the runtime had
  started generating into the root.
- Render and count once a page that the prerendered parameters of a static
  route resolve to more than once, such as with `page = [1, 1]`, as the
  rustdoc of `StaticRouteGenerator::try_generate` gives. In 0.8.0,
  `try_generate` rendered and counted the page once for each such path.
- Send the `filename*` of the `Content-Disposition` of a stored file whose
  name is not ASCII as ntex-files 4.8 encodes it: for `é-=@.txt`,
  `UTF-8''%C3%A9-%3D%40.txt`. With 0.8.0 and ntex-files =3.2, it was
  `UTF-8''%C3%A9%2D=@.txt`.
- Split a UTF-8 line of `If-Match` or `If-None-Match` of a request for a
  stored file at each comma that an even number of the double quotes of
  the line precedes, as ntex-files 4.8 reads it: `"a,b", "e"` is the tags
  `a,b` and `e`, and `"x, "e"` no tag. With 0.8.0 and ntex-files =3.2, both
  were the tag `e`.
- Point the warning about an executor installed outside the adapter, which
  still starts with
  `leptos_ntex_unofficial: an async executor was installed outside`, to the
  rustdoc of `try_init_executor` for what follows from another executor. In
  0.8.0, it ended by pointing to the docs of `Request` for cross-thread-drop
  caveats.
- Leave unread, in the route of `handle_server_fns` and
  `handle_server_fns_with_context`, the body that the HTTP/2 service of
  ntex 4.13 makes for a request (`Payload::H2`) when the route gives the
  request the `400` or the `405` that the rustdoc of
  `handle_server_fns_with_context` names for a request with no server
  function at its path and its method: the route drops that body without
  a poll of it. The rustdoc of `LeptosServerFnConfig::payload_limit` gives
  what the routes do with each body. 0.8.0 read the body of such a
  request, whichever service had made it, as far as the payload limit
  before the route gave either answer.
- In a dispatch of a server function by the handlers of this crate, build
  the channel that cancels the tasks of `NtexServerFnBackend::spawn` only
  when such a task waits for it or `try_into_websocket` of `NtexRequest`
  prepares a connection for the handshake. 0.8.0 built it at the start of
  each such dispatch.
- On Unix, take the stored spelling of a name for the keys of the pages of
  one `try_generate` call from a listing of its directory kept in that
  call, when that listing gives the name as requested and a lookup in the
  directory tells the ASCII case of the name apart. A call keeps a listing
  only for such a name, and only while the names it keeps fit a fixed
  room. 0.8.0 listed the
  directory of a page twice at each page. The rustdoc of `stored_entry_name`
  in `src/platform.rs` gives the rule.
- Read a stored page in the site root through the site root that the
  route keeps open, and lock the publication lock file that an earlier
  read of the directory kept open; the guide on static routes says which
  files a process keeps and what it observes when one is removed or
  replaced. 0.8.0 opened the site root and that lock file at each read.
- Open an entry that is not a regular file at the name of a lock or control
  file of static pages before refusing it, when that open succeeds. 0.8.0
  did not open an entry that a lookup of its name found not to be a regular
  file.
- Depend on `cap-fs-ext` 4.0.3, through which the adapter opens a lock or
  control file of static pages and a file that a route serves without
  following a symlink at their name.

### Removed

- Remove `StaticRouteGenerator::generate`. It reported the failures of static
  generation instead of returning them and returned as it did after a
  success, including when static generation ran without a request scope and
  published nothing. A call to `generate` no longer compiles. Migration:
  replace `generator.generate(&options).await` with
  `generator.try_generate(&options).await` and handle the returned `Result`.
- Remove the build script that selected the `ntex-rt::Runner` signature of
  `RequestRuntime` at compile time, its build dependency on `ntex-rt`, and the
  unit-returning implementation it chose for releases such as `ntex-rt`
  =3.15.7, which declared `Runner::block_on` without a return value.
  `RequestRuntime` implements `block_on` as `ntex-rt` 4.12.1 declares it,
  returning `Result<(), Box<dyn Any + Send>>`.
- Remove the `docsrs` documentation configuration: the crate attribute
  `#![cfg_attr(docsrs, feature(doc_cfg))]` and the `rustdoc-args` of
  `[package.metadata.docs.rs]`. docs.rs still documents all features. In
  0.8.0, the docs.rs build enabled the nightly feature `doc_cfg`.

## [0.8.0] - 2026-09-13

### Breaking

- Replace `Request`'s `Deref`/`DerefMut` access with scoped `with` callbacks.
  Native requests belong to an origin-thread scope; transferable handles no
  longer own a `SendWrapper<HttpRequest>`. Access after scope closure or on
  another thread returns `RequestAccessError`. Handle clones cannot extend
  native lifetime beyond scope shutdown.
- Require an active request scope when creating request contexts. Wrap the
  application's ntex runner in `RequestRuntime::new(DefaultRuntime)` for both
  Neon and Tokio, or use an explicit `RequestScope` for manual embedding.
  `Request::new` and `into_inner` retain their signatures; `try_new` and
  `try_into_inner` expose access failures without panicking. Explicitly extracted
  native requests remain the application's responsibility. Handlers registered
  without a scope report the misconfiguration once at registration and answer
  every affected request with `500` instead of panicking the worker.

### Added

- Support both unit-returning and panic-result `ntex-rt::Runner` APIs in
  `RequestRuntime`, selecting the resolved signature during compilation.
- Add opt-in `StaticRoutePolicy` with persisted logical storage budgets for
  cooperating processes and shared process-local render, regeneration-stream
  and waiter permits. Refuse new work without evicting existing artifacts; keep
  render permits through actual blocking publication and resume coalesced ISR
  work when a render slot becomes available. Policy installation currently
  requires Unix; default operation remains unlimited. Managed publications wait
  for one another at the root lock instead of failing with `Busy`; the site
  inventory is cached and kept exact across publications, with a publication
  generation in the control record retiring stale caches of cooperating
  processes. Capacity refusals answer `503`; configuration faults such as an
  unbound publisher, a mismatched policy or an unsupported root answer `500`.
  The policy opens inline where no ntex System is running, and a site root
  below a search-only ancestor directory is supported.
- Bind policies per site root: listings created with `NtexRouteListing::new`
  and generators created with `StaticRouteGenerator::new` share one process
  runtime, so a policy bound through either side governs both and startup and
  request renders of one path share one generation. Late binding fails once
  that root has started generating rather than once a handler is registered.
- Add `StaticRouteGenerator::try_generate` with completed-path counts and typed
  partial failures, and demonstrate opt-in policy setup in `isr_startup`.

### Fixed

- Key static generation work by the replaceable publication directory entry
  instead of a final symlink target or the raw requested spelling. Native
  aliases of one existing or missing entry share one generation and one
  regeneration subscription across replacement; distinct symlinks to one
  target, including hard-linked symlink entries, stay independent.
- Keep static generation work stable when publication creates a relative root,
  including missing parent components and parent-directory aliases.
- Distinguish absent static metadata from dangling metadata or directory links,
  including links whose targets exceed filesystem name limits.
  Regenerate damaged metadata or report an error instead of serving a guessed
  plain-file status; retain valid internal links. An ordinary file occupying
  the metadata directory name is a damaged deployment that is never replaced.
- Retain the generation owner before invoking regeneration factories, so a
  later factory panic cannot clean up values still used by earlier streams.

- Refresh static rendering callbacks when a cache miss starts a new generation,
  while retaining one regeneration subscription and its original reactive scope.
  Admit new waiters atomically with abandonment and subscription completion, so
  they do not receive an earlier generation's cancellation error.
- Preserve application response headers, including repeated cookies, on rejected
  WebSocket handshakes, payload overflows detected during dispatch, and static
  file negotiation failures. Handshake and payload errors keep the adapter's
  status and metadata for the actual error response.
- Complete HEAD response bodies without polling their producers, preserving the
  body size, owner lifetime and subsequent requests on the connection,
  including streamed SSR routes whose deferred fragments no longer render.
- Strip `Content-Digest`, `Repr-Digest` and `Digest` with the other
  representation fields from adapter-generated error responses, and merge
  single-valued fields such as `Content-Location`, `Retry-After` and
  `Strict-Transport-Security` by replacement; the fields the adapter owns are
  checked against its merge rules by a spec.
- Accept empty elements around offered WebSocket subprotocols and validate
  unique tokens across repeated fields. Ignore invalid configured subprotocols
  when matching client offers, including empty strings.
- Copy complete incoming WebSocket message payloads out of transport buffers so
  retained messages do not pin larger allocations.
- Keep the request's reactive scope active during pending SSR setup, deferred
  work, streamed response polling and user-stream destruction. Apply the same
  scope to server-function dispatch/output, request-owned background work and
  static generation, including cancellation of startup parameter resolution,
  while preserving the caller's owner and cleanup ordering.
- Store static response metadata as `.leptos-static-metadata/<HTML filename>`
  beside every HTML artifact, so metadata entries share the HTML entry's
  filename limits and case/Unicode equivalence. HTML without a metadata entry
  is served as a plain file of an older publisher; a damaged entry or
  directory is regenerated or reported, never guessed.
- Reuse verified HTML/metadata pairs across cache hits: the digest and
  metadata are checked once per pair identity and again only after the files
  change, so a hit no longer hashes the whole body per request.
- Open lock and control entries through one helper that never follows
  symlinks, refuses directories, FIFOs and hard-linked inodes, and ends the
  lease explicitly, for the per-directory publication and scratch locks as
  well as the policy control record.
- Sync published directories through a readable handle: cap-std holds
  directories as `O_PATH` descriptors on Linux, which `fsync` rejects with
  `EBADF`, so every static publication failed there with 500.
- Coordinate static publication through case and Unicode path aliases with a
  per-directory commit lock. Keep rendering and temporary-file preparation
  outside that lock, and validate pinned reader snapshots after releasing it.
- Omit redundant `Content-Language` metadata from static `304` responses and
  `206` responses to `If-Range`, while preserving required `Content-Location`.
- Preserve an explicitly selected static `Content-Type`, including its
  parameters, when serving generated files and applying HTTP preconditions.
- Serve verified HTML/metadata pairs without a deployed lock file, including
  on read-only storage; recheck for a concurrent publisher before accepting a
  lockless snapshot.
- Buffer static metadata reads, open served files through one cached root
  capability instead of resolving the root and file paths per request, project
  the request only when conditional or range headers are present, and compute
  digests before taking the publication lock.
- Preserve repeated response header values when replacing an existing list
  field, including all `Cache-Control` directives. Continue appending cookies.
- Clean up Leptos owners on cancellation, panic and stream completion, after
  user futures and streams have been dropped. Restore the caller's current
  owner on every poll and drop. Keep contexts alive for server-function output
  and cancel pending WebSocket work when ntex detects the disconnect.
- Preserve the public tuple fields of `NtexRequest` and `NtexServerResponse`
  exposed by 0.7.1.
- Honor the configured methods of static route listings.
- Persist static response status and headers with a verified HTML digest;
  coordinate publication and reads across cooperating processes and path
  aliases. Share on-demand generation and regeneration per route listing.
- Preserve the captured reactive scope of static regeneration tasks and
  subscriptions during polling and destruction, including values supplied by
  `additional_context`. Drop pending work before releasing its captured owner.
- Use bounded temporary filenames for static publication so valid long HTML
  and metadata filenames are not rejected by the temporary suffix.
- Use capability-relative file operations and exclusively created temporary
  files. Reject non-regular files before serving, and retain only owned
  temporary files for cleanup.
- Honor `identity` quality values and `Vary` for precompressed assets. Correct
  conditional and range handling at the `ntex-files` boundary, including HEAD,
  `If-Range`, precondition ordering and empty representations. Apply ranges only
  to otherwise successful GET responses with status 200; a captured 201 remains
  a full 201 response. Conditional/range requests preserve captured redirects
  without range artifacts.
- Bound WebSocket I/O work with one connection pump, apply the configured
  message limit to the codec, and validate handshake and frame fields before
  ntex discards them. Preserve valid fragmentation, UTF-8 and offered
  subprotocol negotiation. Successful upgrades have no transfer encoding.
- Finish the WebSocket close handshake: after sending a Close frame the
  server drains what the peer still sends, bounded by a one-second wait,
  before shutting the transport down, so an oversized frame in flight no
  longer turns the close into a reset that overtakes the Close frame.
- Consume the request body, within the payload limit, before the server
  function catch-all answers `400` for an unknown endpoint or `405` for a
  wrong method, so the connection closes in order and the client can read
  the response instead of a reset.
- Terminate HTTP/1 connections on a response-body error before ntex can insert a
  second HTTP response into the original body. This is a containment workaround
  for the dependency's error path. HTTP/2 retains native stream-error handling;
  streaming commit semantics are unchanged.
- Remove the unused LRU dependency and refresh the whole lockfile: ntex 3.12.3
  with ntex-net 3.15.0, which carries the io-uring body fix for
  ntex-rs/ntex#932, leptos 0.8.20 and leptos_router 0.8.15.

### Changed

- Depend on `ntex-rt` 3.15.4 or newer directly, so `StaticRoutePolicy::open`
  can detect a running ntex System; every supported `ntex` already resolves to
  it, and the build script keeps selecting the Runner signature at compile time.
- Restructure unit and request/API specs around explicit characteristics;
  add controlled lifecycle, publication, flow-control and wire regressions.
- Pin CI actions, restrict workflow permissions, and exercise all eight feature
  combinations on MSRV and stable. A separate job resolves the newest
  dependencies to build and test the panic-result `ntex-rt` Runner signature.
  MCP development wrappers now require an explicitly installed executable
  before retrieving credentials.
- Document thread-affinity, process-wide registries, static deployment files,
  streaming response limits and remaining upstream restrictions.
- Clarify that HTTP input overflow becomes `413` only when observed before the
  dispatcher returns its response. Later lazy input errors remain stream errors,
  including before any response bytes reach the client; cover all three timing
  stages with real HTTP/1 connections. This corrects the earlier unconditional
  `413` description without buffering streaming requests.
- Add an `isr_startup` example and process-isolated restart regressions for
  `StaticRouteGenerator::generate`: a fresh serving process recreates its
  subscription and publishes updated body, status and repeated headers after a
  regeneration signal. Separately verify complete artifacts on read-only storage
  without installing subscriptions. The example's `--prebuilt` option skips
  startup generation; it does not disable the adapter's on-demand rendering.

### Removed

- `LEPTOS_STATIC_HEADERS_CACHE_SIZE` is no longer read and has no effect. The
  in-memory static response cache has been replaced by durable per-file metadata
  stored with the generated HTML. Default operation remains unlimited and never
  evicts artifacts; use an explicit `StaticRoutePolicy` or deployment quotas.


## [0.7.1] - 2026-06-21

### Fixed

- The `docs.rs` build no longer fails on current nightly toolchains. The crate
  gated its documentation cfg badges behind `#![feature(doc_auto_cfg)]`, which
  was removed in Rust 1.92 and folded into `doc_cfg` (RFC 3631); the gate is now
  `#![feature(doc_cfg)]`. Only the `docsrs` documentation build is affected — the
  library itself builds on stable as before.

## [0.7.0] - 2026-06-20

### Security

- The same-origin redirect guard now rejects a backslash-prefixed `Location` /
  `Referer` such as `/\evil.example`. Browsers fold `\` to `/` in HTTP(S) URLs,
  so a `Location: /\host` resolves as the protocol-relative cross-origin
  `//host`; it previously passed the origin-relative fast path (which rejected
  only `//host`) and could be echoed as a cross-origin redirect target. Both
  forms are now rejected.

### Fixed

- `SsrMode::Static` generation no longer caches a render that resolved to **any**
  error status to disk — previously only a `404` was skipped, so a route that set
  `500` (or any other non-404 error) during render was written to disk and then
  served from that stale snapshot indefinitely, even after the cause cleared. The
  skip predicate (`was_404` → `was_error_status`) now covers every `4xx`/`5xx`,
  matching `leptos_router`'s documented "404, 500, etc." contract. This is a
  deliberate divergence from the upstream `leptos_axum` / `leptos_actix`
  adapters, whose callbacks check only `== NOT_FOUND`.
- A `SsrMode::Static` cache hit no longer lets a captured `ResponseOptions`
  snapshot overwrite the body-framing headers (`Content-Length`, `Content-Type`,
  `Content-Encoding`, `Transfer-Encoding`, `Content-Range`, `Accept-Ranges`,
  `ETag`, `Last-Modified`) that `NamedFile` derives from the on-disk file. A
  stale or component-set `Content-Length` could otherwise replace the
  authoritative one and desync the framing from the served body; the app's status
  and non-framing headers (cookies, `Cache-Control`, custom `x-*`) still apply.
- `Accept: text/html` with a malformed quality value — negative, `> 1`, or
  non-finite (`NaN`/`inf`) — is now treated as **accepting** HTML rather than
  refusing it, consistent with the `Accept-Encoding` parser's "malformed `q` →
  field default" policy; only a valid `q=0` is honoured as a refusal. Both
  parsers now share one RFC 9110 §12.4.2 qvalue helper, so they can no longer
  disagree on how a bad `q` is treated.
- The `Content-Length` payload preflight now rejects a **present but malformed**
  declaration — non-numeric, or a number larger than `usize` can hold — up-front
  with `413`, instead of treating it as "no declaration" and deferring the
  rejection to body collection. An absent header is still passed through (the
  streaming limit check bounds an unknown-length body).
- The `inventory`-based automatic registration of server functions now
  de-duplicates on `(path, method)` exactly like `register_explicit`, so two
  `inventory` entries colliding on the same path and method no longer accumulate
  duplicate `server_fn_paths()` rows or duplicate route registrations (a later
  `register_explicit` previously replaced only the first slot, orphaning the
  rest).
- `to_ntex_path` route conversion no longer mishandles two degenerate segment
  shapes: a leaked `OptionalParam` (one that bypassed optional-expansion) now
  degrades to a matchable `{name}` param instead of being silently dropped (which
  produced a wrong-but-live route such as `/users/` for `/users/{id}`), and the
  segment separator no longer depends on the name being non-empty (an empty
  `Param` / `Splat` name no longer glues a separator-less `{}` / `{}*` onto the
  previous segment). The same structural gap exists in the upstream `leptos_axum`
  / `leptos_actix` path converters.
- HTML-form server-function **error** responses now keep their error status when
  an unsafe redirect is stripped. The same-origin guard added in 0.6.0
  downgraded a stripped redirect to `200 OK`, but `server_fn` rewrites an
  erroring form post into a `302` back to the (here cross-origin) `Referer` with
  the error encoded in the query — so stripping that `Location` silently turned a
  `500` into a `200`, reporting a failed server function as success. The
  dispatcher now restores `500 Internal Server Error` when the response carries
  `SERVER_FN_ERROR_HEADER`; a genuinely successful form redirect still downgrades
  to `200`.
- A server function reached with a loose `text/html` `Accept` that the strict
  parser refuses (e.g. `Accept: text/html;q=0`) no longer leaks a **cross-origin**
  `Referer` as a redirect `Location`. `server_fn`'s form-redirect fallback fires
  on a loose `contains("text/html")`, so even such a client triggers it and the
  fallback echoes the `Referer`; the same-origin guard strips any cross-origin
  target (and preserves a `500` on the error path rather than promoting it to
  `200`). A **same-origin** form redirect is deliberately left intact, matching
  `leptos_axum` / `leptos_actix`: the fallback is driven solely by `req.accepts()`,
  which user middleware shares, so suppressing only the fallback at the adapter
  layer cannot be done without corrupting a middleware's own redirect — the real
  fix belongs upstream (tightening `server_fn`'s loose `Accept` check).
- Excluding `/` from a routeless application via
  `generate_route_list_with_exclusions*` no longer leaves an active synthetic
  `GET /`. The fallback `/` route synthesized when an app declares no routes
  bypassed the exclusion filter, so a custom root handler mounted at the excluded
  path was shadowed by Leptos's `GET /`. The synthetic fallback is now built
  first and the exclusion filter is applied unconditionally. The same gap exists
  in the upstream `leptos_axum` / `leptos_actix` adapters.
- Server-function WebSocket **text** frames are now validated as UTF-8
  (RFC 6455 §8.1); an invalid payload fails the connection with close code `1007`
  (`Invalid frame payload data`). ntex's `Frame::Text` exposes raw bytes without
  checking, so invalid UTF-8 previously reached server-function decoding instead
  of being rejected at the WebSocket protocol boundary. Unfragmented frames and
  reassembled fragmented messages are both validated — the full reassembled
  buffer, so a multi-byte character split across fragments is accepted, not
  spuriously rejected.
- The server-function WebSocket bridge no longer puts the reserved close code
  `1006` on the wire. The outbound send-failure teardown built a `Close` frame
  with `CloseCode::Abnormal` (1006), which RFC 6455 §7.4.1 reserves for local
  reporting and forbids in a `Close` control frame; it now sends
  `CloseCode::Error` (1011).

## [0.6.0] - 2026-06-10

### Security

- The initial buffer reserved for collecting a request body is now capped at
  64 KiB. The declared `Content-Length` is client-controlled: previously any
  in-limit declaration was reserved up-front in full, so N parallel
  connections each declaring a large body and then trickling bytes could
  reserve N × limit of memory before sending a single payload byte. The
  buffer still grows on demand as real chunks arrive, so honest large uploads
  pay only amortized reallocation — the payload limit itself is unchanged.
- The HTML-form server-function referrer fallback now enforces its documented
  same-origin policy regardless of the request's `Accept` header. The
  same-origin check was previously gated on the strict `Accept` parser, but
  `server_fn`'s own form-redirect fallback uses a loose
  `contains("text/html")` test and can inject the raw `Referer` (or a rewritten
  error URL) as `Location` for `Accept` shapes the strict parser rejects (e.g.
  `text/html;q=0`). The dispatcher now strips any server-fn `Location` that does
  not resolve to the current origin (downgrading the redirect to `200`), closing
  the cross-origin redirect gap for non-browser callers. Application redirects
  via `redirect()` / `ResponseOptions` are applied afterwards and are
  unaffected.

### Fixed

- `SsrMode::Static` on-demand regeneration now serves the freshly written
  `.html` and its captured status/headers as one paired snapshot, opened and
  read under the same per-file write stripe the writer holds. Previously the
  regeneration branch applied the **request-local** `ResponseOptions` to a
  file that was re-opened separately, so under concurrent first requests to
  an ungenerated path a neighbour's freshly written body could ship under
  this request's headers (e.g. a `x-`/`Link`/CSP header contradicting the
  body it describes). The same race exists in the upstream `leptos_axum` /
  `leptos_actix` regeneration paths and was reported as
  leptos-rs/leptos#4772. **Known trade-off:** if the cached header entry is
  evicted between the write and the paired re-open, the body is served with
  default headers — a consistent pair beats a complete-but-mismatched one.
- Precompressed asset selection (`.br`/`.gz` siblings) now honours
  `Accept-Encoding` q-weights: `Accept-Encoding: gzip;q=1, br;q=0.1` now
  serves the gzip sibling. Previously brotli won whenever it was acceptable
  at all, regardless of the client's declared preference (brotli still wins
  exact q-ties). A malformed q-value — outside the RFC 9110 `0..=1` range,
  or non-numeric/non-finite — is ignored and that encoding's weight falls
  back to `1.0`.
- `SsrMode::Static`/dynamic routes registered with a `*splat` (catch-all)
  segment now match **nested** URLs. `generate_route_list` emitted the
  actix-style `{name:.*}` for splats, which matches only a single segment in
  ntex-router, so nested paths under any wildcard route silently fell through to
  the router fallback (`404`/file handler). Splat segments now use ntex's
  cross-segment tail pattern `{name}*`.
- The server-function WebSocket bridge no longer leaks its bridge task, both
  mpsc channels, and the socket on every closed connection. The outbound bridge
  parked on the server-fn output while holding a clone of the input sender and
  never observed the peer disconnect, so a request/response server fn (one that
  waits for input) and the bridge waited on each other forever — unbounded
  memory growth under connection churn. The bridge now selects on
  `WsSink::on_disconnect()` and releases the sender on disconnect.
- `register_explicit::<T>()` is now idempotent per `(path, method)`: a repeated
  or explicit registration replaces the existing entry instead of appending a
  duplicate, matching the reference `server_fn` registries. Previously, on
  native targets where `inventory` already populated the map, an explicit
  registration was dead (first match won) and `server_fn_paths()` reported
  duplicates.
- Invalid `Location`/`Content-Type` values passed to the server-fn response
  layer are now logged (via `tracing` when enabled, else `eprintln!`) before
  being skipped, instead of silently no-op'ing — and the static-route serve path
  no longer returns an undiagnosable bare `500`/`404` when a `spawn_blocking`
  file task fails.

### Changed

- The declared minimum `ntex` version is now `3.9.6` (was `3.7.2`). The crate
  is only built and tested against `3.9.x`, and `3.7.2` no longer compiles
  against the current semver-compatible `ntex-io`/`ntex-bytes`, so the old lower
  bound advertised support that did not build.

### Performance

- The `site_root` realpath is now resolved once per file-serving handler and
  cached, instead of re-`canonicalize`-ing the whole root on every asset
  request (the per-request target canonicalization that enforces the
  symlink-escape guard is unchanged). Static-route cache hits read the captured
  headers under a shared lock with `peek` (no global exclusive lock per hit) and
  without re-allocating the cache key, and pair the file body with its headers
  under the per-file write stripe so a concurrent regeneration cannot serve a
  body and headers from two different renders.
- Incoming server-function stream chunks and unfragmented WebSocket frames are
  bridged from ntex `Bytes` into `bytes::Bytes` with `from_owner` (zero-copy)
  instead of `copy_from_slice`.

## [0.5.0] - 2026-06-08

### Security

- Bounded the per-process static-route header/status cache (`STATIC_HEADERS`)
  with an LRU (default 1024 entries, override via the
  `LEPTOS_STATIC_HEADERS_CACHE_SIZE` environment variable). A `SsrMode::Static`
  route with a `Param`/`Splat` segment previously inserted a permanent entry
  per distinct path served, so a wildcard static route under high-cardinality
  or adversarial traffic grew the map without bound. Mirrors the bounded
  `lru::LruCache` adopted by `leptos_axum`. **Trade-off:** once an entry is
  evicted, the still-on-disk `.html` is served as a bare `200 OK` with its
  captured custom status/headers dropped and not repopulated (regeneration only
  runs when the file is absent) — large pre-generated sites that exceed the
  cache size should raise `LEPTOS_STATIC_HEADERS_CACHE_SIZE`.

### Added

- `LEPTOS_STATIC_HEADERS_CACHE_SIZE` environment variable to size the
  static-route header cache.

### Fixed

- The file fallback (`file_and_error_handler`) and `site_pkg_dir_service` now
  serve **nested** (multi-segment) paths. ntex's `{name:.*}` route segment
  matches only a single path segment, so the actix-derived `/{tail:.*}` tail
  pattern silently returned `404` for every multi-segment request —
  `/assets/app.css`, wasm-bindgen `pkg/snippets/.../*.js`, and client-routed
  deep links — before the handler ever ran. The crate-internal
  `site_pkg_dir_service` route now uses ntex's cross-segment tail pattern
  `/{tail}*`. **Action required:** update your own catch-all registration from
  `.route("/{tail:.*}", file_and_error_handler(...))` to
  `.route("/{tail}*", ...)`; likewise `handle_server_fns` if any server-function
  endpoint contains a slash.
- The file fallback (`safe_subpath`) and the `SsrMode::Static` path resolver
  (`static_path`) no longer reject the RFC 8615 `/.well-known/` prefix, so ACME
  challenges and `security.txt` can be served. The dotfile guard still hides
  `.env`, `.htaccess`, `..` traversal, NUL bytes, and dotfiles nested *inside*
  `.well-known` (e.g. `/.well-known/.secret`) — only the exact `.well-known`
  segment is exempt, so the security posture for ordinary dotfiles is unchanged.
- The reactive `Owner` for a streaming SSR response is now cleaned up when the
  client disconnects mid-response, not only on full stream drain — the previous
  trailing-stream-item cleanup leaked the owner (and everything it held) on
  early disconnect. Implemented as a local `Drop`-based stopgap over
  `leptos_integration_utils` 0.8.8's `from_app`, with a thread-affinity guard
  (the reactive teardown runs only on the body's origin thread; an off-thread
  drop leaks instead of risking a cross-thread cleanup panic, mirroring the
  `Request` wrapper). Tracks leptos-rs/leptos#4739; removed once upstream ships
  the `Drop`-based cleanup.
- `redirect()` and server-function content negotiation now parse the `Accept`
  header with the `mime` crate instead of a `contains("text/html")` substring
  test, so `text/html;q=0` (explicit refusal) and unrelated ranges that merely
  contain the substring (e.g. `application/x-text/html-fake`) are no longer
  treated as accepting HTML. **Behaviour change:** `Accept: text/html;q=0` now
  takes the non-HTML path. Mirrors the same fix in `leptos_axum` / `leptos_actix`.
- `SsrMode::Static` 404 responses set the `404` status explicitly on the
  rendered-error path rather than relying on the captured `ResponseOptions` to
  carry it (an app-set status still overrides). Defensive — already correct in
  practice.
- The default `Content-Type` header is no longer set via
  `HeaderValue::from_str(..).unwrap()`: a content type that is not a valid
  header value (e.g. an embedded NUL byte) is now skipped with a warning instead
  of panicking the worker. The sole in-crate caller passes a literal, so this is
  defensive, but it removes the foot-gun and mirrors the same hardening in
  `leptos_actix` / `leptos_axum` (leptos-rs/leptos#4755).
- `SsrMode::Static` pages are now written to disk atomically — to a sibling
  temp file, then `rename`d over the target — instead of an in-place `fs::write`
  that truncates first. A crash or a concurrent reader mid-write could otherwise
  observe a truncated or empty `.html`, which the serve path (checking only that
  the file exists, not that it is intact) would then serve. Mirrors the
  atomic-write fix in `leptos_actix` / `leptos_axum`; upstream adds a
  `leptos_integration_utils::write_file_atomic` for this (leptos-rs/leptos#4755),
  not yet in the published 0.8.8, so this ships as a local equivalent. The temp
  file is removed on any failure or panic (an RAII guard), and concurrent
  regenerations of the *same* path are serialized by a fixed, bounded set of
  striped locks — so two concurrent regenerations of a path can't persist a
  mismatched file/header pair, without reintroducing a per-path map that could
  grow without bound.
- An unknown future `SsrMode` variant reaching the dispatch catch-all is now
  served as a logged `500 Internal Server Error` instead of being silently
  rendered as out-of-order. **Behaviour change:** a route whose SSR mode this
  integration cannot render now fails loud rather than degrading to the
  out-of-order streamer. No current mode is affected —
  `OutOfOrder`/`InOrder`/`Async`/`PartiallyBlocked`/`Static` all have dedicated
  handling; only a variant added by a future `leptos_router` would hit this.
  Mirrors `leptos_actix` (leptos-rs/leptos#4755).

### Changed

- Refreshed the dependency lockfile within the existing semver ranges (no
  `Cargo.toml` constraint changes). Most notably the ntex runtime stack moves
  `ntex` 3.7.2 → 3.9.6 (with `ntex-bytes`, `ntex-io`, `ntex-h2`, `ntex-net`,
  `ntex-rt`, `ntex-tls`, `ntex-util` bumped in step), alongside patch updates
  across the transitive tree. The leptos stack and the deliberately pinned
  `leptos_integration_utils` 0.8.8 are unchanged.

## [0.4.2] - 2026-05-30

### Fixed

- `SsrMode::Static` routes returned `500 Internal Server Error` on the first
  request to a path that had not been pre-generated by
  `StaticRouteGenerator::generate`. On a successful render
  `ResolvedStaticPath::build` writes the page to disk and returns no in-memory
  body, so the on-demand regeneration branch now re-opens the freshly written
  file instead of falling through to a 500. Requests served from an
  already-generated file were unaffected. Mirrors `leptos_axum` (`ServeDir`)
  and `leptos_actix` (`NamedFile::open`).
- `redirect()` panicked instead of degrading when given a target that is not a
  valid HTTP header value — a path carrying `CR`, `LF`, `NUL`, or other
  control bytes, reachable from app/request-influenced redirect targets such
  as `<Redirect>` or a `?next=` parameter. It now logs and returns without
  setting `Location` or changing the status, matching the conservative
  `NtexServerResponse::redirect` sibling. This is not a header-injection fix:
  `HeaderValue::from_str` already rejected those bytes; the defect was that the
  rejection became a panic. The same `.expect()` lives in the upstream
  `leptos_axum` / `leptos_actix` `redirect()` helpers and was reported as
  leptos-rs/leptos#4749.

## [0.4.1] - 2026-04-25

### Fixed

- Treat `Cache-Control`, `Expires`, and `Content-Disposition` as
  singleton response headers when applying `ResponseOptions`, so user
  overrides replace existing file/response values instead of appending
  ambiguous duplicates.

### Added

- Regression tests for protocol-relative and scheme-mismatched server-fn
  `Referer` fallback handling.
- Regression test for singleton replacement of `Cache-Control`, `Expires`,
  and `Content-Disposition`.
- README guidance for deployments behind reverse proxies: strip
  client-supplied `Forwarded` / `X-Forwarded-*` headers and set trusted
  values at the proxy before requests reach ntex.

### Changed

- Static file handling now parses `Accept-Encoding` once per request and
  reuses the canonical static root while checking precompressed siblings.

## [0.4.0] - 2026-04-24

### Breaking

- `site_pkg_dir_service(options)` now returns an ntex `Scope<Err>` backed
  by `ntex_files::NamedFile` handlers instead of returning
  `ntex_files::Files<Err>` directly. Normal `.service(...)` usage keeps
  working, but code that configured the returned `Files` value or named
  its concrete type must be updated.
- `handle_server_fns()` now returns `405 Method Not Allowed` with an
  `Allow` header when a server-function path exists but the request uses
  the wrong method. Unknown server-function paths still return the
  migration-oriented 400 diagnostic.
- `ResponseOptions` header merging now replaces singleton/framing headers
  such as `Location`, `Content-Type`, `Content-Length`, `ETag`, and
  `Content-Encoding`; repeatable headers such as `Set-Cookie` still
  append.

### Security

- Hardened custom static path resolution against percent-encoded separator
  tricks such as `%2F.env`, backslash smuggling, dotfiles, NUL bytes,
  parent segments, absolute-path replacement, and symlink escape.
- HTML form referrer fallback for server functions now only redirects to
  relative or same-origin referrers, including when the underlying
  `server_fn` response already populated `Location` from the raw
  `Referer`.
- WebSocket upgrade only echoes the configured subprotocol when the client
  offered the same value in `Sec-WebSocket-Protocol`.

### Added

- Builder-style helpers on `LeptosServerFnConfig`
  (`new`, `with_payload_limit`, `with_ws_channel_buffer`,
  `with_ws_subprotocol`) for less error-prone ntex app wiring.
- `CONTRIBUTING.md` with local verification commands and repository
  development notes.
- README sections for recommended ntex wiring, static-file/fallback
  registration, and local development checks.
- Static file helpers serve adjacent `.br` / `.gz` assets when
  `Accept-Encoding` allows them, including honoring an explicit `q=0`
  over a wildcard, while still delegating MIME, validators, ranges, and
  conditional responses to `ntex_files::NamedFile`.
- Regression coverage for precompressed assets, encoded separator
  traversal, repeated static-header replay, WebSocket subprotocol
  negotiation, server-function 405 responses, referrer fallback
  sanitization, `Accept-Encoding` wildcard precedence, and the config
  builder API.

### Changed

- CI now checks formatting, clippy with all features, all-feature tests,
  and rustdoc warnings instead of only `cargo build` + default tests.
- `LeptosServerFnConfig` examples now use the builder-style API.
- `file_and_error_handler` now runs `additional_context` and provides
  `Request` / `ResponseOptions` context on static file hits, matching the
  fallback rendering path more closely.
- Static-route cache hits now replay an immutable snapshot of captured
  response status and headers instead of storing a one-shot
  `ResponseOptions`.
- Executor initialization is idempotent when this crate installed the ntex
  executor itself, while preserving deterministic `AlreadySet` reporting
  when a foreign executor was installed first.
- `collect_payload` reserves from a valid in-limit `Content-Length`, and
  server-function string conversion avoids an extra bytes copy when
  possible.

### Fixed

- rustdoc warning cleanup so
  `RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps`
  succeeds.
- Documentation around static path hardening and `site_pkg_dir_service`
  now matches the current implementation.
- Static routes no longer regenerate unsafe paths and no longer do a
  blocking `exists()` check before opening the on-disk file.
- Static route header/status snapshots are replayed reliably across
  repeated cache hits.
- `redirect()` and optional route path diagnostics remain visible in
  default builds without the `tracing` feature.

## [0.3.0] - 2026-04-22

### Breaking

- **Removed `use_app_state` / `expect_app_state`.**  These functions
  had no counterpart in `leptos_actix` or `leptos_axum` and were
  incorrectly attributed to the axum adapter.  Use
  `extract::<ntex::web::types::State<T>>().await?` instead, which
  matches the pattern used by both upstream integrations.
- Minimum supported Rust version raised from 1.85 to **1.88**
  (required by leptos 0.8.19 and server_fn 0.8.12).

### Changed

- Bumped `leptos` 0.8.17 → 0.8.19, `server_fn` 0.8.11 → 0.8.12.
- `file_and_error_handler_with_context` now reuses the internal
  `async_stream_builder` instead of duplicating the streaming
  pipeline.
- `ACTIX_TO_NTEX_NOTES.md` rewritten: corrected "Borrowed from axum"
  claims, added "Original to this crate" section documenting items
  unique to this adapter (`extract_with_err`, `register_leptos_routes`,
  `LeptosServerFnConfig`, `register_explicit`, `server_fn_paths`,
  `get_server_fn_service`, `try_init_executor`, per-method routing).

### Added

- 8 new tests: payload boundary precision (exactly-at-limit,
  one-over-limit), WebSocket frame-type coverage (unfragmented binary
  oversize, text echo, text oversize, ping/pong, close echo),
  dotfile-in-subdirectory traversal rejection.
- CI workflow via GitHub Actions (`rust.yml`).

## [0.2.0] - 2026-04-17

### Security

- `file_and_error_handler`: hardened against path traversal. Each URI
  segment is percent-decoded before comparison, dotfiles / `..` /
  embedded NUL bytes are rejected, only `Component::Normal` segments
  survive, and the resolved path is canonicalized and required to
  stay under the canonical `site_root` (defence against symlink
  escape and `Path::join` absolute-path replacement). Adds
  `percent-encoding` as a required dependency.

### Added

- `try_init_executor()` public helper for installing the ntex-backed
  `any_spawner` executor at startup. Returns
  `Err(ExecutorError::AlreadySet)` if another runtime won the
  one-shot install race, so mixed-runtime apps can fail fast rather
  than discover the conflict under load. Lazy auto-install from every
  public entry point is preserved.
- Public per-layer module paths under the crate root (`config`,
  `extract`, `files`, `leptos_routes`, `render`, `request`,
  `response`, `routes`, `server_fn`, `static_routes`). Existing
  re-exports at the crate root remain unchanged.

### Changed

- Source layout: `src/lib.rs` (4217 lines) decomposed into 15 focused
  modules under `src/` and `src/server_fn/`. The crate root is now a
  ~40-line facade of `pub use` re-exports. Public API surface is
  identical; existing `use leptos_ntex_unofficial::*` users require
  no changes.
- Executor-conflict warning now also prints to `eprintln!` so the
  message is visible in builds without the `tracing` feature (was
  previously silent in the default configuration).

### Fixed

- HEAD requests now correctly mirror GET for both dynamic and static
  routes. The previous synthetic `HEAD → 200 OK .finish()` shortcut
  masked real 404s; HEAD now flows through the same handler as GET
  and ntex's h1 encoder strips the body at the wire (RFC 9110 §9.3.2).
  Unregistered paths return the app's configured 404 on HEAD as well.
- WebSocket bridge: proper backpressure via `Sink::send().await` (was
  `start_send`, which dropped frames under load); per-connection
  reassembly of `Frame::Continuation(Item::{First*, Continue, Last})`
  fragments; `payload_limit` enforced on the opening fragment and on
  the cumulative reassembled buffer; policy-violation close with
  `CloseCode::Size` (1009, "Message Too Big" per RFC 6455 §7.4.1) on
  overflow, `CloseCode::Protocol` on invalid fragmentation state.
- Server-function oversize payloads now return a real
  `413 Payload Too Large` response. `Content-Length` is preflighted
  before any body bytes are read, and streaming/chunked overflow is
  detected via a request-scoped `PayloadTooLarge` marker that the
  outer handler promotes into a 413 (previously surfaced as an opaque
  `500` through the server-fn error channel). Overflow error is
  reported as `ServerFnErrorErr::Args` (semantically "error reading
  arguments from the request") instead of `Deserialization`.

### Removed

- `ACTIX_TO_NTEX_NOTES.md` from the repository (migration notes; was
  already excluded from the published crate).

## [0.1.0] - 2026-04-16

### Added

- Initial unofficial Leptos adapter for ntex, based on `leptos_actix` with
  ideas ported from `leptos_axum`. See `ACTIX_TO_NTEX_NOTES.md` in the
  repository for the full migration log.
- Public API: `generate_route_list`, `LeptosRoutes::leptos_routes`,
  `register_leptos_routes`, `handle_server_fns`, `file_and_error_handler`,
  `site_pkg_dir_service`, `NtexServerFnBackend`, `extract`,
  `redirect`, `ResponseOptions`, `LeptosServerFnConfig`.
- Configurable payload limit, WebSocket channel buffer, and WebSocket
  subprotocol via `LeptosServerFnConfig`.
- Static site generation through `generate_route_list_with_ssg`.
- Optional `tracing` feature and `islands-router` feature flag forwarded to
  Leptos.

[Unreleased]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.7.1...v0.8.0
[0.7.1]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/AlexeyMatskevich/leptos_ntex/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/AlexeyMatskevich/leptos_ntex/releases/tag/v0.1.0
