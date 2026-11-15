use super::*;
use crate::{LeptosRoutes, register_leptos_routes};
use lets_expect::*;
use ntex::http::{Method as HttpMethod, StatusCode, header};
use ntex::web::{App as NtexApp, test};

#[derive(Clone, Copy)]
enum Registration {
    App,
    ServiceConfig,
}

#[derive(Debug)]
struct Page {
    status: StatusCode,
    content_type: Option<String>,
    html: String,
}

fn render_page(marker: &'static str) -> impl Fn(&Page) -> AssertionResult {
    move |page| {
        let mut errors = Vec::new();
        if page.status != StatusCode::OK {
            errors.push(format!("expected 200, got {}", page.status));
        }
        if page.content_type.as_deref() != Some("text/html; charset=utf-8") {
            errors.push(format!(
                "expected HTML content type, got {:?}",
                page.content_type
            ));
        }
        if !page.html.contains(marker) {
            errors.push(format!("missing {marker:?} in body {:?}", page.html));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AssertionError::new(errors))
        }
    }
}

async fn registered_page<A: IntoView + 'static, V: IntoView + 'static>(
    registration: Registration,
    app_fn: fn() -> A,
    shell: fn() -> V,
    uri: &'static str,
    method: HttpMethod,
    has_resource: bool,
) -> Page {
    let routes = crate::generate_route_list(app_fn);
    let app = NtexApp::new();
    let app = match registration {
        Registration::App => app.leptos_routes(routes, shell),
        Registration::ServiceConfig => app.configure(move |cfg| {
            register_leptos_routes(cfg, routes, shell);
        }),
    };
    let app = test::init_service(app).await;
    // Out-of-order streaming must send the shell with its fallback before the
    // resource resolves; blocking modes await the value inside the response,
    // so their resource is released up front.
    let release = has_resource.then(|| {
        let (sender, receiver) = futures::channel::oneshot::channel();
        crate::tests::RESOURCE_RELEASE.with(|release| *release.borrow_mut() = Some(receiver));
        sender
    });
    let streams_out_of_order = uri == "/out";
    let mut release = release;
    if !streams_out_of_order && let Some(release) = release.take() {
        let _ = release.send(());
    }
    let response = test::call_service(
        &app,
        test::TestRequest::default()
            .method(method)
            .uri(uri)
            .to_request(),
    )
    .await;
    // The shell is out; only the body stream can carry the resolved fragment.
    if let Some(release) = release.take() {
        let _ = release.send(());
    }
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string());
    let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    Page {
        status,
        content_type,
        html,
    }
}

