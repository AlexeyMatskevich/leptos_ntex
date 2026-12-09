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
