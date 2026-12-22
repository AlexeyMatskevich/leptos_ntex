//! The routes of a Leptos app as one service, [`leptos_routes_service`],
//! and the [`LeptosRoutes`] trait and [`register_leptos_routes`], which
//! register it on ntex's [`App`] and [`&mut ServiceConfig`].

use leptos::IntoView;
use leptos_router::{Method, SsrMode};
use ntex::error::Failure;
use ntex::service::ServiceFactory;
use ntex::web::{App, AppServices, ServiceConfig, State, WebError, WebRequest, WebServiceFactory};
use std::collections::HashSet;

use crate::entry::{Bound, Unlisted};
use crate::environment::{AppContext, RouteMethod};
use crate::render::{
    async_route, in_order_route, stream_route, stream_route_replacing_blocks,
    unsupported_ssr_mode_route,
};
use crate::routes::{NtexPattern, NtexRouteListing};
use crate::server_fn::handlers::{ServerFnKey, server_fn_route};
use crate::server_fn::registry::server_fn_paths;
use crate::static_routes::handle_static_route;

/// Adds a list of [`NtexRouteListing`]s and a Leptos app to an ntex router,
/// avoiding the need to use wildcards or to define every route manually.
///
/// After the first service of an `App`, and in a scope, register the same
/// routes with `.service(leptos_routes_service(paths, app_fn))`, as
/// [`leptos_routes_service`] says.
///
/// The route of a listing that is not excluded is registered at its
/// [`path`](NtexRouteListing::path). The route of a listing that a
/// `generate_route_list*` function returns for a route that ends with a
/// wildcard is also registered at the [`path`](NtexRouteListing::path) of a
/// route whose path is the segments before the wildcard, `/files` for the
/// route `/files/*rest`, when that path is not `/` and no listing of the
/// same call, excluded or not, has it as its path. Where the route is
/// registered at that path, a route that the application registers there
/// receives each request that it takes when the application registers it
/// before these routes, and only a request that the route of the listing
/// does not take when it registers it after them.
///
/// The route of a listing takes the methods of the listing, `HEAD` with
/// `GET`. A request that no service takes, as a request of another method
/// to the path of a listing is when no other service takes it, goes to the
/// default service of the router that it reached last. In ntex 4.13.4 that
/// router is the `App`, whose services include those registered on a
/// `ServiceConfig` of `App::configure`, or a scope that took the request: a
/// router hands a scope that it holds only a request whose path the prefix
/// of the scope matches and that each guard of the scope accepts, and a
/// request that a guard of the scope rejects stays with the router that
/// holds the scope, where another service can take it and the default
/// service of the scope does not answer it. An `App` or a scope without a
/// default service answers a request to the path of a listing that no service
/// takes with an empty `404`, or `501` when its method is `CONNECT`, and a
/// scope that took the request does not hand it to the default service of the
/// `App`. [`file_and_error_handler`](crate::file_and_error_handler) there
/// answers as the section "Methods" of
/// [`file_and_error_handler_with_context`](crate::file_and_error_handler_with_context)
/// says, and the example of [`leptos_routes_service`] gives it to a scope.
/// To a request that a route which the application registers itself does
/// not take by its method, it answers by that section as well.
///
/// The route of a listing whose mode is `SsrMode::Static` reads
/// `LeptosOptions`, and answers without them, as described for
/// [`file_and_error_handler`](crate::file_and_error_handler).
///
/// The route that the methods of this trait register for the path of a
/// server function is the route of
/// [`handle_server_fns_with_context`](crate::handle_server_fns_with_context),
/// with the `additional_context` of the call, except that it looks the
/// function up by the path that it was registered for, not by the path of the
/// request, so it also serves that path below the prefix of a scope. Each
/// path of these routes is a path that [`server_fn_paths`] returned when the
/// routes were registered: a function registered later at another path has
/// no route of these. When no route of these and no other service takes a
/// request to the path of such a function, the paragraph on the methods of a
/// listing says which default service answers it, and the answer of this
/// crate for a path without a function is that of the route of
/// [`handle_server_fns_with_context`](crate::handle_server_fns_with_context)
/// alone, as its rustdoc says. [`server_fn_paths`] reads the one registry of
/// the process, which belongs to no `App` and to no scope: each call that
/// registers these routes, through a method of this trait,
/// [`leptos_routes_service`], [`leptos_routes_service_with_context`] or
/// [`register_leptos_routes`], makes them from the paths of all the server
/// functions registered with the adapter in the process, whether or not the
/// `app_fn` of the call uses them. A path that is equal to the
/// [`path`](NtexRouteListing::path) of an excluded listing among the `paths`
/// of a call has no route of these among the routes of that call, and the
/// exclusion has no effect on the routes of another call: a path of a
/// function given in the `excluded_routes` of
/// [`generate_route_list_with_exclusions`](crate::generate_route_list_with_exclusions)
/// leaves that function without a route in the call that takes the returned
/// list. An exclusion names a function by its path as [`server_fn_paths`]
/// returns it, `/api/a%20b`, and not by the pattern of its route. The
/// pattern of such a route is its path, with a `/`
/// before a non-empty path that does not begin with one, in which each part
/// that the `/` of the path divide it into is written as
/// [`NtexRouteListing::path`](crate::NtexRouteListing::path) says for a part
/// of the text of a static segment: no character of that path is read in the
/// grammar of the patterns of ntex-router. The route of the path
/// `/api/a%20b` thus takes `/api/a%20b` and not `/api/a%2520b`, and a route
/// whose path has a part that is not UTF-8 after that reading takes no
/// request. As [`NtexRouteListing::path`] says for the route of a listing,
/// the route of the path `/api/m%25FE` does not take `/api/m%FE`. Paths
/// that are not excluded and whose patterns are equal have one route, that
/// of the path first in byte order, and the registration reports them as an
/// error. The route takes every method of its path. A route that the application
/// registers with `App::route` for another method at that path, or at the
/// pattern that puts a parameter (`{name}`) or a tail match (`{tail}*`) in
/// place of the last segment of that path, is reached by a request to that
/// path when the application registers it before these routes, and not when
/// it registers it after them.
///
/// No route and no service of this crate authenticates a request, checks a
/// CSRF token or checks the `Origin` field, whether it runs a server function,
/// of any method, or renders a page. These checks are the application's. An
/// ntex middleware of the `App` or of the scope that holds the routes can make
/// them for a page and for a server function. For a server function, a
/// `#[middleware]` of the function or the function itself can make them; the
/// `#[middleware]` runs for a request that a handler of this crate dispatches
/// to the function, and not for a call of the function on the server, as in
/// the render of a page, which server_fn_macro 0.8.12 under its `ssr` feature
/// makes a call of the body of the function. For a page, its code can make
/// them, and that code does not run for a request that a static route answers
/// with a stored page.
///
/// # Panics
///
/// Both methods of both implementations panic on a thread without a running
/// ntex System and without an open [`RequestScope`](crate::RequestScope), as
/// its rustdoc says.
pub trait LeptosRoutes {
    /// What the methods return: the builder that holds the registered routes.
    type Routed;