lets_expect! {
    expect(support::runtime::run(move || registered_page(registration, UnitApp, unit_shell, uri, HttpMethod::GET, false))) as registered_pages {
        let registration = Registration::App;
        let uri = "/";
        to renders_the_root { render_page("Leptos over ntex") }
        when requesting_about {
            let uri = "/about";
            to renders_the_about_page { render_page("This route is generated from the Leptos router") }
        }
        when requesting_an_unregistered_path {
            let uri = "/missing";
            to falls_through_to_the_app_default { have(status) equal(StatusCode::NOT_FOUND) }
        }
    }
    expect(support::runtime::run(move || registered_page(registration, UnitApp, unit_shell, uri, HttpMethod::GET, false))) as registered_pages_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/";

        to renders_the_root { render_page("Leptos over ntex") }
        when requesting_about {
            let uri = "/about";
            to renders_the_about_page { render_page("This route is generated from the Leptos router") }
        }
        when requesting_an_unregistered_path {
            let uri = "/missing";
            to falls_through_to_the_app_default { have(status) equal(StatusCode::NOT_FOUND) }
        }

    }
    expect(support::runtime::run(move || registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as parameter_route_matching {
        let registration = Registration::App;
        let uri = "/users/42";
        to matches_one_segment { render_page("User Param") }
        when the_parameter_is_absent {
            let uri = "/users/";
            to rejects_the_missing_parameter { have(status) equal(StatusCode::NOT_FOUND) }
        }
        when the_parameter_has_an_extra_segment {
            let uri = "/users/42/extra";
            to rejects_more_than_one_segment { have(status) equal(StatusCode::NOT_FOUND) }
        }
    }
    expect(support::runtime::run(move || registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as parameter_route_matching_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/users/42";

        to matches_one_segment { render_page("User Param") }
        when the_parameter_is_absent {
            let uri = "/users/";
            to rejects_the_missing_parameter { have(status) equal(StatusCode::NOT_FOUND) }
        }
        when the_parameter_has_an_extra_segment {
            let uri = "/users/42/extra";
            to rejects_more_than_one_segment { have(status) equal(StatusCode::NOT_FOUND) }
        }

    }
    expect(support::runtime::run(move || registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as splat_route_matching {
        let registration = Registration::App;
        let uri = "/files/report.txt";
        to matches_one_segment { render_page("Splat Files") }
        when the_tail_has_nested_segments {
            let uri = "/files/a/b/report.txt";
            to matches_the_complete_tail { render_page("Splat Files") }
        }
    }
    expect(support::runtime::run(move || registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as splat_route_matching_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/files/report.txt";

        to matches_one_segment { render_page("Splat Files") }
        when the_tail_has_nested_segments {
            let uri = "/files/a/b/report.txt";
            to matches_the_complete_tail { render_page("Splat Files") }
        }

    }
}

#[component]
fn PartiallyBlockedApp() -> impl IntoView {
    provide_meta_context();
    view! {
        <Router><main><Routes fallback=|| ()>
            <Route path=path!("/partial") ssr=SsrMode::PartiallyBlocked view=|| view! { <h1>"PartiallyBlocked"</h1> }/>
        </Routes></main></Router>
    }
}
fn partially_blocked_shell() -> impl IntoView {
    view! { <!DOCTYPE html><html><head><MetaTags/></head><body><PartiallyBlockedApp/></body></html> }
}

// A separate subject covers ready mode dispatch; the pending-resource subject
// below observes each mode's distinct Suspense result. PartiallyBlocked's
// replace_blocks argument is currently a documented no-op upstream.
lets_expect! {
    expect(support::runtime::run(move || registered_page(registration, MixedApp, mixed_shell, uri, HttpMethod::GET, false))) as ready_ssr_modes {
        let registration = Registration::App;
        let uri = "/out";
        to renders_out_of_order { render_page("OutOfOrder") }
        when configured_in_order {
            let uri = "/in";
            to renders_in_order { render_page("InOrder") }
        }
        when configured_async {
            let uri = "/async";
            to renders_async { render_page("Async") }
        }
    }
    expect(support::runtime::run(move || registered_page(registration, MixedApp, mixed_shell, uri, HttpMethod::GET, false))) as ready_ssr_modes_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/out";

        to renders_out_of_order { render_page("OutOfOrder") }
        when configured_in_order {
            let uri = "/in";
            to renders_in_order { render_page("InOrder") }
        }
        when configured_async {
            let uri = "/async";
            to renders_async { render_page("Async") }
        }

    }
    expect(support::runtime::run(move || registered_page(registration, PartiallyBlockedApp, partially_blocked_shell, "/partial", HttpMethod::GET, false))) as partially_blocked_dispatch {
        let registration = Registration::App;
        to reaches_the_renderer { render_page("PartiallyBlocked") }
    }
    expect(support::runtime::run(move || registered_page(registration, PartiallyBlockedApp, partially_blocked_shell, "/partial", HttpMethod::GET, false))) as partially_blocked_dispatch_via_service_config {
        let registration = Registration::ServiceConfig;

        to reaches_the_renderer { render_page("PartiallyBlocked") }

    }
}

fn render_suspense(fallback: bool) -> impl Fn(&Page) -> AssertionResult {
    move |page| {
        render_page("RESOLVED-CONTENT")(page)?;
        if page.html.contains("FALLBACK-MARKER") == fallback {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected fallback presence {fallback}, body {:?}",
                page.html
            )]))
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || registered_page(registration, SuspenseApp, suspense_shell, uri, HttpMethod::GET, true))) as pending_resource_ssr {
        let registration = Registration::App;
        let uri = "/out";
        to retains_fallback_and_resolved_content { render_suspense(true) }
        when configured_in_order {
            let uri = "/in";
            to resolves_the_value_without_the_fallback { render_suspense(false) }
        }
        when configured_async {
            let uri = "/async";
            to resolves_the_value_without_the_fallback { render_suspense(false) }
        }
    }
    expect(support::runtime::run(move || registered_page(registration, SuspenseApp, suspense_shell, uri, HttpMethod::GET, true))) as pending_resource_ssr_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/out";

        to retains_fallback_and_resolved_content { render_suspense(true) }
        when configured_in_order {
            let uri = "/in";
            to resolves_the_value_without_the_fallback { render_suspense(false) }
        }
        when configured_async {
            let uri = "/async";
            to resolves_the_value_without_the_fallback { render_suspense(false) }
        }

    }
}

