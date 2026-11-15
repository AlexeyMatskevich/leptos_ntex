//! The routes and services of the adapter in each place of an ntex
//! application that takes them: an `App` before and after its first service,
//! a `ServiceConfig`, and a scope before and after its first service, with
//! any application state and any request state that a filter sets.
//!
//! [`services`] and [`routes`] name every function of the adapter that
//! builds a service or a route, generic over the states with no other bound,
//! and each place has a function generic over the bounds of the `impl` block
//! of ntex that gives the place its `service` and `route`. The leaves run
//! each place with the state `()` and with a state of its own behind a
//! filter, and request the same paths of each.

mod support;

use leptos_ntex_unofficial as adapter;

use adapter::LeptosRoutes as _;
use leptos::prelude::*;
use leptos_router::{Method, SsrMode};
use lets_expect::*;
use ntex::error::Failure;
use ntex::http::{Method as HttpMethod, header};
use ntex::service::ServiceFactory;
use ntex::web::{
    self, App, AppServices, Route, Scope, ScopeServices, ServiceConfig, State, WebAppConfig,
    WebError, WebRequest, WebServiceFactory, test,
};
use std::convert::Infallible;

/// The prefix of the scope of the places in a scope.
const PREFIX: &str = "/app";

/// The marker of the body of each kind of answer.
const PAGE: &str = "registration-page";
const CONTEXT: &str = "registration-context";
const FUNCTION: &str = "registration-function";
const FILE: &str = "registration-file";
const SHELL: &str = "registration-shell";

/// What answered a request, by the marker in the body of the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    /// The page, rendered without the additional context.
    Page,
    /// The page, rendered with the additional context.
    Context,
    /// The server function.
    Function,
    /// The file of the package directory.
    File,
    /// The shell of the file fallback.
    Shell,
    /// None of these.
    Other,
}

/// Where the application registers the adapter.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// `App::service`, before the first service of the application.
    App,
    /// `LeptosRoutes` on an `App` before its first service.
    AppThroughTheTrait,
    /// `AppServices::service`, after the first service of the application.
    AppServices,
    /// `ServiceConfig::service`, inside `App::configure`.
    ServiceConfig,
    /// `LeptosRoutes` on `&mut ServiceConfig`.
    ServiceConfigThroughTheTrait,
    /// `register_leptos_routes` on `&mut ServiceConfig`.
    ServiceConfigThroughRegisterLeptosRoutes,
    /// `Scope::service`, before the first service of a scope.
    Scope,
    /// `ScopeServices::service`, after the first service of a scope.
    ScopeServices,
}

impl Place {
    /// The prefix of the paths of the adapter in this place.
    fn prefix(self) -> &'static str {
        match self {
            Self::Scope | Self::ScopeServices => PREFIX,
            _ => "",
        }
    }
}

/// The states of the application.
#[derive(Clone, Copy, Debug)]
enum States {
    /// The application state `()`, without a filter: the request state `()`.
    Unit,
    /// The application state [`Bare`], with a filter that sets the request
    /// state [`Visitor`].
    OfItsOwn,
}

/// An application state whose error domain is its own.
#[derive(Clone)]
struct Bare;

/// The error domain of [`Bare`].
#[derive(Debug)]
struct BareError;

impl State for Bare {
    type Error = BareError;
}

/// The request state that the filter of [`States::OfItsOwn`] sets.
struct Visitor;

