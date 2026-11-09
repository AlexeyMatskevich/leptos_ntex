//! SSR pipeline: request-to-HTML rendering helpers.
//!
//! Hosts [`handle_response_inner`], the `render_app_*` family of route
//! builders, and the internal helpers they share with the static-route
//! generator and the file-fallback handler.

use futures::{StreamExt, stream::once};
use leptos::IntoView;
use leptos_integration_utils::{BoxedFnOnce, PinnedFuture, PinnedStream};
use leptos_meta::ServerMetaContext;
use leptos_router::{Method, SsrMode};
use ntex::http::StatusCode;
use ntex::web::{ErrorRenderer, HttpRequest, HttpResponse, Route};
use send_wrapper::SendWrapper;

use crate::entry::{Admission, Bound, Entered, Methods, Refusal, Reply, Selector};
use crate::environment::{AppContext, Environment, PageMethod, RouteMethod};
use crate::path::{PathRefusal, RoutePath};
use crate::response::ResponseOptions;

/// The URL that the Leptos router of a page reads: `http://leptos`, then a
/// [`RoutePath`], then `?` and a query when the query is not empty.
#[derive(Debug)]
pub(crate) struct PageUrl(String);

impl PageUrl {
    /// The URL of the request `req`: its path and its query as the request
    /// spells them.
    ///
    /// # Errors
    ///
    /// The refusal of [`RoutePath::canonical`] of the path of `req`, and
    /// [`PathRefusal::NotCanonical`] when that path is not the spelling that
    /// [`RoutePath::canonical`] gives it.
    pub(crate) fn of(req: &HttpRequest) -> Result<Self, PathRefusal> {
        let route = RoutePath::canonical(req.path())?;
        if route.as_str() != req.path() {
            return Err(PathRefusal::NotCanonical);
        }
        Ok(Self::new(&route, req.query_string()))
    }

    /// The URL of `route` with `query`.
    pub(crate) fn new(route: &RoutePath, query: &str) -> Self {
        let path = route.as_str();
        Self(if query.is_empty() {
            format!("http://leptos{path}")
        } else {
            format!("http://leptos{path}?{query}")
        })
    }

    /// The URL as text.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) fn async_stream_builder<IV>(
    app: IV,
    chunks: BoxedFnOnce<PinnedStream<String>>,
    _supports_ooo: bool,
) -> PinnedFuture<PinnedStream<String>>
where
    IV: IntoView + 'static,
{
    Box::pin(async move {
        let app = if cfg!(feature = "islands-router") {
            app.to_html_stream_in_order_branching()
        } else {
            app.to_html_stream_in_order()
        };
        let app = app.collect::<String>().await;
        let chunks = chunks();
        Box::pin(once(async move { app }).chain(chunks)) as PinnedStream<String>
    })
}

pub(crate) fn ntex_method(method: Method) -> ntex::http::Method {
    match method {
        Method::Get => ntex::http::Method::GET,
        Method::Post => ntex::http::Method::POST,
        Method::Put => ntex::http::Method::PUT,
        Method::Delete => ntex::http::Method::DELETE,
        Method::Patch => ntex::http::Method::PATCH,
    }
}

/// Builds a route that serves `500 Internal Server Error` for an
/// [`SsrMode`] this integration does not know how to render.
///
/// [`SsrMode`] is `#[non_exhaustive]`, so the rendering `match` in
/// [`LeptosRoutes`](crate::LeptosRoutes) needs a catch-all arm. Rather than
/// silently rendering an unknown future variant as out-of-order — which could
/// emit subtly wrong output — or panicking the worker with `unreachable!()`,
/// log and serve a typed 500. Mirrors `unsupported_ssr_mode_route` in
/// `leptos_actix` (leptos-rs/leptos#4755).
///
/// The route takes the methods of [`Methods::of`] for `method`, as the
/// render routes do, so a HEAD to such a route for `GET` also 500s rather
/// than passing the route by — a small, intentional divergence from the PR's
/// GET-only registration.
pub(crate) fn unsupported_ssr_mode_route<Err>(method: Method, mode: &SsrMode) -> Bound<Err>
where
    Err: ErrorRenderer,
{
    #[cfg(feature = "tracing")]
    tracing::error!("unsupported SSR mode {mode:?} for this route; serving 500");
    #[cfg(not(feature = "tracing"))]
    eprintln!("unsupported SSR mode {mode:?} for this route; serving 500");

    crate::entry::plain_route(Methods::of(method), |_, ()| async move {
        Reply::refused(Refusal::UnsupportedSsrMode, None)
    })
}