// The in-memory service bypasses the wire encoder. Body suppression for HEAD
// is checked over a real connection in integration.rs.
fn head_parity(registration: Registration, uri: &'static str) -> (StatusCode, StatusCode, bool) {
    support::runtime::run(move || async move {
        let get = registered_page(
            registration,
            MixedApp,
            mixed_shell,
            uri,
            HttpMethod::GET,
            false,
        )
        .await;
        let head = registered_page(
            registration,
            MixedApp,
            mixed_shell,
            uri,
            HttpMethod::HEAD,
            false,
        )
        .await;
        (
            get.status,
            head.status,
            get.content_type == head.content_type,
        )
    })
}
lets_expect! {
    expect(head_parity(registration, uri)) as head_response_parity {
        let registration = Registration::App;
        let uri = "/out";
        to mirrors_get_status_and_content_type { equal((StatusCode::OK, StatusCode::OK, true)) }
        when the_route_is_missing {
            let uri = "/totally-bogus-path";
            to preserves_the_not_found_result { equal((StatusCode::NOT_FOUND, StatusCode::NOT_FOUND, true)) }
        }
    }
    expect(head_parity(registration, uri)) as head_response_parity_via_service_config {
        let registration = Registration::ServiceConfig;
        let uri = "/out";

        to mirrors_get_status_and_content_type { equal((StatusCode::OK, StatusCode::OK, true)) }
        when the_route_is_missing {
            let uri = "/totally-bogus-path";
            to preserves_the_not_found_result { equal((StatusCode::NOT_FOUND, StatusCode::NOT_FOUND, true)) }
        }

    }
}

#[derive(Clone, Copy)]
enum Helper {
    Stream,
    InOrder,
    Async,
    Inner,
}
async fn helper_page(helper: Helper) -> Page {
    let route = match helper {
        Helper::Stream => crate::render_app_to_stream(unit_shell, leptos_router::Method::Get),
        Helper::InOrder => {
            crate::render_app_to_stream_in_order(unit_shell, leptos_router::Method::Get)
        }
        Helper::Async => crate::render_app_async(unit_shell, leptos_router::Method::Get),
        Helper::Inner => ntex::web::get().to(|req: ntex::web::HttpRequest| {
            crate::handle_response_inner(
                || {},
                unit_shell,
                req,
                ntex::http::Payload::None,
                crate::render::async_stream_builder,
            )
        }),
    };
    let app = test::init_service(NtexApp::new().route("/", route)).await;
    let response = test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string());
    let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    Page {
        status,
        content_type,
        html,
    }
}
lets_expect! {
    expect(support::runtime::run(move || helper_page(helper))) as public_render_helpers {
        let helper = Helper::Stream;
        to renders_the_app { render_page("Leptos over ntex") }
        when using_the_in_order_helper {
            let helper = Helper::InOrder;
            to renders_the_app { render_page("Leptos over ntex") }
        }
        when using_the_async_helper {
            let helper = Helper::Async;
            to renders_the_app { render_page("Leptos over ntex") }
        }
        when composing_the_low_level_handler {
            let helper = Helper::Inner;
            to renders_the_app { render_page("Leptos over ntex") }
        }
    }
}

