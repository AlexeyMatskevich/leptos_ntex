//! The contexts that the adapter provides to application code, by the kind
//! of entry point that runs it.

use leptos::context::provide_context;
use leptos::hydration::IslandsRouterNavigation;
use leptos_meta::ServerMetaContext;
use leptos_router::{Method, components::provide_server_redirect, location::RequestUrl};

use crate::render::PageUrl;
use crate::request::Request;
use crate::response::{ResponseOptions, redirect};
use crate::server_fn::websocket::ConnectionScope;

/// The `additional_context` callback of the application. Only
/// [`Environment::provide`] runs it.
#[derive(Clone)]
pub(crate) struct AppContext<C>(C);

impl<C> AppContext<C> {
    /// The callback `callback`.
    pub(crate) fn new(callback: C) -> Self {
        Self(callback)
    }

    /// The same callback, borrowed.
    pub(crate) fn by_ref(&self) -> AppContext<&C> {
        AppContext(&self.0)
    }
}

/// The family of a route, which decides whether [`Environment::provide`]
/// provides the method of the route as a [`Method`] context to the page
/// that a route of the family renders: [`RouteMethod::of`].
#[derive(Clone, Copy)]
pub(crate) struct RouteMethod(Family);

/// A family of routes.
#[derive(Clone, Copy)]
enum Family {
    /// [`RouteMethod::LISTING`].
    Listing,
    /// [`RouteMethod::BUILDER`].
    Builder,
}

impl RouteMethod {
    /// The routes of `leptos_routes_service_with_context` for a listing, and the
    /// static renders of the static routes of a route list.
    pub(crate) const LISTING: RouteMethod = RouteMethod(Family::Listing);
    /// The routes of the `render_app_*_with_context` builders.
    pub(crate) const BUILDER: RouteMethod = RouteMethod(Family::Builder);

    /// The method of the page that a route of this family renders for
    /// `method`: `method` for [`RouteMethod::LISTING`], and none for
    /// [`RouteMethod::BUILDER`].
    pub(crate) fn of(self, method: Method) -> PageMethod {
        match self.0 {
            Family::Listing => PageMethod(Some(method)),
            Family::Builder => PageMethod(None),
        }
    }
}

/// The [`Method`] that [`Environment::provide`] provides to a page, if any:
/// [`RouteMethod::of`] gives it for the page of a route, and
/// [`PageMethod::UNROUTED`] for a page of no route.
pub(crate) struct PageMethod(Option<Method>);

impl PageMethod {
    /// No method.
    pub(crate) const UNROUTED: PageMethod = PageMethod(None);
}

/// The mark of the contexts of a page, which [`redirect`] reads. Only
/// [`Environment::provide`] makes one, for [`Environment::Page`].
#[derive(Clone)]
pub(crate) struct PageRender(());

/// The kind of entry point that runs application code, with the values of
/// the contexts that it provides there.
pub(crate) enum Environment {
    /// The render of a page: by a route of `render_app_*` or of
    /// `leptos_routes_service_with_context`, by `handle_response_inner`, by the shell of the file
    /// fallback, or by a static generation.
    Page {
        /// The URL that the Leptos router reads.
        url: PageUrl,
        /// The request of the page.
        request: Request,
        /// The meta context of the page.
        meta: ServerMetaContext,
        /// The response options of the page.
        options: ResponseOptions,
        /// The [`PageMethod`] of the page.
        method: PageMethod,
        /// Whether [`Environment::provide`] provides
        /// [`IslandsRouterNavigation`].
        islands_navigation: bool,
    },
    /// The file that the file fallback serves, or its refusal for no
    /// acceptable representation.
    File {
        /// The request of the file.
        request: Request,
        /// The response options of the file.
        options: ResponseOptions,
    },
    /// Application code without a request: the walk of the routes of the
    /// `generate_route_list*` functions, and the resolution of the paths of
    /// the static routes by `try_generate`.
    Discovery,
    /// The dispatch of a server function.
    ServerFn {
        /// The request of the function.
        request: Request,
        /// The response options of the function.
        options: ResponseOptions,
        /// The scope of a connection that the function upgrades.
        connection: ConnectionScope,
    },
}

impl Environment {
    /// Provides the contexts of this kind of entry point on the current
    /// Owner and runs `callback` among them:
    ///
    /// - [`Environment::Page`]: [`RequestUrl`] of its URL, its
    ///   [`ServerMetaContext`], its [`ResponseOptions`], its [`Request`],
    ///   the server redirect of [`redirect`], a [`PageRender`], a nonce, its
    ///   [`Method`] when it has one, then `callback`, then
    ///   [`IslandsRouterNavigation`] when `islands_navigation`;
    /// - [`Environment::File`]: its [`Request`], its [`ResponseOptions`],
    ///   then `callback`;
    /// - [`Environment::Discovery`]: a [`RequestUrl`], a
    ///   [`ResponseOptions`], a [`ServerMetaContext`], then `callback`;
    /// - [`Environment::ServerFn`]: its [`Request`], its
    ///   [`ConnectionScope`], its [`ResponseOptions`], then `callback`.
    ///
    /// Two contexts of the adapter are provided elsewhere: the key of a
    /// life, by `Life::install` in `src/owner.rs`, and the lazy prefetches
    /// of a page, by `render_page` in `src/response.rs`.
    ///
    /// The section "Provided context types" of [`crate::guide::runtime`]
    /// tells the application what this function provides.
    #[allow(
        clippy::disallowed_methods,
        reason = "the library provides the contexts of application code here"
    )]
    pub(crate) fn provide(self, callback: AppContext<impl FnOnce()>) {
        match self {
            Environment::Page {
                url,
                request,
                meta,
                options,
                method,
                islands_navigation,
            } => {
                provide_context(RequestUrl::new(url.as_str()));
                provide_context(meta);
                provide_context(options);
                provide_context(request);
                provide_server_redirect(redirect);
                provide_context(PageRender(()));
                leptos::nonce::provide_nonce();
                if let Some(method) = method.0 {
                    provide_context(method);
                }
                (callback.0)();
                if islands_navigation {
                    provide_context(IslandsRouterNavigation);
                }
            }
            Environment::File { request, options } => {
                provide_context(request);
                provide_context(options);
                (callback.0)();
            }
            Environment::Discovery => {
                provide_context(RequestUrl::new(""));
                provide_context(ResponseOptions::default());
                provide_context(ServerMetaContext::new().0);
                (callback.0)();
            }
            Environment::ServerFn {
                request,
                options,
                connection,
            } => {
                provide_context(request);
                provide_context(connection);
                provide_context(options);
                (callback.0)();
            }
        }
    }
}