/// The route of a page for `method`: its handler renders `app_fn` with
/// `additional_context` through `stream_builder`, with the method that
/// `provided` gives for `method`.
#[allow(clippy::type_complexity)]
fn handle_response<IV, Err>(
    method: Method,
    provided: RouteMethod,
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    stream_builder: fn(
        IV,
        BoxedFnOnce<PinnedStream<String>>,
        bool,
    ) -> PinnedFuture<PinnedStream<String>>,
) -> Bound<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    let handler = move |admission: Admission, ()| {
        let add_context = additional_context.clone();
        let app_fn = app_fn.clone();
        page(
            admission.enter(),
            app_fn,
            add_context,
            stream_builder,
            provided.of(method),
            ResponseOptions::default(),
            std::convert::identity,
        )
    };
    crate::entry::route::<Err, _, _, _>(Methods::of(method), move || handler)
}

/// Low-level building block: runs the SSR pipeline for a single request
/// and returns the resulting [`HttpResponse`] future.
///
/// Exposed so that advanced users can compose it inside their own ntex
/// route handlers — for example, to render a shell after a custom
/// static-file fallback, or to add middleware that needs to inspect the
/// response body before sending. The `render_app_*` family also uses this
/// pipeline through its route handlers.
///
/// `payload` is the body of `req`, which a handler takes as
/// [`ntex::web::types::Payload`] and passes with `into_inner`. The rustdoc of
/// [`LeptosServerFnConfig::payload_limit`](crate::LeptosServerFnConfig::payload_limit)
/// says what the future does with that body, and what it answers when that
/// body fails before the response of the page is ready. The section "Static
/// routes and deployment" of [the crate documentation](crate) gives the path
/// that the Leptos router of the page reads, and names requests `req` for
/// which the future renders no page.
///
/// ```no_run
/// use futures::{StreamExt, stream::once};
/// use leptos::prelude::*;
/// use leptos_integration_utils::PinnedStream;
/// use leptos_ntex_unofficial::handle_response_inner;
/// use ntex::web::{HttpRequest, HttpResponse, types::Payload};
///
/// #[component]
/// fn App() -> impl IntoView {
///     view! { <p>"Hello"</p> }
/// }
///
/// async fn page(req: HttpRequest, payload: Payload) -> HttpResponse {
///     handle_response_inner(|| {}, App, req, payload.into_inner(), |app, chunks, _| {
///         Box::pin(async move {
///             let app = app.to_html_stream_in_order().collect::<String>().await;
///             Box::pin(once(async move { app }).chain(chunks())) as PinnedStream<String>
///         })
///     })
///     .await
/// }
/// ```
///
/// The `stream_builder` argument selects how the HTML body is produced:
/// out-of-order / in-order / async. See the [`render_app_to_stream`] family
/// for common choices.
///
/// When the returned future is dropped before its first poll, a panic in the
/// destructor of `additional_context` or of `app_fn` is reported once and
/// does not leave the drop, and the reactive Owner that was current where the
/// drop began is current again after it.
///
/// # Panics
///
/// The returned future captures the non-[`Send`] ntex [`HttpRequest`] inside a
/// [`SendWrapper`]. Although the future's *type* is `Send` (so it composes
/// with `Send`-bounded combinators), it must be **polled and dropped on the
/// thread that created it** — the ntex worker handling the request. Polling or
/// dropping it on another thread panics. In particular, do **not**
/// `tokio::spawn` it or move it onto a foreign runtime's thread pool, despite
/// the `Send` type that the `leptos_axum::handle_response_inner` shape invites.
/// The managed [`Request`](crate::Request) context can be moved independently; that does not
/// make this future's captured native request transferable.
#[allow(clippy::type_complexity)]
pub fn handle_response_inner<IV>(
    additional_context: impl FnOnce() + 'static + Send,
    app_fn: impl FnOnce() -> IV + Send + 'static,
    req: HttpRequest,
    payload: ntex::http::Payload,
    stream_builder: fn(
        IV,
        BoxedFnOnce<PinnedStream<String>>,
        bool,
    ) -> PinnedFuture<PinnedStream<String>>,
) -> PinnedFuture<HttpResponse>
where
    IV: IntoView + 'static,
{
    crate::entry::process();
    let body = crate::entry::RequestBody::of_route(&req, payload);
    Box::pin(SendWrapper::new(crate::entry::serve(
        req,
        body,
        move |req, ()| {
            page(
                crate::entry::enter(&req),
                app_fn,
                AppContext::new(additional_context),
                stream_builder,
                PageMethod::UNROUTED,
                ResponseOptions::default(),
                std::convert::identity,
            )
        },
    )))
}