fn cloned_request_heads() -> [(String, Option<String>, Option<String>); 2] {
    let req = test::TestRequest::default()
        .uri("/some/path?q=1")
        .header("x-custom", "yes")
        .to_http_request();
    let _scope = crate::RequestScope::new();
    let (server_fn_request, head) =
        crate::generate_request_and_parts(req, ntex::http::Payload::None)
            .expect("a request scope is open");
    let (request, _) = server_fn_request.take();
    [head, request].map(|request| {
        (
            request.uri().path().to_string(),
            request.uri().query().map(|query| query.as_str().to_owned()),
            request
                .headers()
                .get("x-custom")
                .map(|v| v.to_str().unwrap().to_string()),
        )
    })
}
lets_expect! {
    expect(cloned_request_heads()) as server_function_request_head_copies {
        to preserves_path_query_and_headers_in_both_outputs {
            equal([
                ("/some/path".to_string(), Some("q=1".to_string()), Some("yes".to_string())),
                ("/some/path".to_string(), Some("q=1".to_string()), Some("yes".to_string())),
            ])
        }
    }
}

/// What the request did to the lazy-route prefetch registry before the page
/// pipeline read it.
#[derive(Clone, Copy)]
enum PrefetchRegistry {
    Empty,
    NamesTheLazyRoute,
    WriteLocked,
    Poisoned,
}

/// The split manifest the request provides, if any.
#[derive(Clone, Copy)]
enum SplitManifest {
    Absent,
    ListsTheLazyRoute,
    WriteLocked,
    Poisoned,
}

const LAZY_ROUTE: &str = "lazy_route";

/// The nonce that the application provides for the page, written nowhere
/// else in the fixture.
const FIXTURE_NONCE: &str = "fixture-nonce-of-the-page";

fn hold_write_lock<T: 'static>(value: &ArcStoredValue<T>) {
    std::mem::forget(value.write_value());
}

fn poison<T: 'static>(value: &ArcStoredValue<T>) {
    // `resume_unwind` unwinds without running the panic hook, so the poisoned
    // lock leaves no panic message in the test output.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = value.write_value();
        std::panic::resume_unwind(Box::new(()));
    }));
}

/// Where the nonce of the page comes from.
#[derive(Clone, Copy)]
enum PageNonce {
    /// The adapter provides it.
    OfTheAdapter,
    /// The application provides [`FIXTURE_NONCE`] in place of it.
    OfTheApplication,
}

/// The nonce that application code read on the Owner of the page.
type ReadNonce = std::sync::Arc<std::sync::Mutex<Option<String>>>;

fn prepare_prefetch_state(
    registry: PrefetchRegistry,
    manifest: SplitManifest,
    nonce: PageNonce,
    read_nonce: &ReadNonce,
) {
    match nonce {
        PageNonce::OfTheAdapter => {}
        PageNonce::OfTheApplication => {
            provide_context(leptos::nonce::Nonce::from_value(FIXTURE_NONCE));
        }
    }
    *read_nonce.lock().unwrap() = leptos::nonce::use_nonce().map(|n| n.to_string());
    let prefetches = use_context::<leptos::PrefetchLazyFn>()
        .expect("the page pipeline provides the prefetch registry before the app runs");
    match registry {
        PrefetchRegistry::Empty => {}
        PrefetchRegistry::NamesTheLazyRoute => {
            prefetches.0.write_value().insert(LAZY_ROUTE);
        }
        PrefetchRegistry::WriteLocked => hold_write_lock(&prefetches.0),
        PrefetchRegistry::Poisoned => poison(&prefetches.0),
    }
    let listing = || {
        leptos::WasmSplitManifest(ArcStoredValue::new((
            "/pkg".to_string(),
            [(
                LAZY_ROUTE.to_string(),
                vec![
                    "lazy_route_module".to_string(),
                    "lazy_route_second_module".to_string(),
                ],
            )]
            .into_iter()
            .collect(),
            "__wasm_split.js".to_string(),
        )))
    };
    match manifest {
        SplitManifest::Absent => {}
        SplitManifest::ListsTheLazyRoute => provide_context(listing()),
        SplitManifest::WriteLocked => {
            let manifest = listing();
            hold_write_lock(&manifest.0);
            provide_context(manifest);
        }
        SplitManifest::Poisoned => {
            let manifest = listing();
            poison(&manifest.0);
            provide_context(manifest);
        }
    }
}