/// The additional context of the routes of
/// `leptos_routes_service_with_context`.
#[derive(Clone)]
struct Marker(&'static str);

#[component]
fn Page() -> impl IntoView {
    let text = use_context::<Marker>().map_or(PAGE, |Marker(text)| text);
    view! { <p>{text}</p> }
}

#[server(name = Echo, prefix = "/registration-places", endpoint = "echo", server = adapter::NtexServerFnBackend)]
async fn echo() -> Result<String, ServerFnError> {
    Ok(FUNCTION.to_owned())
}

/// The listing of the page at `path`.
fn listing(path: &str) -> Vec<adapter::NtexRouteListing> {
    vec![adapter::NtexRouteListing::new(
        path.to_owned(),
        SsrMode::OutOfOrder,
        [Method::Get],
        vec![],
    )]
}

/// The shell of the file fallback.
fn shell(_: LeptosOptions) -> impl IntoView {
    view! { <p>{SHELL}</p> }
}

/// The page routes and the server functions with and without the
/// additional context, after the package directory.
fn services<St: State, In: 'static>(options: &LeptosOptions) -> impl WebServiceFactory<St, In> {
    (
        adapter::site_pkg_dir_service(options),
        adapter::leptos_routes_service(listing("/page"), Page),
        adapter::leptos_routes_service_with_context(
            listing("/context"),
            || provide_context(Marker(CONTEXT)),
            Page,
        ),
    )
}

/// What [`services`] holds besides the routes of `/page`, for the places
/// that register those routes through `LeptosRoutes` or
/// `register_leptos_routes`.
fn rest<St: State, In: 'static>(options: &LeptosOptions) -> impl WebServiceFactory<St, In> {
    (
        adapter::site_pkg_dir_service(options),
        adapter::leptos_routes_service_with_context(
            listing("/context"),
            || provide_context(Marker(CONTEXT)),
            Page,
        ),
    )
}

/// One route of each function of the adapter that returns a route.
fn routes<St: State, In: 'static>() -> Vec<Route<St, In>> {
    vec![
        adapter::render_app_to_stream(Page, Method::Get),
        adapter::render_app_to_stream_in_order(Page, Method::Get),
        adapter::render_app_async(Page, Method::Get),
        adapter::render_app_to_stream_with_context(|| {}, Page, Method::Get),
        adapter::render_app_to_stream_with_context_and_replace_blocks(
            || {},
            Page,
            Method::Get,
            true,
        ),
        adapter::render_app_to_stream_in_order_with_context(|| {}, Page, Method::Get),
        adapter::render_app_async_with_context(|| {}, Page, Method::Get),
        adapter::handle_server_fns(),
        adapter::handle_server_fns_with_context(|| {}),
        adapter::file_and_error_handler(shell),
        adapter::file_and_error_handler_with_context(|| {}, shell),
    ]
}

/// The path of the route of [`routes`] at `index`.
fn route_path(index: usize) -> String {
    format!("/route-{index}")
}

/// The path of the file fallback.
const FALLBACK: &str = "/{tail}*";

/// [`routes`] and the file fallback, after `services`, on an `App`.
fn on_app<St, In, Out, M, F>(
    app: App<St, In, Out, M, F>,
    through_the_trait: bool,
    options: &LeptosOptions,
) -> AppServices<St, In, Out, M, F>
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
    let app = if through_the_trait {
        app.leptos_routes(listing("/page"), Page)
            .service(rest::<St, Out>(options))
    } else {
        app.service(services::<St, Out>(options))
    };
    routed_app_services(app)
}

/// [`services`], [`routes`] and the file fallback on `AppServices`.
fn on_app_services<St, In, Out, M, F>(
    app: AppServices<St, In, Out, M, F>,
    options: &LeptosOptions,
) -> AppServices<St, In, Out, M, F>
where
    St: State,
    Out: 'static,
    F: ServiceFactory<
            St,
            WebRequest<In>,
            Res = WebRequest<Out>,
            Error = WebError<St, St::Error>,
            InitError = Failure,
        >,
{
    routed_app_services(app.service(services::<St, Out>(options)))
}

/// [`routes`] and the file fallback on `AppServices`.
fn routed_app_services<St, In, Out, M, F>(
    app: AppServices<St, In, Out, M, F>,
) -> AppServices<St, In, Out, M, F>
where
    St: State,
    Out: 'static,
    F: ServiceFactory<
            St,
            WebRequest<In>,
            Res = WebRequest<Out>,
            Error = WebError<St, St::Error>,
            InitError = Failure,
        >,
{
    routes::<St, Out>()
        .into_iter()
        .enumerate()
        .fold(app, |app, (index, route)| {
            app.route(&route_path(index), route)
        })
        .route(FALLBACK, adapter::file_and_error_handler(shell))
}