/// The reply of the page that `app_fn` renders for the request that
/// `entered` admitted, in the [`Environment::Page`] of that request with
/// `method` and `res_options`, with the status that `status` makes of the
/// status set there; or the reply of the refusal of its admission or of its
/// URL by `Entered::url`.
#[allow(clippy::type_complexity)]
pub(crate) async fn page<IV>(
    entered: Result<Entered, Refusal>,
    app_fn: impl FnOnce() -> IV + Send + 'static,
    additional_context: AppContext<impl FnOnce() + 'static + Send>,
    stream_builder: fn(
        IV,
        BoxedFnOnce<PinnedStream<String>>,
        bool,
    ) -> PinnedFuture<PinnedStream<String>>,
    method: PageMethod,
    res_options: ResponseOptions,
    status: fn(Option<StatusCode>) -> Option<StatusCode>,
) -> Reply
where
    IV: IntoView + 'static,
{
    let entered = match entered {
        Ok(entered) => entered,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let url = match entered.url() {
        Ok(url) => url,
        Err(refusal) => return Reply::refused(refusal, None),
    };
    let selection = PageSelection::of(entered.http().headers());
    let (meta_context, meta_output) = ServerMetaContext::new();

    let scope = entered.scope();
    let environment = Environment::Page {
        url,
        request: entered.request(),
        meta: meta_context,
        options: res_options.clone(),
        method,
        islands_navigation: selection.islands_navigation(),
    };

    crate::response::render_page(
        app_fn,
        meta_output,
        move || environment.provide(additional_context),
        res_options,
        stream_builder,
        selection,
        status,
        scope,
    )
    .await
}

/// What the header fields of the request of a page select of its render.
/// Built only by [`PageSelection::of`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct PageSelection {
    islands_navigation: bool,
}

impl PageSelection {
    /// The selection of a page for a request whose header fields are
    /// `headers`: a navigation of the islands router when the feature
    /// `islands-router` is enabled and `headers` has an `Islands-Router`
    /// field.
    pub(crate) fn of(headers: &ntex::http::HeaderMap) -> Self {
        Self {
            islands_navigation: cfg!(feature = "islands-router")
                && headers.contains_key("Islands-Router"),
        }
    }

    /// Whether the page is rendered for a navigation of the islands router.
    pub(crate) fn islands_navigation(self) -> bool {
        self.islands_navigation
    }

    /// The fields of the request by which the page was selected:
    /// `Islands-Router` when the feature `islands-router` is enabled, whether
    /// or not the request has it; none otherwise.
    pub(crate) fn selected_by(self) -> &'static [Selector] {
        if cfg!(feature = "islands-router") {
            &[Selector::IslandsRouter]
        } else {
            &[]
        }
    }
}