/// Renders `/` through the page pipeline, in which the application provides
/// [`FIXTURE_NONCE`], returning the page or the message of a panic that
/// escaped the render.
fn prefetch_page(registry: PrefetchRegistry, manifest: SplitManifest) -> Result<Page, String> {
    prefetch_page_with(registry, manifest, PageNonce::OfTheApplication).map(|(page, _)| page)
}

/// Renders `/` through the page pipeline, with a lazy route requested for
/// prefetch and a split manifest that lists its modules, returning the page
/// with the nonce that application code read, or the message of a panic.
fn prefetch_page_with_nonce(nonce: PageNonce) -> Result<(Page, Option<String>), String> {
    prefetch_page_with(
        PrefetchRegistry::NamesTheLazyRoute,
        SplitManifest::ListsTheLazyRoute,
        nonce,
    )
}

fn prefetch_page_with(
    registry: PrefetchRegistry,
    manifest: SplitManifest,
    nonce: PageNonce,
) -> Result<(Page, Option<String>), String> {
    let read_nonce = ReadNonce::default();
    let read = std::sync::Arc::clone(&read_nonce);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        support::runtime::run(move || async move {
            let route = ntex::web::get().to(move |req: ntex::web::HttpRequest| {
                let read = std::sync::Arc::clone(&read);
                crate::handle_response_inner(
                    move || prepare_prefetch_state(registry, manifest, nonce, &read),
                    unit_shell,
                    req,
                    ntex::http::Payload::None,
                    crate::render::async_stream_builder,
                )
            });
            let app = test::init_service(NtexApp::new().route("/", route)).await;
            let response =
                test::call_service(&app, test::TestRequest::get().uri("/").to_request()).await;
            let status = response.status();
            let content_type = response
                .headers()
                .get(header::CONTENT_TYPE)
                .map(|v| v.to_str().unwrap().to_string());
            let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            Page {
                status,
                content_type,
                html,
            }
        })
    }))
    .map(|page| (page, read_nonce.lock().unwrap().take()))
    .map_err(|panic| {
        panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|m| m.to_string()))
            .unwrap_or_default()
    })
}

