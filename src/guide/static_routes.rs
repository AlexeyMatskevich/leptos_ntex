//! Static routes and deployment: the reference for an operator.
//!
//! The section "Static routes and deployment" of
//! [the crate documentation](crate) says what a first deployment needs; this
//! page gives the rest.
//!
//! Generation uses a synthetic request; it does not receive the visitor's cookies.
//! That request has the header `Host: localhost:8080`, and ntex resolves its scheme
//! as `http`, also when a visitor's request starts the render. The path of a
//! visitor's request names the page, and its query does not; the render sees no
//! query, neither in its request nor in the URL of the Leptos router, and no peer
//! address. A static route answers a request that has the `Islands-Router` field,
//! which a navigation of the islands router sends, as it answers any other
//! request. The section "Provided context types" of
//! [the guide on the runtime](crate::guide::runtime) says which contexts the
//! render of a static page has.
//! Build absolute URLs for static pages from application configuration
//! supplied through
//! `additional_context`, not from the request.
//! Values supplied by the app through `additional_context` and [`ResponseOptions`]
//! are still captured, including `Set-Cookie`. Setting `Cache-Control: private` or
//! `no-store` controls downstream HTTP caches; it does not switch a static route to
//! per-user rendering or prevent the origin from saving its generated artifact.
//!
//! [`file_and_error_handler`], [`file_and_error_handler_with_context`], static
//! routes, [`StaticRoutePolicy::open`], [`try_generate`] and the generation and
//! publication of a static page use, in one process, one directory for a
//! `site_root`, as long as one of them holds it. For them, a `..` in the path
//! of a `site_root` after a name that does not exist takes that name back, so
//! `site/missing/..` names `site` and `site/missing` is not made. The handlers
//! and static routes hold it from their first read of a file or a stored page, a
//! runtime that started generating into it from that start, a generation and an
//! installation of a policy while they run, and a policy while the policy lives.
//! Another process takes the directory at its own first use, so processes that
//! first use a path before and after it comes to name another directory can use
//! different directories. First uses of a `site_root` that run at the same time
//! in one process and get a directory get one directory, as long as one of them
//! holds it. A first use resolves the path and opens the directory in separate
//! steps; when the path comes to name another directory between them, or a
//! directory or a link on the resolved path is replaced, the directory that it
//! opens can be one that the path never named.
//! [`site_pkg_dir_service`] opens the
//! directory that `site_pkg_dir` names from `site_root` when it first reads a
//! file. The
//! later reads of the handlers, static routes and [`site_pkg_dir_service`] open
//! files and stored pages through the directory taken then; while no directory
//! could be opened, each read tries to open it again. When one of these reads
//! cannot open the file that its lookup found, or a read of a stored page cannot
//! open the metadata record of the page, the read looks the path up once more and
//! answers by that lookup and the open after it. On Unix targets, so does a read
//! that does not open the metadata record of the file, or a read of a stored page
//! that does not take the publication lock, in the directory where its lookup
//! found the file after that directory was removed and the file system reports it
//! with a link count of 0; the open of the file does not follow a symlink at its
//! name, and takes a symlink there for an entry that is not a regular file. A
//! read of a file by [`file_and_error_handler`],
//! [`file_and_error_handler_with_context`] or
//! [`site_pkg_dir_service`] that fails with an error other than one that says that
//! no regular file is at the path that it reads in the served directory, or
//! whose blocking task panics, is answered with `500` and an empty body, and the
//! error is reported.
//!
//! Whoever writes into the site root writes the
//! files and the metadata records that the responses from it are built from: a
//! reader checks a metadata record against the digest of its HTML (see below), not
//! against who wrote it. [`file_and_error_handler`],
//! [`file_and_error_handler_with_context`] and [`site_pkg_dir_service`] look for the
//! metadata record of a file beside the file that their lookup reaches, under the
//! name of that file, so they can serve as a file without metadata a hard link to
//! the HTML of a page under another name, a metadata record that a request reaches
//! through a symlink, since the adapter does not check the target of a symlink for
//! hidden names, and the HTML of a page between the two steps in which a
//! publication replaces a directory at the name of its record with the record.
//! Whoever can open a lock file of static pages can hold a lock on it; the
//! paragraph about these locks below says what waits for it. A
//! `.leptos-static-policy.lock` in a directory above the site root that holds a
//! record, that another holder has locked exclusively, or that cannot be read as a
//! control file makes each publication into the site root without a policy fail,
//! and refuses the installation of a policy into it.
//!
//! `site_root` and `site_pkg_dir` are part of the trusted configuration, and
//! where they lead is not validated: [`site_pkg_dir_service`] opens `site_root`
//! joined with `site_pkg_dir` without a `/` at either end as the operating system
//! resolves that path, so a `..` or a symlink in `site_pkg_dir` can name a
//! directory outside the directory of `site_root`. In leptos_config 0.8.10, a
//! `LeptosOptions` built with its builder has the `site_root` `.`, the working
//! directory of the process, unless the builder sets it, and
//! `get_configuration(None)` gives the `site_root` `target/site` when
//! `LEPTOS_SITE_ROOT` is not set.
//!
//! The metadata entry of a generated HTML file follows the same filename limits
//! and case/Unicode equivalence rules as the HTML entry. A dangling
//! metadata symlink or metadata-directory symlink is a damaged artifact, so it
//! permits neither guessed metadata nor serving as a metadata-free file. A link
//! with a missing or unrepresentable target is damaged metadata, even when its own
//! filename is short. Regeneration can replace a damaged final metadata entry,
//! including an empty directory at the name of the record, but not a directory
//! there that holds an entry: a publication of the page then fails, with a
//! policy and without one. A request for the page whose render has a status
//! that is not 4xx or 5xx is then answered as the paragraph below about a
//! publication that fails says, not with the saved HTML; a render whose status
//! is 4xx or 5xx is not published, and its request is answered with the page
//! that it rendered, with that status. An unusable metadata directory,
//! including an ordinary file at that name, cannot be published into and is
//! never removed or replaced by the adapter. A metadata
//! symlink to a regular file or a metadata-directory symlink to a directory is
//! usable only when its target is a relative path that stays inside the directory
//! that holds the HTML file; one whose target leads out of that directory, also
//! into another directory of the site root, or is an absolute path, is a damaged
//! artifact. Give a metadata-directory symlink a target that holds only metadata
//! records: a publication writes the record of a page into that directory under
//! the file name of the page, over a file of the site that has that name there,
//! and with the target `.` that file is the HTML of the page itself. The
//! directory form preserves the captured status and response headers,
//! including an explicitly selected media type, across process restarts in a
//! metadata record of at most 1 MiB, the limit that the rustdoc of `MetadataRecord`
//! in `src/static_routes/record.rs` gives. The section "Header fields" of the
//! rustdoc of [`ResponseOptions`] gives which of the captured header fields a static
//! route sends with the file of its page, and the media type that it gives that
//! file. The per-directory publication and scratch bucket lock files may be omitted
//! from an immutable deployment. The root's `.leptos-static-policy.lock` stores an
//! installed budget and must be retained if publication may resume. The adapter
//! does not repair a `.leptos-static-policy.lock` that is not empty and holds no
//! policy record in the form that it writes: each publication into the root and
//! each installation of a policy into it fails with
//! [`StaticStorageError::InvalidPolicy`]. To recover, stop the processes that serve
//! from the root or publish into it, remove the file, and start them again; a
//! process that opens a [`StaticRoutePolicy`] for the root then writes the record
//! again. Readers also support complete pairs on read-only storage without creating
//! lock files; if a concurrent publisher creates a lock, they reopen the pair under
//! that lock. Existing lock files must remain readable and must never be removed
//! while cooperating processes are serving or publishing. A read that serves a
//! stored page keeps its lock file open, at most 64 per site root; a later read
//! locks a kept file without opening it, so permission changes do not reach it.
//! Kept lock files stay open while nothing is read: they take up to 64 file
//! descriptors per site root, which count against `RLIMIT_NOFILE`. A lock file
//! that a read could not unlock is closed, not kept.
//! Below the site root, files are kept only on Unix targets and taken only while
//! the lock name in the directory of the page names them. For a page in the site
//! root, after the file is removed or replaced, a read can lock another file than
//! a publisher and find a pair whose check fails, which it does not serve.
//! Before applying metadata, a reader verifies the HTML digest, or may skip the
//! check when its process published or verified the same pair before and each
//! file of the pair keeps the stamp that the process read of it then
//! (`verified::Stamp` in
//! `src/static_routes.rs`). A pair replaced or edited in place other than by a
//! publication of that process, with both stamps repeated within one step of the
//! file times, is served until two seconds after those times with the status,
//! header fields and validators held before. Present but unreadable or
//! inconsistent metadata is not replaced with a guessed status.
//!
//! A precompressed `.br` or `.gz` sibling of a file is the file of the same name
//! with that extension added, in the same directory. For a path at which a
//! symlink stands, the serving helpers look for the sibling next to the file that
//! the symlink resolves to, under the name of that file, and they do not compare a
//! sibling with the file; the rustdoc of [`site_pkg_dir_service`] says when they
//! look for one.
//!
//! Generation uses capability-relative file operations, exclusive temporary-file
//! creation, and advisory locks shared by cooperating adapter processes. A
//! temporary file is named after the file it replaces and is created while its
//! publisher holds the scratch bucket lock of the page, so a later publication of
//! the page removes a temporary file of that page that a publisher left when its
//! process ended. The publication removes the file before the storage limits of a
//! policy are checked; until then, the file counts toward those limits. If the file
//! cannot be removed, for example because the directory of the page does not let
//! the process remove entries, publications of the page fail with an error that
//! names the file while it stays. A publication that fails after staging a
//! temporary file and cannot remove that file writes a warning that names the file
//! and the error. Temporary files named `.leptos-<digest>.tmp.<process id>.<n>`,
//! which 0.8.0 created, are not removed.
//! The two file replacements are not a power-loss transaction: interruption between
//! them can temporarily make the route unavailable until regeneration. If the old
//! and new HTML bytes are identical, the new metadata can already be valid with the
//! old file; this format does not preserve a physical generation identifier.
//! External writers must deploy complete pairs and honor the same coordination.
//! Arbitrary in-place editing is outside this guarantee. Live publishers must use
//! the same publication protocol; backward-readable artifacts do not make concurrent
//! publication by an older adapter version safe.
//! The `.leptos-static-publish.lock` in each physical parent directory coordinates
//! the two replacements, including paths that differ only in case or Unicode form
//! on filesystems that treat them as aliases. Readers hold it shared only while
//! opening the two files, then validate their pinned contents after releasing it.
//! Rendering, digest computation and temporary-file preparation happen outside
//! this publication lock. Preparation takes the scratch bucket lock of the page,
//! one of 32 per directory, before it writes the temporary pair, so the
//! cooperating publishers of a directory write their temporary pairs one at a time
//! per bucket. The lock bounds no memory: a publisher holds the rendered HTML and
//! the encoded metadata record of its page before it takes the lock. Unrelated
//! publishers in one bucket can wait for each other's preparation; completed
//! preparations serialize their commits within the parent directory.
//! Besides the pair, a publication leaves the `.leptos-static-policy.lock` of the
//! site root, the directories of the path of the page that it creates, and, in the
//! directory of the page, the `.leptos-static-publish.lock`, the scratch bucket
//! lock file of the page, one of `.leptos-static-00.lock` to
//! `.leptos-static-31.lock`, and `.leptos-static-metadata`, which it creates when
//! the directory has none. The adapter removes none of these, and does not remove
//! the pair of a page that is no longer generated.
//!
//! On-demand generation shares pending work and a regeneration subscription per
//! entry that the path of the page names below the directory of `site_root` when
//! the work starts, as described below, and not per route listing: the paths of a
//! parameterized listing that name different entries are separate work. The
//! sharing holds among the listings and generators that share a runtime, as the
//! binding of a policy below describes: those of one `generate_route_list*` call,
//! and all of those composed by hand. The lists of two `generate_route_list*` calls
//! in one process share neither: the work that each starts for an entry that both
//! name, and its regeneration subscription, are its own. A persisted HTML hit
//! after restart does not restore a live subscription: call
//! `generator.try_generate(&options).await` on the serving process's ntex runtime
//! before accepting requests, on every startup, and decide what a failed path
//! means for the process. Keep that runtime alive while serving. The
//! documentation of [`try_generate`] says which pages it renders and for which it
//! installs regeneration subscriptions. A separate pre-build process cannot
//! transfer its callbacks or reactive contexts into the server.
//!
//! The documentation of [`try_generate`] says in which request scope it renders
//! each page, on which threads a [`RequestScope`] has to be open before the call,
//! and, without a scope, which of its paths fail and when the missing scope is
//! reported on stderr.
//!
//! A generation belongs to the outermost open request scope of the thread that
//! started it: the scope that the adapter or [`RequestRuntime`] opens on that
//! thread, or the outermost [`RequestScope`] opened by hand. It ends when the ntex
//! runtime of that thread stops, as when the worker stops or panics, or when that
//! scope closes while the runtime runs, even while it renders. A cache miss that waits
//! for it on another worker is then answered with `500`, the capacity it holds
//! returns to the policy, and its regeneration subscriptions end with it and are
//! not moved to another worker. A request for a page that the generation had
//! published is then served from the page's file and does not install a
//! regeneration subscription, as after a restart (see above); the next cache miss
//! of a page that it had not published starts a new generation.
//!
//! When a cache miss starts a new generation, its app function and
//! `additional_context` become the rendering callbacks for later regeneration
//! events. A request that joins a generation that another request already waits for
//! shares the result of that generation. An existing subscription retains its
//! initial reactive scope and is not recreated for a cache miss, including when the
//! initial generation creates a relative `site_root`. Static file hits do not run
//! rendering callbacks.
//!
//! Generation work is keyed by the entry that the path of the page names below
//! the directory of `site_root` when the work starts: the names of the
//! directories of that path below that directory plus the name of the entry,
//! without following a final symlink. While a
//! policy lives, cache misses whose `site_root` is the directory directly above the
//! directory of that policy share the work of one entry with the cache misses and
//! regenerations of that entry under the policy. A missing entry keeps its
//! requested spelling. On Unix, where the existing directory that holds the entry
//! demonstrably folds ASCII case, the spellings of the name of the entry fold, so
//! that aliases of one future or replaced entry that differ only in the ASCII case
//! of that name share one generation and one regeneration subscription. On Unix,
//! the adapter reads that rule from an existing entry that shows it (the rustdoc of
//! `case_witness` in `src/static_routes.rs` says which entries do): the entry
//! itself, otherwise another entry of that directory, otherwise, while the
//! directories stay on one volume, an entry of the nearest directory above it that
//! has one, up to the site root and then above it; where it finds none, as for an
//! empty directory at the root of a volume, the name does not fold and such aliases
//! are separate work. A name in an empty directory follows the
//! rule found above that directory, even where the directory's own rule differs.
//! Spellings that differ outside ASCII case, such as non-ASCII case or Unicode
//! normalization of a missing entry, and the names of missing directories of the
//! path, do not fold. Distinct symlinks to one target, including hard-linked
//! symlink entries, are separate work. While a [`try_generate`] call runs on
//! Unix, do not rename a page or directory below the directory of `site_root` to
//! another spelling of its name, such as another Unicode normalization: a request
//! can then render a page of the call twice or get `503`.
//!
//! The page of `/x` is stored in `x.html` and the page of `/x/` in `x/index.html`,
//! the file names being the percent-decoded segments of the path. Static routes
//! answer a path whose last segment is `index`, which would share the file of the
//! path that ends with `/`, or a path with a segment ending in `.html` before its
//! last segment, which would need a directory at the name of the file of another
//! page, with `404` without rendering it; the section "Errors" of the
//! documentation of [`try_generate`] says how it lists such a resolved path.
//! [`file_and_error_handler`],
//! [`file_and_error_handler_with_context`] and [`site_pkg_dir_service`] find no file
//! to serve at a path whose file has a metadata record under its name in the
//! metadata directory beside it, as `/x.html` and `/x/index.html` of the
//! published pages of `/x` and `/x/` have, or has a regular file at the name of
//! that metadata directory; [`file_and_error_handler`] and
//! [`file_and_error_handler_with_context`] find none either at a symlink to a file
//! with such a record in the same directory as the symlink, or at a path whose
//! file has a directory or a dangling symlink at the name of its record.
//!
//! Static routes render the page of a path for one spelling of the path, its
//! canonical spelling. In the canonical spelling, each segment of the path is
//! percent-decoded, where a `%` that two hex digits do not follow is the
//! character `%`, and is encoded again: the ASCII characters from `!` to `~`
//! other than `"`, `#`, `%`, `/`, `<`, `>`, `?`, `\`, `^`, `` ` ``, `{` and `}`
//! are written as they are, and every other byte as `%XX` with uppercase hex digits.
//! A static route answers a request whose path is in another spelling with `404`
//! before a published page is read or a render starts: `/%61bout`, whose
//! canonical spelling is `/about`, is answered with `404` whether or not the page
//! of `/about` is published, and so is `/caf%c3%a9`, whose canonical spelling is
//! `/caf%C3%A9`. A raw `/café` gets that `404` over HTTP/2; over HTTP/1, ntex
//! 4.13 answers a target with a byte outside ASCII with `400`. Link to static
//! pages in the canonical spelling. [`try_generate`] renders the page of a resolved
//! path for the canonical spelling of that path.
//!
//! The routes that render a page for each request are the routes of
//! `leptos_routes_service*`, [`LeptosRoutes`] and [`register_leptos_routes`] for the
//! listings of a mode other than `SsrMode::Static`, the routes of the `render_app_*`
//! functions, a route on which the application binds a handler that answers
//! with the response of the future of [`handle_response_inner`], and the routes
//! of [`file_and_error_handler`]
//! and [`file_and_error_handler_with_context`] for a `GET` or `HEAD` request that
//! reaches the shell in the order that the rustdoc of
//! [`file_and_error_handler_with_context`] gives. They render no page for a request whose
//! path is not in its canonical spelling or has a segment that decodes to `.` or
//! `..`; when the request reaches that refusal, the answer is `404` with an
//! empty body. For a route mounted at `/<prefix>/{tail}*`, requests for
//! `/<prefix>/%61bout`, `/<prefix>/..\admin` and `/<prefix>/../admin` are
//! such requests. When the path of the request is in its canonical spelling, their
//! Leptos router reads that path as the request spells it. Link to these pages
//! in the canonical spelling, and write the text of the static segments of a
//! route in it: the rustdoc of [`generate_route_list`] gives the routes that have
//! no listing. The rustdocs of [`handle_response_inner`] and
//! [`file_and_error_handler_with_context`], and the rustdoc of
//! [`LeptosServerFnConfig::payload_limit`] for the body of the request, give
//! answers that come before that refusal or replace it.
//! [`file_and_error_handler_with_context`] searches for a file before that
//! refusal.
//!
//! The paths of the two paragraphs above are the paths that ntex hands to the
//! application; by default, ntex 4.13.4 hands on a request target that it does not
//! refuse as received.
//! With `HttpServiceConfig::set_request_target_normalization(true)`, ntex answers
//! a malformed target, such as `/%ZZ` or a raw `/café`, with `400`, as
//! `set_request_target_validation(true)` alone does, and normalizes a valid one:
//! it removes dot segments, decodes percent-encoded ASCII letters, digits, `-`,
//! `.`, `_` and `~`, and writes other escapes with uppercase hex digits, so
//! `/<prefix>/x/../about` and `/<prefix>/%61bout` reach the page of
//! `/<prefix>/about`; `%2F` and empty segments stay. It also percent-encodes `^`,
//! as the canonical spelling does, so `/<prefix>/a^b` reaches the page of
//! `/<prefix>/a%5Eb`, and `[`, `]` and `|`, which the canonical spelling writes as
//! they are, so a page whose path has one of them is then answered with `404` in
//! any spelling.
//!
//! Static routes match `index` and `.html` in any ASCII case and without the code
//! points that HFS Plus ignores in names (U+200C to U+200F, U+202A to U+202E,
//! U+206A to U+206F and U+FEFF). On a file system that opens one file for names
//! that differ only in case, in Unicode normalization or in code points that it
//! ignores, other paths whose names differ only in that way, such as `/About` and
//! `/about`, share one file: once the page of one of them is published, requests
//! for the other are served that page. Keep the site root of static pages on a file
//! system that distinguishes case and Unicode normalization and ignores no code
//! points in names. Static rendering and its context must describe shared content;
//! use dynamic SSR for representations that vary by visitor or request; the
//! section "Header fields" of the rustdoc of [`ResponseOptions`] says what of
//! `Cache-Control` and `Vary` the adapter leaves to the application.
//!
//! The [`isr_startup` example](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/isr_startup.rs) demonstrates this sequence
//! and a bounded refresh notification channel:
//!
//! ```sh
//! cargo run --locked --example isr_startup -- target/isr-site
//! # In another terminal:
//! curl -X POST http://127.0.0.1:3000/refresh
//! ```
//!
//! Visit `http://127.0.0.1:3000/`, request a refresh, and reload after regeneration.
//! The endpoint returns 202 while work is pending; rapid changes are coalesced.
//! The revision is in-memory demo data and resets after restart. Restarting the
//! command refreshes the saved page and recreates the listener in the new process.
//!
//! To serve existing artifacts without startup generation or the refresh endpoint:
//!
//! ```sh
//! cargo run --locked --example isr_startup -- target/isr-site --prebuilt
//! ```
//!
//! `--prebuilt` only changes the example's startup. It does not provide a general
//! no-generation mode: Static handlers can still attempt on-demand rendering when
//! an artifact is missing or inconsistent. Deploy complete HTML/metadata/lock
//! artifacts and enforce filesystem permissions separately for read-only storage.
//! Valid prebuilt artifacts are served without installing a regeneration subscription.
//!
//! [`StaticWorkLimits`] and [`StaticStorageLimits`] take effect through a
//! [`StaticRoutePolicy`]; its rustdoc says on which targets one can be
//! installed. The
//! documentation of [`StaticWorkLimits`] says which cache misses start a
//! generation, what a generation keeps, and what a render whose status is 4xx or
//! 5xx leaves of the stored page of its path, with and without a policy.
//!
//! The adapter looks up and opens a file for a request to
//! [`file_and_error_handler`], [`file_and_error_handler_with_context`] or
//! [`site_pkg_dir_service`], reads the page of a static route, publishes a
//! page and installs a policy, each in a task of `ntex::rt::spawn_blocking`,
//! and sets no time limit on such a task; the work limits of a policy
//! ([`StaticWorkLimits`]) do not bound the reads of cache hits. In ntex-rt 4.12.1,
//! `spawn_blocking` runs a task in the blocking thread pool of the arbiter of the
//! calling thread, in that of the primary arbiter of the current ntex System when
//! the thread runs no arbiter of it, and on the calling thread itself
//! when that thread has no current System. When no idle thread of that pool takes
//! a task and the number of its threads that have started and not exited is at
//! least `thread_pool_limit` of the System builder (64 unless it is set, and one
//! when it is set to zero), the task waits in a queue
//! without a bound. A lookup or an open that does not return, such as on a
//! network volume that hangs, keeps its task and the thread that runs it,
//! so that enough of them leave a worker of the server no thread of its pool;
//! bounding that is left to the operator of the deployment.
//!
//! To opt into admission
//! limits, open one [`StaticRoutePolicy`] per process and bind it to the route
//! listings or their generator before that site root starts generating. Listings
//! and generators produced by one `generate_route_list*` call share a runtime, as
//! do all listings and generators composed by hand; binding the policy through
//! [`configure_generator`] or [`configure_routes`] on either side governs both.
//! The rustdoc of [`StaticRoutePolicy::open`] says on which thread the
//! installation runs and what can await it where no ntex System runs. Every
//! limit of [`StaticStorageLimits`] and of [`StaticWorkLimits`] defaults to
//! `None`; zero refuses acquisition of that resource.
//!
//! The [`isr_startup` example](https://github.com/AlexeyMatskevich/leptos_ntex/blob/master/examples/isr_startup.rs)
//! also demonstrates policy installation and [`try_generate`]:
//!
//! ```sh
//! cargo run --locked --example isr_startup -- target/bounded-isr --bounded
//! ```
//!
//! Its limits are demonstration values, not recommended capacities or library
//! defaults. Choose limits for your route set, assets and publication peak.
//! [`try_generate`] returns the count of completed pages that the documentation of
//! [`StaticGenerationReport::completed`] describes and, when one or more paths have
//! a [`StaticPolicyError`], the failures that the documentation of
//! [`StaticGenerationError::failures`] describes.
//! A refused capacity on an HTTP cache miss returns `503`; a configuration fault,
//! such as a publisher that is not bound to the installed policy, returns `500`.
//! Cache hits continue serving existing artifacts. A static generation that needs
//! a render slot to regenerate its page after an ISR trigger waits for one while
//! every render slot of its policy is in use, unless the render limit is zero; the
//! documentation of [`try_generate`] says when a path of it waits for one. A
//! generation waits from the moment it queues for a slot until the queue hands it a
//! returned slot or it leaves the queue, and it can queue again for a later render.
//! A cache miss of a page is refused while the generation of that page waits.
//! Returned render slots go to the waiting generations of their policy in the order
//! the generations began to wait, and while a generation waits no render slot of
//! its policy is free for any other static render. While a generation holds a slot
//! that the queue handed it and its render has not started, a cache miss of its
//! page is not refused for a render slot. Filesystem admission failures are
//! reported and require a later trigger or cache miss after the condition has been
//! resolved.
//! When the publication of the page of a cache miss fails for a reason other than
//! a refused capacity, the cache miss is answered with `500`, and while the page
//! stays unpublished, each later request of that path is a cache miss; in a site
//! root that the process cannot write into, such a cache miss renders the page
//! again unless a limit refuses it. A page whose metadata record
//! is over the limit given above is the exception: it is not published, and the
//! cache miss is answered with the rendered page.
//! The documentation of [`try_generate`] says, with and without a policy, after which
//! outcomes of the publication of a page it installs regeneration subscriptions.
//!
//! The adapter sets no time limit on the render of a static page: bound the work
//! of a render, such as the fetches of its resources, in the application. When
//! only requests wait for the render of a route without regeneration, the
//! generation of its page drops the render once the last of them leaves; the
//! render of a route that declares regeneration goes on when its callers leave.
//! The documentation of [`NtexExecutor`] says what of such a request ends when its
//! client ends or resets the connection, or resets the stream of a request over
//! HTTP/2.
//! While a render goes on, the requests and the paths of [`try_generate`] that join
//! the generation of its page wait for it (see above), and under the render limit
//! of a policy it holds a render slot, so the generation of a path of
//! [`try_generate`] that waits for a slot can wait behind it.
//!
//! Static generation writes the warnings described here as `tracing` events with
//! the target `leptos_ntex_unofficial::diag` when the `tracing` feature is enabled,
//! and otherwise as stderr lines that start with `warning: `. Without the `tracing`
//! feature, the thread that makes a report writes its line to stderr itself and
//! goes on once that write returns. A generation whose render or publication fails
//! is reported once, with its path, however many cache misses wait for it and when
//! none does, as for a regeneration after an ISR trigger. An error render that
//! leaves a published page in place is reported: a page that the same generation
//! published earlier, or a page that an earlier process left on disk when a path of
//! [`try_generate`] renders it and the generation reads that page. A generation that
//! looks for the stored page and cannot read it reports that, and proceeds as if no
//! page were stored. A route that declares regeneration is reported when the render
//! that was to install the regeneration provides no route parameters, as when the
//! app function renders the route without a `Router`. A work limit that refuses is
//! reported at its first refusal, and again only after a unit of it has become
//! free, not for each refused request. A generation whose task panics is reported
//! with its path. When a panic closes the request scope of a worker, or a request
//! waited for a generation that the scope ran as that generation ended with the
//! scope, one line reports how many of its generations ended with it.
//!
//! Storage accounting includes existing assets, metadata, hidden locks, staging,
//! crash remnants and missing parent directories. It reserves the publication peak
//! while both old and new files exist. The rustdocs of [`StaticStorageLimits`]
//! and [`StaticRoutePolicy`] say what the storage limits measure and what they do
//! not. Cached reads do not scan storage. Managed publications take an exclusive root lock and wait for one
//! another, and a publication generation in the control record tells cooperating
//! processes when their cached inventory is stale. A process takes the inventory
//! of the site root when it installs the policy, and again, at a publication,
//! only when the generation in the record is not the one at which it kept its
//! inventory, as after another process began or ended a managed publication, or
//! when it cannot account for the changes of one of its own publications.
//! Otherwise it checks the limits against the inventory that it kept, so it does
//! not see what was added to the root or removed from it other than by a managed
//! publication: after files are removed from a root that reached a limit, a
//! process that kept its inventory before the removal still refuses the
//! publications that the removal made room for, until it takes the inventory
//! again. To have it taken again, restart the processes that publish into the
//! root. The render permit
//! remains held until blocking I/O actually ends, even after request cancellation.
//! Unlimited publishers use the same root control file, without the inventory
//! scan, and refuse writing into a managed root unless they bind its policy.
//!
//! The adapter takes each lock on a lock file of static pages, that is on the
//! `.leptos-static-policy.lock` of the site root, on the scratch bucket lock of a
//! page and on the `.leptos-static-publish.lock` of the directory of a page, with
//! a wait and without a time limit, with two exceptions: the section "Errors" of
//! the rustdoc of [`StaticRoutePolicy::open`] says how the installation of a
//! policy treats the `.leptos-static-policy.lock` of its root; and the locks that
//! the rustdoc of `FileLock` in `src/fs_boundary.rs` names are refused at once.
//! The `.leptos-static-policy.lock` of a directory above the site root or under
//! it is looked at without a wait. A wait lasts while another holder has the
//! lock in a mode that excludes its own. The read of a stored page, for a
//! request or for a generation, and a publication wait in a task of
//! `ntex::rt::spawn_blocking` (see above). A holder that does not release such a
//! lock, such as a cooperating process that hangs in a publication, keeps each
//! read and publication that waits for the lock waiting, with the task or the
//! thread that waits. Stopping such a holder is left to the operator of the
//! deployment.
//!
//! An installed policy is immutable and stored in `.leptos-static-policy.lock`;
//! all cooperating writers for that root must use this adapter version and
//! matching limits. Do not remove or replace that file while publishers are
//! running. The rustdoc of [`StaticRoutePolicy`] says in which roots and when a
//! policy can be installed, and that of [`StaticRoutePolicy::open`] what an
//! installation that fails can leave. External writers and overlapping roots
//! cannot be used to obtain a global disk quota.
//! The default serving path continues to support prebuilt read-only artifacts.
//! The serving helpers do not open a file when a name of the request path below
//! the directory that they serve is `.leptos-static-metadata`; the paragraph about
//! who writes into a site root above says how they can still serve a metadata record as
//! a file.
//!
//! [`ResponseOptions`]: crate::ResponseOptions
//! [`file_and_error_handler`]: crate::file_and_error_handler
//! [`file_and_error_handler_with_context`]: crate::file_and_error_handler_with_context
//! [`StaticRoutePolicy::open`]: crate::StaticRoutePolicy::open
//! [`try_generate`]: crate::StaticRouteGenerator::try_generate
//! [`site_pkg_dir_service`]: crate::site_pkg_dir_service
//! [`StaticStorageError::InvalidPolicy`]: crate::StaticStorageError::InvalidPolicy
//! [`StaticRoutePolicy`]: crate::StaticRoutePolicy
//! [`RequestScope`]: crate::RequestScope
//! [`RequestRuntime`]: crate::RequestRuntime
//! [`LeptosRoutes`]: crate::LeptosRoutes
//! [`register_leptos_routes`]: crate::register_leptos_routes
//! [`handle_response_inner`]: crate::handle_response_inner
//! [`generate_route_list`]: crate::generate_route_list
//! [`LeptosServerFnConfig::payload_limit`]: crate::LeptosServerFnConfig::payload_limit
//! [`StaticWorkLimits`]: crate::StaticWorkLimits
//! [`StaticStorageLimits`]: crate::StaticStorageLimits
//! [`configure_generator`]: crate::StaticRoutePolicy::configure_generator
//! [`configure_routes`]: crate::StaticRoutePolicy::configure_routes
//! [`StaticGenerationReport::completed`]: crate::StaticGenerationReport::completed
//! [`StaticPolicyError`]: crate::StaticPolicyError
//! [`StaticGenerationError::failures`]: crate::StaticGenerationError::failures
//! [`NtexExecutor`]: crate::NtexExecutor