    /// Registers routes that have been either
    /// 1. generated by `leptos_router`, or
    /// 2. emitted to handle a server function.
    fn leptos_routes<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static;

    /// Like [`LeptosRoutes::leptos_routes`], but injects additional reactive
    /// context for server-function dispatch and rendering; the section
    /// "Provided context types" of
    /// [the guide on the runtime](crate::guide::runtime) says which contexts
    /// these have.
    ///
    /// Static file hits do not render or run this callback. A request that
    /// joins a static generation that another request already waits for shares
    /// its result and context. A miss starting a new generation supplies its
    /// callbacks for subsequent regeneration events; the existing subscription
    /// keeps its original scope.
    fn leptos_routes_with_context<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        additional_context: impl Fn() + 'static + Clone + Send,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static;
}

impl<St, In, Out, M, F> LeptosRoutes for App<St, In, Out, M, F>
where
    St: State,
    In: 'static,
    Out: 'static,
    F: ServiceFactory<
            St,
            WebRequest<In>,
            Res = WebRequest<Out>,
            Error = WebError<St, St::Error>,
            InitError = Failure,
        >,
{
    type Routed = AppServices<St, In, Out, M, F>;

    fn leptos_routes<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static,
    {
        self.leptos_routes_with_context(paths, || {}, app_fn)
    }

    fn leptos_routes_with_context<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        additional_context: impl Fn() + 'static + Clone + Send,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static,
    {
        self.service(leptos_routes_service_with_context(
            paths,
            additional_context,
            app_fn,
        ))
    }
}