/// Returns an ntex [`Route`] that responds to a request for the given
/// [`Method`] by rendering your app as an out-of-order HTML stream, other
/// than to a request to which the section "Static routes and deployment" of
/// [the crate documentation](crate) gives an answer without a page.
///
/// The stream includes fallback content for any `<Suspense/>` nodes, is
/// immediately interactive, and requires some client-side JavaScript.
///
/// ## Provided Context Types
/// - [`ResponseOptions`]
/// - [`Request`](crate::Request)
/// - [`ServerMetaContext`]
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(level = "trace", fields(error), skip_all)
)]
pub fn render_app_to_stream<IV, Err>(
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    render_app_to_stream_with_context(|| {}, app_fn, method)
}

/// Returns an ntex [`Route`] that responds by rendering your app as an
/// in-order HTML stream, other than to a request to which the section "Static
/// routes and deployment" of [the crate documentation](crate) gives an answer
/// without a page.
///
/// The stream pauses at each `<Suspense/>` node and waits for it to resolve
/// before sending down its HTML. The app becomes interactive only once it
/// has fully loaded.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(level = "trace", fields(error), skip_all)
)]
pub fn render_app_to_stream_in_order<IV, Err>(
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    render_app_to_stream_in_order_with_context(|| {}, app_fn, method)
}

/// Returns an ntex [`Route`] that renders the app asynchronously, emitting a
/// single HTML body once every `async` resource has loaded, other than for a
/// request to which the section "Static routes and deployment" of
/// [the crate documentation](crate) gives an answer without a page.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(level = "trace", fields(error), skip_all)
)]
pub fn render_app_async<IV, Err>(
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    render_app_async_with_context(|| {}, app_fn, method)
}

/// Variant of [`render_app_to_stream`] that lets you inject additional values
/// into the reactive context when handling a route.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn render_app_to_stream_with_context<IV, Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    stream_route(
        AppContext::new(additional_context),
        app_fn,
        method,
        RouteMethod::BUILDER,
    )
    .into_route()
}

/// The route of [`render_app_to_stream_with_context`].
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(
        name = "render_app_to_stream_with_context",
        level = "trace",
        fields(error),
        skip_all
    )
)]
pub(crate) fn stream_route<IV, Err>(
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
    provided: RouteMethod,
) -> Bound<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    stream_route_replacing_blocks(additional_context, app_fn, method, false, provided)
}

/// Variant of [`render_app_to_stream_with_context`] that additionally
/// controls whether `<Suspense/>` fragments reading blocking resources are
/// retrojected into the initially served HTML instead of being inserted by
/// client-side JavaScript.
///
/// ⚠ **Currently a no-op:** Leptos's HTML streaming APIs do not yet expose
/// a `replace_blocks` toggle, so this argument is accepted for API parity
/// with `leptos_actix` / `leptos_axum` but has no effect. This means
/// [`SsrMode::PartiallyBlocked`](leptos_router::SsrMode) produces the same
/// HTML stream as [`SsrMode::OutOfOrder`](leptos_router::SsrMode) across
/// all three integrations until upstream Leptos wires this through.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn render_app_to_stream_with_context_and_replace_blocks<IV, Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
    replace_blocks: bool,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    stream_route_replacing_blocks(
        AppContext::new(additional_context),
        app_fn,
        method,
        replace_blocks,
        RouteMethod::BUILDER,
    )
    .into_route()
}

/// The route of [`render_app_to_stream_with_context_and_replace_blocks`].
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(
        name = "render_app_to_stream_with_context_and_replace_blocks",
        level = "trace",
        fields(error),
        skip_all
    )
)]
pub(crate) fn stream_route_replacing_blocks<IV, Err>(
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
    replace_blocks: bool,
    provided: RouteMethod,
) -> Bound<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    // TODO(upstream): Leptos's HTML stream APIs (`to_html_stream_out_of_order`,
    // `to_html_stream_in_order`, etc.) do not currently expose a flag to
    // retroject blocking `<Suspense/>` fragments into the initial payload.
    // This argument is accepted for API parity with `leptos_actix` and
    // `leptos_axum` (both of which have the same `_ = replace_blocks;`
    // placeholder) but has no effect here or there until upstream wires it
    // through. Track: https://github.com/leptos-rs/leptos (no dedicated
    // issue — search for "replace_blocks" / "PartiallyBlocked").
    _ = replace_blocks;
    handle_response(
        method,
        provided,
        additional_context,
        app_fn,
        out_of_order_stream_builder,
    )
}