fn render_without_panic(marker: &'static str) -> impl Fn(&Result<Page, String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok(page) => render_page(marker)(page),
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

/// Renders the page without a panic and without `fragment` in its body.
fn render_without_panic_or_fragment(
    fragment: String,
) -> impl Fn(&Result<Page, String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok(page) if page.html.contains(&fragment) => Err(AssertionError::new(vec![format!(
            "found {fragment:?} in body {:?}",
            page.html
        )])),
        Ok(page) => render_page("Leptos over ntex")(page),
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

lets_expect! {
    expect(prefetch_page(registry, manifest)) as the_rendered_page {
        let registry = PrefetchRegistry::Empty;
        let manifest = SplitManifest::Absent;
        to renders_the_page { render_without_panic("Leptos over ntex") }
        when a_lazy_route_was_requested_for_prefetch {
            let registry = PrefetchRegistry::NamesTheLazyRoute;
            to renders_the_page { render_without_panic("Leptos over ntex") }
            when the_split_manifest_lists_its_modules {
                let manifest = SplitManifest::ListsTheLazyRoute;
                to preloads_each_module_with_anonymous_cors {
                    render_without_panic(
                        "<link as=\"fetch\" crossorigin=\"anonymous\" href=\"/pkg/lazy_route_module.wasm\" rel=\"preload\" type=\"application/wasm\">"
                    ),
                    render_without_panic(
                        "<link as=\"fetch\" crossorigin=\"anonymous\" href=\"/pkg/lazy_route_second_module.wasm\" rel=\"preload\" type=\"application/wasm\">"
                    )
                }
                to preloads_the_split_script_as_a_module_with_anonymous_cors {
                    render_without_panic(
                        "<link crossorigin=\"anonymous\" href=\"/pkg/__wasm_split.js\" rel=\"modulepreload\""
                    )
                }
                to writes_the_nonce_of_the_page_into_no_crossorigin_attribute {
                    render_without_panic_or_fragment(format!("crossorigin=\"{FIXTURE_NONCE}\""))
                }
            }
            when the_split_manifest_cannot_be_read {
                let manifest = SplitManifest::WriteLocked;
                to still_renders_the_page { render_without_panic("Leptos over ntex") }
                when a_writer_panicked_while_holding_it {
                    let manifest = SplitManifest::Poisoned;
                    to still_renders_the_page { render_without_panic("Leptos over ntex") }
                }
            }
        }
        when the_prefetch_registry_cannot_be_read {
            let registry = PrefetchRegistry::WriteLocked;
            to still_renders_the_page { render_without_panic("Leptos over ntex") }
            when a_writer_panicked_while_holding_it {
                let registry = PrefetchRegistry::Poisoned;
                to still_renders_the_page { render_without_panic("Leptos over ntex") }
            }
        }
    }
}

/// Renders the page with a modulepreload link of the split script whose
/// `nonce` attribute is the nonce that application code read, which is not
/// empty.
fn preload_the_split_script_with_the_nonce_read_by_the_app()
-> impl Fn(&Result<(Page, Option<String>), String>) -> AssertionResult {
    move |outcome| match outcome {
        Ok((_, None)) => Err(AssertionError::new(vec![
            "application code read no nonce of the page".to_string(),
        ])),
        Ok((_, Some(nonce))) if nonce.is_empty() => Err(AssertionError::new(vec![
            "application code read an empty nonce of the page".to_string(),
        ])),
        Ok((page, Some(nonce))) => {
            let link = format!(
                "<link crossorigin=\"anonymous\" href=\"/pkg/__wasm_split.js\" rel=\"modulepreload\" nonce=\"{nonce}\">"
            );
            if page.html.contains(&link) {
                Ok(())
            } else {
                Err(AssertionError::new(vec![format!(
                    "missing {link:?} in body {:?}",
                    page.html
                )]))
            }
        }
        Err(message) => Err(AssertionError::new(vec![format!(
            "rendering panicked: {message:?}"
        )])),
    }
}

lets_expect! {
    expect(prefetch_page_with_nonce(nonce)) as the_modulepreload_link_of_a_lazy_route {
        let nonce = PageNonce::OfTheAdapter;
        to carries_the_nonce_of_the_page {
            preload_the_split_script_with_the_nonce_read_by_the_app()
        }
        when the_application_replaced_the_nonce_of_the_page {
            let nonce = PageNonce::OfTheApplication;
            to carries_the_nonce_of_the_page {
                preload_the_split_script_with_the_nonce_read_by_the_app()
            }
        }
    }
}

#[cfg(all(test, feature = "islands-router"))]
mod keyed_lists {
    use super::*;
    use futures::FutureExt;
    use futures::channel::oneshot;
    use leptos_router::hooks::use_params_map;

    /// The render mode of the route that holds the list.
    #[derive(Clone, Copy)]
    enum Mode {
        OutOfOrder,
        PartiallyBlocked,
        InOrder,
        Async,
    }

    impl Mode {
        fn segment(self) -> &'static str {
            match self {
                Mode::OutOfOrder => "out",
                Mode::PartiallyBlocked => "partial",
                Mode::InOrder => "in",
                Mode::Async => "async",
            }
        }
    }

    /// Where the page renders the list.
    #[derive(Clone, Copy, PartialEq)]
    enum Place {
        /// In the body of the route.
        Page,
        /// In the fallback of a `<Suspense>` whose children are pending.
        SuspenseFallback,
        /// In the fallback of an `<ErrorBoundary>` whose children are an error.
        ErrorFallback,
    }

    impl Place {
        const ALL: [Place; 3] = [Place::Page, Place::SuspenseFallback, Place::ErrorFallback];

        fn segment(self) -> &'static str {
            match self {
                Place::Page => "page",
                Place::SuspenseFallback => "suspense",
                Place::ErrorFallback => "error",
            }
        }
    }

    /// The type of the keys the `<For>` gives its items.
    #[derive(Clone, Copy)]
    enum Keys {
        Integers,
        Strings,
        /// Strings that hold the end of an HTML comment and an element.
        Markup,
    }

    impl Keys {
        const ALL: [Keys; 3] = [Keys::Integers, Keys::Strings, Keys::Markup];

        fn segment(self) -> &'static str {
            match self {
                Keys::Integers => "integers",
                Keys::Strings => "strings",
                Keys::Markup => "markup",
            }
        }

        fn list(self) -> AnyView {
            match self {
                Keys::Integers => view! { <IntegerKeys/> }.into_any(),
                Keys::Strings => view! { <StringKeys/> }.into_any(),
                Keys::Markup => view! { <MarkupKeys/> }.into_any(),
            }
        }
    }

    thread_local! {
        // Holds the children of the `<Suspense>` pending until the fixture has
        // the response, whose first chunk carries the fallback.
        static CHILDREN_RELEASE: std::cell::RefCell<Option<oneshot::Receiver<()>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn IntegerKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| [1, 2] key=|number| *number children=|number| view! { <li>{number}</li> }/>
            </ul>
        }
    }

    #[component]
    fn StringKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| ["ada", "bob"] key=|name| *name children=|name| view! { <li>{name}</li> }/>
            </ul>
        }
    }

    #[component]
    fn MarkupKeys() -> impl IntoView {
        view! {
            <ul>
                <For each=|| ["--><b>ada</b>"] key=|name| *name children=|_| view! { <li>"item"</li> }/>
            </ul>
        }
    }

    /// The list that the route parameters `place` and `keys` name, by the
    /// segments that [`keyed_list_page`] builds the path of.
    #[component]
    fn KeyedList() -> impl IntoView {
        let params = use_params_map();
        let segment = |name: &str| {
            params
                .with_untracked(|params| params.get(name))
                .unwrap_or_default()
        };
        let place = Place::ALL
            .into_iter()
            .find(|place| place.segment() == segment("place"))
            .expect("the path names a place of the fixture");
        let keys = Keys::ALL
            .into_iter()
            .find(|keys| keys.segment() == segment("keys"))
            .expect("the path names keys of the fixture");
        match place {
            Place::Page => keys.list(),
            Place::SuspenseFallback => {
                let release = CHILDREN_RELEASE
                    .with(|release| release.borrow_mut().take())
                    .expect("the fixture holds the children of the Suspense")
                    .shared();
                view! {
                    <Suspense fallback=move || keys.list()>
                        {move || {
                            let release = release.clone();
                            Suspend::new(async move {
                                let _ = release.await;
                                view! { <p>"resolved"</p> }
                            })
                        }}
                    </Suspense>
                }
                .into_any()
            }
            Place::ErrorFallback => view! {
                <ErrorBoundary fallback=move |_| keys.list()>
                    {Err::<(), _>(std::fmt::Error)}
                </ErrorBoundary>
            }
            .into_any(),
        }
    }

    #[component]
    fn KeyedListApp() -> impl IntoView {
        provide_meta_context();
        view! {
            <Router><main><Routes fallback=|| ()>
                <Route path=path!("/out/:place/:keys") view=KeyedList/>
                <Route path=path!("/partial/:place/:keys") ssr=SsrMode::PartiallyBlocked view=KeyedList/>
                <Route path=path!("/in/:place/:keys") ssr=SsrMode::InOrder view=KeyedList/>
                <Route path=path!("/async/:place/:keys") ssr=SsrMode::Async view=KeyedList/>
            </Routes></main></Router>
        }
    }

    fn keyed_list_shell() -> impl IntoView {
        view! { <!DOCTYPE html><html><head><MetaTags/></head><body><KeyedListApp/></body></html> }
    }

    async fn keyed_list_page(mode: Mode, place: Place, keys: Keys) -> Page {
        let routes = crate::generate_route_list(KeyedListApp);
        let app = test::init_service(NtexApp::new().leptos_routes(routes, keyed_list_shell)).await;
        let release = (place == Place::SuspenseFallback).then(|| {
            let (release, pending) = oneshot::channel();
            CHILDREN_RELEASE.with(|slot| *slot.borrow_mut() = Some(pending));
            release
        });
        let uri = format!("/{}/{}/{}", mode.segment(), place.segment(), keys.segment());
        let response =
            test::call_service(&app, test::TestRequest::get().uri(&uri).to_request()).await;
        // The response holds its first chunk, so the fallback is out before
        // the children resolve.
        if let Some(release) = release {
            let _ = release.send(());
        }
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_string());
        let html = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        Page {
            status,
            content_type,
            html,
        }
    }

    const INTEGER_ITEMS: &str =
        "<!--bo-item-1--><li>1</li><!--bc-item-1--><!--bo-item-2--><li>2</li><!--bc-item-2-->";
    const STRING_ITEMS: &str = r#"<!--bo-item-"ada"--><li>ada</li><!--bc-item-"ada"--><!--bo-item-"bob"--><li>bob</li><!--bc-item-"bob"-->"#;
    const MARKUP_ITEMS: &str =
        r#"<!--bo-item-"--><b>ada</b>"--><li>item</li><!--bc-item-"--><b>ada</b>"-->"#;

    // The children of the `<Suspense>` of this fixture resolve to a view, which
    // leptos 0.8.20 awaits in an in-order or async route and renders in place
    // of the fallback, so the fallback of that `<Suspense>` while it is pending
    // is a place of the out-of-order and partially blocked routes only.
    lets_expect! {
        expect(support::runtime::run(move || keyed_list_page(mode, place, keys))) as keyed_list_markers {
            let mode = Mode::OutOfOrder;
            let place = Place::Page;
            let keys = Keys::Integers;
            to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
            when the_keys_are_strings {
                let keys = Keys::Strings;
                to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
            }
            when the_keys_hold_markup {
                let keys = Keys::Markup;
                to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
            }
            when the_route_renders_partially_blocked {
                let mode = Mode::PartiallyBlocked;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_route_renders_in_order {
                let mode = Mode::InOrder;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_route_renders_async {
                let mode = Mode::Async;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
            }
            when the_list_is_the_fallback_of_a_pending_suspense {
                let place = Place::SuspenseFallback;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
                when the_route_renders_partially_blocked {
                    let mode = Mode::PartiallyBlocked;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
            }
            when the_list_is_the_fallback_of_an_error_boundary {
                let place = Place::ErrorFallback;
                to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                when the_keys_are_strings {
                    let keys = Keys::Strings;
                    to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                }
                when the_keys_hold_markup {
                    let keys = Keys::Markup;
                    to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                }
                when the_route_renders_partially_blocked {
                    let mode = Mode::PartiallyBlocked;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
                when the_route_renders_in_order {
                    let mode = Mode::InOrder;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
                when the_route_renders_async {
                    let mode = Mode::Async;
                    to mark_each_item_with_its_key { render_page(INTEGER_ITEMS) }
                    when the_keys_are_strings {
                        let keys = Keys::Strings;
                        to mark_each_item_with_its_key_as_json { render_page(STRING_ITEMS) }
                    }
                    when the_keys_hold_markup {
                        let keys = Keys::Markup;
                        to write_the_key_into_the_page_unescaped { render_page(MARKUP_ITEMS) }
                    }
                }
            }
        }
    }
}