impl<St, In> LeptosRoutes for &mut ServiceConfig<St, In>
where
    St: State,
    In: 'static,
{
    type Routed = Self;

    fn leptos_routes<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static,
    {
        self.leptos_routes_with_context(paths, || {}, app_fn)
    }

    fn leptos_routes_with_context<IV>(
        self,
        paths: Vec<NtexRouteListing>,
        additional_context: impl Fn() + 'static + Clone + Send,
        app_fn: impl Fn() -> IV + Clone + Send + 'static,
    ) -> Self::Routed
    where
        IV: IntoView + 'static,
    {
        self.service(leptos_routes_service_with_context(
            paths,
            additional_context,
            app_fn,
        ))
    }
}

/// The routes that [`LeptosRoutes::leptos_routes`] registers, as one
/// service that the application registers with the `service` method of an
/// `App`, a `ServiceConfig` or a scope, before or after their first service.
/// The rustdoc of [`LeptosRoutes`] says which routes these are.
/// Here the scope has `file_and_error_handler` as its default service:
///
/// ```no_run
/// use leptos::{config::LeptosOptions, prelude::*};
/// use leptos_ntex_unofficial::{file_and_error_handler, generate_route_list, leptos_routes_service};
/// use ntex::web::{self, App};
///
/// # fn app() -> impl IntoView { "" }
/// # fn shell(_: LeptosOptions) -> impl IntoView { app() }
/// # fn run() {
/// let routes = generate_route_list(app);
/// let _ = App::default().service(
///     web::scope("/app")
///         .service(leptos_routes_service(routes, app))
///         .default_service(file_and_error_handler(shell)),
/// );
/// # }
/// ```
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn leptos_routes_service<IV, St, In>(
    paths: Vec<NtexRouteListing>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
) -> impl WebServiceFactory<St, In>
where
    IV: IntoView + 'static,
    St: State,
    In: 'static,
{
    leptos_routes_service_with_context(paths, || {}, app_fn)
}