/// The stream of a page rendered out of order when `supports_ooo`, and in
/// order otherwise.
fn out_of_order_stream_builder<IV>(
    app: IV,
    chunks: BoxedFnOnce<PinnedStream<String>>,
    supports_ooo: bool,
) -> PinnedFuture<PinnedStream<String>>
where
    IV: IntoView + 'static,
{
    Box::pin(async move {
        let app = if cfg!(feature = "islands-router") {
            if supports_ooo {
                app.to_html_stream_out_of_order_branching()
            } else {
                app.to_html_stream_in_order_branching()
            }
        } else if supports_ooo {
            app.to_html_stream_out_of_order()
        } else {
            app.to_html_stream_in_order()
        };
        Box::pin(app.chain(chunks())) as PinnedStream<String>
    })
}

/// Variant of [`render_app_to_stream_in_order`] that lets you inject
/// additional values into the reactive context when handling a route.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn render_app_to_stream_in_order_with_context<IV, Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    in_order_route(
        AppContext::new(additional_context),
        app_fn,
        method,
        RouteMethod::BUILDER,
    )
    .into_route()
}

/// The route of [`render_app_to_stream_in_order_with_context`].
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(
        name = "render_app_to_stream_in_order_with_context",
        level = "trace",
        fields(error),
        skip_all
    )
)]
pub(crate) fn in_order_route<IV, Err>(
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
    provided: RouteMethod,
) -> Bound<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    handle_response(
        method,
        provided,
        additional_context,
        app_fn,
        in_order_stream_builder,
    )
}

/// The stream of a page rendered in order.
fn in_order_stream_builder<IV>(
    app: IV,
    chunks: BoxedFnOnce<PinnedStream<String>>,
    _supports_ooo: bool,
) -> PinnedFuture<PinnedStream<String>>
where
    IV: IntoView + 'static,
{
    Box::pin(async move {
        let app = if cfg!(feature = "islands-router") {
            app.to_html_stream_in_order_branching()
        } else {
            app.to_html_stream_in_order()
        };
        Box::pin(app.chain(chunks())) as PinnedStream<String>
    })
}

/// Variant of [`render_app_async`] that lets you inject additional values
/// into the reactive context when handling a route.
///
/// # Panics
///
/// On a thread without a running ntex System and without an open
/// [`RequestScope`](crate::RequestScope), as its rustdoc says.
pub fn render_app_async_with_context<IV, Err>(
    additional_context: impl Fn() + 'static + Clone + Send,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
) -> Route<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    async_route(
        AppContext::new(additional_context),
        app_fn,
        method,
        RouteMethod::BUILDER,
    )
    .into_route()
}