/// How the routes of `/page` reach a `ServiceConfig`.
#[derive(Clone, Copy, Debug)]
enum ConfigEntry {
    Service,
    Trait,
    RegisterLeptosRoutes,
}

/// The services, [`routes`] and the file fallback on a `ServiceConfig`.
fn on_config<St: State, In: 'static>(
    cfg: &mut ServiceConfig<St, In>,
    entry: ConfigEntry,
    options: &LeptosOptions,
) {
    match entry {
        ConfigEntry::Service => {
            cfg.service(services::<St, In>(options));
        }
        ConfigEntry::Trait => {
            cfg.leptos_routes(listing("/page"), Page)
                .service(rest::<St, In>(options));
        }
        ConfigEntry::RegisterLeptosRoutes => {
            adapter::register_leptos_routes(cfg, listing("/page"), Page);
            cfg.service(rest::<St, In>(options));
        }
    }
    for (index, route) in routes::<St, In>().into_iter().enumerate() {
        cfg.route(&route_path(index), route);
    }
    cfg.route(FALLBACK, adapter::file_and_error_handler(shell));
}

/// [`services`], [`routes`] and the file fallback on a `Scope`.
fn on_scope<St, In, Out, M, F>(
    scope: Scope<St, In, Out, M, F>,
    options: &LeptosOptions,
) -> ScopeServices<St, In, Out, M, F>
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
    routed_scope_services(scope.service(services::<St, Out>(options)))
}

/// [`services`], [`routes`] and the file fallback on `ScopeServices`.
fn on_scope_services<St, In, Out, M, F>(
    scope: ScopeServices<St, In, Out, M, F>,
    options: &LeptosOptions,
) -> ScopeServices<St, In, Out, M, F>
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
    routed_scope_services(scope.service(services::<St, Out>(options)))
}

/// [`routes`] and the file fallback on `ScopeServices`.
fn routed_scope_services<St, In, Out, M, F>(
    scope: ScopeServices<St, In, Out, M, F>,
) -> ScopeServices<St, In, Out, M, F>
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
    routes::<St, Out>()
        .into_iter()
        .enumerate()
        .fold(scope, |scope, (index, route)| {
            scope.route(&route_path(index), route)
        })
        .route(FALLBACK, adapter::file_and_error_handler(shell))
}

/// `app` with the adapter registered in `place`.
fn registered<St, In, Out, M, F>(
    app: App<St, In, Out, M, F>,
    place: Place,
    options: &LeptosOptions,
) -> AppServices<St, In, Out, M, F>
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
    let in_config = |entry| move |cfg: &mut ServiceConfig<St, Out>| on_config(cfg, entry, options);
    match place {
        Place::App => on_app(app, false, options),
        Place::AppThroughTheTrait => on_app(app, true, options),
        Place::AppServices => on_app_services(app.configure(|_| ()), options),
        Place::ServiceConfig => app.configure(in_config(ConfigEntry::Service)),
        Place::ServiceConfigThroughTheTrait => app.configure(in_config(ConfigEntry::Trait)),
        Place::ServiceConfigThroughRegisterLeptosRoutes => {
            app.configure(in_config(ConfigEntry::RegisterLeptosRoutes))
        }
        Place::Scope => app.service(on_scope(web::scope::<St, Out, _>(PREFIX), options)),
        Place::ScopeServices => app.service(on_scope_services(
            web::scope::<St, Out, _>(PREFIX).configure(|_| ()),
            options,
        )),
    }
}

/// The filter of [`States::OfItsOwn`].
async fn admit(req: WebRequest<()>) -> Result<WebRequest<Visitor>, Infallible> {
    Ok(req.map_state(|()| Visitor))
}

/// The paths that [`answers`] requests below the prefix of the place, with
/// their methods and the media type that each request accepts.
const REQUESTS: [(HttpMethod, &str, &str); 6] = [
    (HttpMethod::GET, "/page", "text/html"),
    (HttpMethod::GET, "/context", "text/html"),
    (HttpMethod::GET, "/route-0", "text/html"),
    (
        HttpMethod::POST,
        "/registration-places/echo",
        "application/json",
    ),
    (HttpMethod::GET, "/pkg/app.js", "*/*"),
    (HttpMethod::GET, "/missing", "text/html"),
];

