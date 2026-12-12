//! Runtime and context: the reference for an operator.
//!
//! The documentation of [`RequestScope`] says when the adapter opens the
//! request scope of a thread itself and when it closes such a scope. On the
//! thread of the System, where `test::init_service`, a test under
//! `#[ntex::test]` and a [`try_generate`] in `main` run, that scope closes when
//! the System returns. The
//! documentation of [`RequestScope`] says what such a scope ends and what it
//! leaves until the process exits, which reactive scopes belong to a scope,
//! which closes of a scope end them, and, for a scope closed in the root future
//! of a System, as that documentation names it, what the page that
//! [`handle_response_inner`] renders answers and the body of its response sees
//! then. That documentation also says what registering a route of the adapter
//! that runs the application does on a thread without a running ntex System,
//! and what such a route and [`handle_response_inner`] answer to a request
//! there while no scope is open. The rustdoc of [`RequestRuntime`] says what
//! that Runner adds, the rustdoc of [`Request`] how the application reads the
//! native request, and the section "Scopes opened by hand" of the
//! documentation of [`RequestScope`] how to keep a scope for synchronous
//! embedding.
//!
//! A panic of application code while the adapter answers a request does not unwind
//! into the ntex runtime. That covers what the handler of a route that a function
//! of this crate builds runs, what the future that [`handle_response_inner`] returns
//! runs, the reactive scopes of a request that the documentation of [`NtexExecutor`]
//! lists, with the `on_cleanup` hooks that run when such a scope ends, the tasks
//! spawned through [`NtexExecutor`] or the `Server::spawn` of [`NtexServerFnBackend`],
//! as their documentation says, the render of a page of a static route for the
//! cache misses that wait for its generation, and the service that
//! [`get_server_fn_service`] returns, as the documentation of that function says.
//! Apart from a panic of such an `on_cleanup` hook, the request is answered as the
//! documentation of [`PanicResponse`] says. A panic of an `on_cleanup` hook that the
//! `additional_context` callback of a route built by
//! [`render_app_async_with_context`] registers leaves the answer as it is and is
//! reported once. Another request in progress on the same worker is still answered.
//! A panic of the destructor of a value of the application while another panic
//! unwinds, whatever raised that other panic, can still end the process. That
//! holds as well for the destructors of the work that a page registered with
//! `SharedContext::defer_stream` and that its render never began to await: the
//! adapter leaves that work to Leptos.
//! A panic in a poll or in the destructor of the body of the request to such a route
//! or to that future, such as a stream that a middleware of the application puts in
//! place of that body, does not unwind into the ntex runtime when that route or that
//! future reads or drops that body at one of the times that the documentation of
//! [`LeptosServerFnConfig::payload_limit`] lists: the panic is reported once, and,
//! when it happens before that route or that future hands the head of its response
//! to ntex, the request is answered as the documentation of [`PanicResponse`] says. A
//! panic in the destructor of that body when it is dropped unread otherwise, while
//! that route or that future still holds it, is reported once and does not unwind
//! into the ntex runtime either. The reader of the body of a request over HTTP/1
//! whose head does not have the upgrade flag, which the route of a server function
//! hands to its service as the documentation of
//! [`LeptosServerFnConfig::payload_limit`] says, reports nothing of a panic in a poll
//! of that body, or in the destructor of that body at its end or at an error of it:
//! it resumes the panic in the poll of the reader in which it happened, and the
//! route reads nothing more of that body.
//! State that the application shares between requests may be left inconsistent by
//! the panic; report the failure from the application's own code if the process
//! must stop. The documentation of [`NtexExecutor`] says under which reactive Owner
//! the tasks spawned through it run and, for each scope that it names, that a panic
//! of such a task spawned in the scope stops it, and what sees that stop. The
//! documentation of [`NtexServerFnBackend`] says when a panic of a task of its
//! `Server::spawn` stops such a scope, and what the stop of the reactive scope of a
//! request does to the tasks that keep it.
//!
//! The rustdoc of [`RequestScope`] says what reclaims the native entry of a
//! [`Request`] whose final handle is dropped on another thread: in the scope of
//! [`RequestRuntime`], in a scope opened by hand and in the scope that the
//! adapter opens. Scope shutdown releases remaining entries
//! even if an application retained handles or the runtime retained a pending
//! task, except where the scope that the adapter opens leaves them, as the
//! documentation of [`RequestScope`] says.
//!
//! Native requests and response bodies still require polling, access and
//! destruction on their origin thread; the rustdoc of [`NtexRequest`] says how its
//! values and those of [`NtexServerResponse`] move between threads, and the rustdoc
//! of [`handle_response_inner`] says the same of the future that it returns.
//!
//! Executor installation and server-function registration are process-wide.
//! [`try_init_executor`] does not validate that the calling thread is currently
//! running a compatible runtime. The
//! rustdoc of [`LeptosRoutes`] says for which server functions of the process a
//! call that registers the routes of Leptos makes a route, and what an excluded
//! listing of that call changes. The documentation of [`NtexServerFnBackend`]
//! says on which `#[server]` functions of the binary to name it and which other
//! integration not to link into the binary. The rustdoc of
//! [`generate_route_list`] says which calls, polls and destructions of application
//! code that this adapter makes a walk of the `generate_route_list*` functions
//! does not overlap, and which lock not to hold while calling them or while
//! making those calls, polls and destructions.
//!
//! # Provided context types
//!
//! The adapter runs application code in the four kinds of places below. In
//! each, it provides the contexts that the item of the place names before it
//! calls the `additional_context` of the place, unless the item says
//! otherwise. Of the contexts that this section names, the adapter provides
//! to a place only those that its item names.
//!
//! - A page that the adapter renders: the page of the route of a listing that
//!   [`LeptosRoutes`], [`leptos_routes_service`],
//!   [`leptos_routes_service_with_context`] or [`register_leptos_routes`]
//!   registers, of a route of a `render_app_*` function and of
//!   [`handle_response_inner`], the shell of [`file_and_error_handler`] and
//!   [`file_and_error_handler_with_context`], and a static page. Its
//!   `additional_context` and its view have
//!   `leptos_router::location::RequestUrl`, `leptos_meta::ServerMetaContext`,
//!   [`ResponseOptions`], [`Request`], the server redirect of
//!   `leptos_router`, as the rustdoc of [`redirect`] says, and the nonce that
//!   `leptos::nonce::use_nonce` returns. A static page has
//!   `leptos_router::Method::Get`, also when its route is listed for another
//!   method, and its request is the one that
//!   [the guide on static routes](crate::guide::static_routes) describes. The
//!   page of the route of a listing whose mode is not `SsrMode::Static` has,
//!   as `leptos_router::Method`, the method of the listing that the route is
//!   registered for, `Method::Get` also to a `HEAD` request; the other pages
//!   have no `Method`. With the feature `islands-router`, a page whose
//!   request has an `Islands-Router` field, unless it is a static page, also
//!   has `leptos::hydration::IslandsRouterNavigation`, which the adapter provides
//!   after `additional_context` returns: the view has it, and
//!   `additional_context` does not.
//! - The file that [`file_and_error_handler_with_context`] finds, and its
//!   refusal for no acceptable representation: its `additional_context` has
//!   [`Request`] and [`ResponseOptions`].
//! - Application code without a request: the `additional_context` and the
//!   `app_fn` of the walk of the routes by the `generate_route_list*`
//!   functions, and, in [`try_generate`], its call of `additional_context`
//!   before it resolves the paths of the static routes and the
//!   `prerender_params` that it calls. They have a `RequestUrl`, a
//!   [`ResponseOptions`] and a `ServerMetaContext` that belong to no request.
//! - The dispatch of a server function by [`handle_server_fns`],
//!   [`handle_server_fns_with_context`] and by the route of a server
//!   function that [`LeptosRoutes`], [`leptos_routes_service`],
//!   [`leptos_routes_service_with_context`] or [`register_leptos_routes`]
//!   registers: the `additional_context` of the route, the `Service::run` of
//!   each middleware of the function and the function have [`Request`] and
//!   [`ResponseOptions`]. The `#[middleware]` expressions of the function and
//!   the `Layer::layer` of each middleware, which the route runs for each
//!   request that it dispatches to the function, run before the adapter
//!   provides these: the adapter gives them no reactive Owner and no context.
//!
//! [`RequestScope`]: crate::RequestScope
//! [`RequestRuntime`]: crate::RequestRuntime
//! [`Request`]: crate::Request
//! [`try_generate`]: crate::StaticRouteGenerator::try_generate
//! [`handle_response_inner`]: crate::handle_response_inner
//! [`NtexExecutor`]: crate::NtexExecutor
//! [`NtexServerFnBackend`]: crate::NtexServerFnBackend
//! [`get_server_fn_service`]: crate::get_server_fn_service
//! [`PanicResponse`]: crate::PanicResponse
//! [`render_app_async_with_context`]: crate::render_app_async_with_context
//! [`LeptosServerFnConfig::payload_limit`]: crate::LeptosServerFnConfig::payload_limit
//! [`NtexRequest`]: crate::NtexRequest
//! [`NtexServerResponse`]: crate::NtexServerResponse
//! [`try_init_executor`]: crate::try_init_executor
//! [`LeptosRoutes`]: crate::LeptosRoutes
//! [`generate_route_list`]: crate::generate_route_list
//! [`leptos_routes_service`]: crate::leptos_routes_service
//! [`leptos_routes_service_with_context`]: crate::leptos_routes_service_with_context
//! [`register_leptos_routes`]: crate::register_leptos_routes
//! [`file_and_error_handler`]: crate::file_and_error_handler
//! [`file_and_error_handler_with_context`]: crate::file_and_error_handler_with_context
//! [`ResponseOptions`]: crate::ResponseOptions
//! [`redirect`]: crate::redirect
//! [`handle_server_fns`]: crate::handle_server_fns
//! [`handle_server_fns_with_context`]: crate::handle_server_fns_with_context