/// The routes that [`LeptosRoutes::leptos_routes_with_context`] registers,
/// as one service, as [`leptos_routes_service`] says.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn leptos_routes_service_with_context<IV, St, In>(
    paths: Vec<NtexRouteListing>,
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
) -> impl WebServiceFactory<St, In>
where
    IV: IntoView + 'static,
    St: State,
    In: 'static,
{
    registration(move || {
        let mut services = Vec::new();
        let additional_context = AppContext::new(additional_context);
        let excluded = paths
            .iter()
            .filter(|p| p.exclude)
            .map(NtexRouteListing::path)
            .collect::<HashSet<_>>();
        // The patterns that the listings of this call name, which a listing
        // of a wildcard does not take as its alias.
        let claimed = paths
            .iter()
            .map(NtexRouteListing::path)
            .collect::<HashSet<_>>();

        let functions = server_fn_paths()
            .map(|(path, _)| path)
            .filter(|path| !excluded.contains(path));
        for route in NtexPattern::literals(functions) {
            if !route.others.is_empty() {
                crate::diag::report(crate::diag::Level::Error, || {
                    let paths = std::iter::once(route.path)
                        .chain(route.others.iter().copied())
                        .map(|path| format!("`{path}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "the paths of server functions {paths} have one route pattern `{}`; \
                         its route serves the function of `{}`",
                        route.pattern.primary(),
                        route.path,
                    )
                });
            }
            services.push(crate::entry::resource(
                &route.pattern,
                vec![server_fn_route(
                    ServerFnKey::Registered(route.path),
                    additional_context.clone(),
                )],
                Unlisted::MethodNotAllowed,
            ));
        }

        for listing in paths.iter().filter(|p| !p.exclude) {
            let routes = listing
                .methods()
                .map(|method| {
                    listing_route(listing, method, additional_context.clone(), app_fn.clone())
                })
                .collect();
            services.push(crate::entry::resource(
                &listing.pattern.unclaimed(&claimed),
                routes,
                Unlisted::ToFallback,
            ));
        }
        services
    })
}

/// The route of `listing` for `method`, built by the handler of the
/// [`SsrMode`] of the listing.
fn listing_route<IV, St, In>(
    listing: &NtexRouteListing,
    method: Method,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
) -> Bound<St, In>
where
    St: State,
    In: 'static,
    IV: IntoView + 'static,
{
    let mode = listing.mode();
    let provided = RouteMethod::LISTING;
    if matches!(mode, SsrMode::Static(_)) {
        return handle_static_route(
            method,
            additional_context,
            app_fn,
            listing.regenerate.clone(),
            listing.runtime.clone(),
        );
    }
    match mode {
        SsrMode::OutOfOrder => stream_route(additional_context, app_fn, method, provided),
        SsrMode::PartiallyBlocked => {
            stream_route_replacing_blocks(additional_context, app_fn, method, true, provided)
        }
        SsrMode::InOrder => in_order_route(additional_context, app_fn, method, provided),
        SsrMode::Async => async_route(additional_context, app_fn, method, provided),
        // Static modes are handled above. This catch-all
        // also returns a typed 500 if a future dependency
        // adds a mode this integration cannot render.
        ref mode => unsupported_ssr_mode_route(method, mode),
    }
}

/// Runs `register`, the registration of a call of
/// [`leptos_routes_service_with_context`], which owns the arguments of
/// that call, after [`registration_scope`](crate::request::registration_scope),
/// under the [`app_run`](crate::routes::walk_gate::app_run) of the gate of the
/// route walks: the clones that it makes of them, and their destruction after
/// the values of its own, run under it.
fn registration<R>(register: impl FnOnce() -> R) -> R {
    crate::request::registration_scope();
    let _app = crate::routes::walk_gate::app_run();
    register()
}

/// Registers the Leptos route list on an ntex [`ServiceConfig`].
///
/// Convenience function that calls [`LeptosRoutes::leptos_routes`] on a
/// configuration object, for use from inside an [`App::configure`] closure.
/// It hides the verbose `App<St, In, Out, M, F>` bounds, so this is the
/// registration path most applications should copy. The rustdoc of
/// [`LeptosRoutes`] says which routes these are, and in `Scope::configure`
/// the scope holds them in the sense of that rustdoc. It also says that these
/// routes neither authenticate a request nor check a CSRF token or the
/// `Origin` field, and where the application makes these checks.
///
/// ```no_run
/// use leptos::prelude::*;
/// use leptos_ntex_unofficial::{generate_route_list, register_leptos_routes};
/// use ntex::web::{self, App as NtexApp};
///
/// # fn app() -> impl IntoView { "" }
/// # fn shell() -> impl IntoView { "" }
/// fn main() -> std::io::Result<()> {
///     ntex::rt::System::new(
///         "leptos-ntex",
///         leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
///     )
///     .block_on(run())
/// }
///
/// async fn run() -> std::io::Result<()> {
///     let routes = generate_route_list(app);
///     web::server(move |_: &()| {
///         let routes = routes.clone();
///         async move {
///             NtexApp::new().configure(move |cfg| {
///                 register_leptos_routes(cfg, routes.clone(), shell);
///             })
///         }
///     })
///     .bind(("127.0.0.1", 3000), ntex::SharedCfg::default())?
///     .run()
///     .await
/// }
/// ```
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn register_leptos_routes<IV, St, In>(
    cfg: &mut ServiceConfig<St, In>,
    paths: Vec<NtexRouteListing>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
) where
    St: State,
    In: 'static,
    IV: IntoView + 'static,
{
    cfg.leptos_routes(paths, app_fn);
}