/// The route of [`render_app_async_with_context`].
#[cfg_attr(
    feature = "tracing",
    tracing::instrument(
        name = "render_app_async_with_context",
        level = "trace",
        fields(error),
        skip_all
    )
)]
pub(crate) fn async_route<IV, Err>(
    additional_context: AppContext<impl Fn() + 'static + Clone + Send>,
    app_fn: impl Fn() -> IV + Clone + Send + 'static,
    method: Method,
    provided: RouteMethod,
) -> Bound<Err>
where
    Err: ErrorRenderer,
    IV: IntoView + 'static,
{
    handle_response(
        method,
        provided,
        additional_context,
        app_fn,
        async_stream_builder,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::run_ntex;
    use lets_expect::lets_expect;
    use ntex::http::{Method as HttpMethod, StatusCode};
    use ntex::web::{App, test};

    #[derive(Clone, Copy)]
    enum RequestedMethod {
        Matching,
        Head,
        Other,
    }

    fn unsupported_response(
        configured: Method,
        requested: RequestedMethod,
    ) -> (StatusCode, String) {
        run_ntex(async move {
            let requested = match requested {
                RequestedMethod::Matching => ntex_method(configured),
                RequestedMethod::Head => HttpMethod::HEAD,
                RequestedMethod::Other if configured == Method::Get => HttpMethod::POST,
                RequestedMethod::Other => HttpMethod::GET,
            };
            // Async is merely a diagnostic argument when invoking this private
            // fallback directly. Normal dispatch supports Async.
            let app = test::init_service(App::new().route(
                "/",
                unsupported_ssr_mode_route(configured, &SsrMode::Async).into_route(),
            ))
            .await;
            let response = test::call_service(
                &app,
                test::TestRequest::default()
                    .method(requested)
                    .uri("/")
                    .to_request(),
            )
            .await;
            let status = response.status();
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            (status, body)
        })
    }
    lets_expect! {
        expect(unsupported_response(configured, requested)) as unsupported_mode_route {
            let configured = Method::Get;
            let requested = RequestedMethod::Matching;
            to returns_the_explicit_unsupported_result {
                equal((StatusCode::INTERNAL_SERVER_ERROR, "This rendering mode is not supported.".to_string()))
            }
            when requested_with_head {
                let requested = RequestedMethod::Head;
                to selects_the_get_handler { have(0) equal(StatusCode::INTERNAL_SERVER_ERROR) }
            }
            when requested_with_another_method {
                let requested = RequestedMethod::Other;
                to falls_through_to_the_app_default { have(0) equal(StatusCode::NOT_FOUND) }
            }
            when configured_for_post {
                let configured = Method::Post;
                to returns_the_explicit_unsupported_result {
                    equal((StatusCode::INTERNAL_SERVER_ERROR, "This rendering mode is not supported.".to_string()))
                }
                when requested_with_head {
                    let requested = RequestedMethod::Head;
                    to does_not_add_head_to_a_post_route { have(0) equal(StatusCode::NOT_FOUND) }
                }
                when requested_with_another_method {
                    let requested = RequestedMethod::Other;
                    to falls_through_to_the_app_default { have(0) equal(StatusCode::NOT_FOUND) }
                }
            }
        }
    }

    fn supports_out_of_order(with_header: bool) -> (StatusCode, Option<bool>) {
        use leptos::prelude::*;
        use std::sync::{Arc, Mutex};
        run_ntex(async move {
            let seen = Arc::new(Mutex::new(None));
            let context = seen.clone();
            let mut request = test::TestRequest::get().uri("/");
            if with_header {
                request = request.header("Islands-Router", "1");
            }
            let response = handle_response_inner(
                move || provide_context(context),
                || view! { <!DOCTYPE html><html><head></head><body><h1>"IslandsProbe"</h1></body></html> },
                request.to_http_request(),
                ntex::http::Payload::None,
                |app, chunks, supports_ooo| {
                    *expect_context::<Arc<Mutex<Option<bool>>>>().lock().unwrap() = Some(supports_ooo);
                    Box::pin(async move {
                        let app = app.to_html_stream_in_order().collect::<String>().await;
                        Box::pin(once(async move { app }).chain(chunks())) as PinnedStream<String>
                    })
                },
            ).await;
            let observed = *seen.lock().unwrap();
            (response.status(), observed)
        })
    }
    lets_expect! {
        expect(supports_out_of_order(with_header)) as islands_navigation_streaming {
            let with_header = false;
            to enables_out_of_order_for_document_navigation { equal((StatusCode::OK, Some(true))) }
            when the_islands_router_header_is_present {
                let with_header = true;
                to disables_out_of_order_only_with_the_feature_enabled {
                    equal((StatusCode::OK, Some(!cfg!(feature = "islands-router"))))
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "render_specs.rs"]
mod specs;