/// The status and the kind of body of the answer to each of [`REQUESTS`]
/// of an application whose states are `states`, with the adapter in
/// `place`.
fn answers(place: Place, states: States) -> Vec<(u16, Body)> {
    support::runtime::run(move || async move {
        let root = support::root::TempRoot::new("registration_places");
        std::fs::create_dir(root.join("pkg")).expect("the package directory is created");
        std::fs::write(root.join("pkg").join("app.js"), FILE).expect("the file is written");
        let options = LeptosOptions::builder()
            .output_name("registration_places")
            .site_root(root.path().to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let config = WebAppConfig::new().set_value(options.clone());
        match states {
            States::Unit => {
                let app = App::new().with_config(config);
                requested(
                    test::init_service(registered(app, place, &options)).await,
                    place,
                )
                .await
            }
            States::OfItsOwn => {
                let app = App::<Bare>::new().with_config(config).filter(admit);
                requested(
                    test::init_service_st(Bare, registered(app, place, &options)).await,
                    place,
                )
                .await
            }
        }
    })
}

/// The status and the kind of body of the answer of `app` to each of
/// [`REQUESTS`] below the prefix of `place`.
async fn requested<E: std::fmt::Debug + 'static>(
    app: ntex::Pipeline<ntex::http::Request, ntex::web::HttpResponse, E>,
    place: Place,
) -> Vec<(u16, Body)> {
    let mut answers = Vec::new();
    for (method, path, accepted) in REQUESTS {
        let request = test::TestRequest::with_uri(&format!("{}{path}", place.prefix()))
            .method(method)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, accepted)
            .to_request();
        let response = test::call_service(&app, request).await;
        let status = response.status().as_u16();
        let body = String::from_utf8_lossy(&test::read_body(response).await).into_owned();
        let kind = [
            (CONTEXT, Body::Context),
            (PAGE, Body::Page),
            (FUNCTION, Body::Function),
            (FILE, Body::File),
            (SHELL, Body::Shell),
        ]
        .into_iter()
        .find(|(marker, _)| body.contains(marker))
        .map_or(Body::Other, |(_, kind)| kind);
        answers.push((status, kind));
    }
    answers
}

/// What each place answers: the page, the page with its context, the route
/// of `render_app_to_stream`, the server function, the file of the package
/// directory, and the shell of the fallback for a path that names nothing.
const ANSWERED: [(u16, Body); 6] = [
    (200, Body::Page),
    (200, Body::Context),
    (200, Body::Page),
    (200, Body::Function),
    (200, Body::File),
    (404, Body::Shell),
];

lets_expect! {
    expect(answers(place, states)) as the_answers_of_the_adapter {
        let states = States::Unit;

        when registered_on_an_app_before_its_first_service {
            let place = Place::App;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_through_leptos_routes_on_an_app {
            let place = Place::AppThroughTheTrait;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_on_an_app_after_its_first_service {
            let place = Place::AppServices;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_on_a_service_config {
            let place = Place::ServiceConfig;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_through_leptos_routes_on_a_service_config {
            let place = Place::ServiceConfigThroughTheTrait;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_through_register_leptos_routes {
            let place = Place::ServiceConfigThroughRegisterLeptosRoutes;
            to answer_each_path { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_on_a_scope_before_its_first_service {
            let place = Place::Scope;
            to answer_each_path_below_the_prefix { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path_below_the_prefix { equal(ANSWERED.to_vec()) }
            }
        }
        when registered_on_a_scope_after_its_first_service {
            let place = Place::ScopeServices;
            to answer_each_path_below_the_prefix { equal(ANSWERED.to_vec()) }
            when the_application_has_a_state_of_its_own_and_a_filter {
                let states = States::OfItsOwn;
                to answer_each_path_below_the_prefix { equal(ANSWERED.to_vec()) }
            }
        }
    }
}
