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

// The upstream global suppression race is covered by a separate controlled
// reproduction. Resource-bearing fixtures here serialize against generation;
// this guard does not establish production isolation (see ROUTE_GEN_VS_RENDER).
#[allow(clippy::await_holding_lock)]
async fn registered_page<A: IntoView + 'static, V: IntoView + 'static>(
    registration: Registration,
    app_fn: fn() -> A,
    shell: fn() -> V,
    uri: &'static str,
    method: HttpMethod,
    has_resource: bool,
) -> Page {
    let routes = gen_route_list(app_fn);
    let app = NtexApp::new();
    let app = match registration {
        Registration::App => app.leptos_routes(routes, shell),
        Registration::ServiceConfig => app.configure(move |cfg| {
            register_leptos_routes(cfg, routes, shell);
        }),
    };
    let app = test::init_service(app).await;
    let _resource_guard = has_resource.then(|| {
        ROUTE_GEN_VS_RENDER
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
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
    expect(run_ntex(registered_page(registration, UnitApp, unit_shell, uri, HttpMethod::GET, false))) as registered_pages {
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
    expect(run_ntex(registered_page(registration, UnitApp, unit_shell, uri, HttpMethod::GET, false))) as registered_pages_via_service_config {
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
    expect(run_ntex(registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as parameter_route_matching {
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
    expect(run_ntex(registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as parameter_route_matching_via_service_config {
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
    expect(run_ntex(registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as splat_route_matching {
        let registration = Registration::App;
        let uri = "/files/report.txt";
        to matches_one_segment { render_page("Splat Files") }
        when the_tail_has_nested_segments {
            let uri = "/files/a/b/report.txt";
            to matches_the_complete_tail { render_page("Splat Files") }
        }
    }
    expect(run_ntex(registered_page(registration, SplatApp, splat_shell, uri, HttpMethod::GET, false))) as splat_route_matching_via_service_config {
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
    expect(run_ntex(registered_page(registration, MixedApp, mixed_shell, uri, HttpMethod::GET, false))) as ready_ssr_modes {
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
    expect(run_ntex(registered_page(registration, MixedApp, mixed_shell, uri, HttpMethod::GET, false))) as ready_ssr_modes_via_service_config {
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
    expect(run_ntex(registered_page(registration, PartiallyBlockedApp, partially_blocked_shell, "/partial", HttpMethod::GET, false))) as partially_blocked_dispatch {
        let registration = Registration::App;
        to reaches_the_renderer { render_page("PartiallyBlocked") }
    }
    expect(run_ntex(registered_page(registration, PartiallyBlockedApp, partially_blocked_shell, "/partial", HttpMethod::GET, false))) as partially_blocked_dispatch_via_service_config {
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
    expect(run_ntex(registered_page(registration, SuspenseApp, suspense_shell, uri, HttpMethod::GET, true))) as pending_resource_ssr {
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
    expect(run_ntex(registered_page(registration, SuspenseApp, suspense_shell, uri, HttpMethod::GET, true))) as pending_resource_ssr_via_service_config {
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
    run_ntex(async move {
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
    expect(run_ntex(helper_page(helper))) as public_render_helpers {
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
    let (server_fn_request, head) =
        crate::generate_request_and_parts(req, ntex::http::Payload::None);
    let (request, _) = server_fn_request.take();
    [head, request].map(|request| {
        (
            request.uri().path().to_string(),
            request.uri().query().map(str::to_string),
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

fn prepare_prefetch_state(registry: PrefetchRegistry, manifest: SplitManifest) {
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
                vec!["lazy_route_module".to_string()],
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

/// Renders `/` through the page pipeline, returning the page or the message
/// of a panic that escaped the render.
fn prefetch_page(registry: PrefetchRegistry, manifest: SplitManifest) -> Result<Page, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_ntex(async move {
            let route = ntex::web::get().to(move |req: ntex::web::HttpRequest| {
                crate::handle_response_inner(
                    move || prepare_prefetch_state(registry, manifest),
                    unit_shell,
                    req,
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

lets_expect! {
    expect(prefetch_page(registry, manifest)) as the_rendered_page {
        let registry = PrefetchRegistry::Empty;
        let manifest = SplitManifest::Absent;
        to renders_the_page { render_without_panic("Leptos over ntex") }
        when a_lazy_route_was_requested_for_prefetch {
            let registry = PrefetchRegistry::NamesTheLazyRoute;
            to renders_the_page { render_without_panic("Leptos over ntex") }
            when the_split_manifest_lists_its_module {
                let manifest = SplitManifest::ListsTheLazyRoute;
                to preloads_the_module { render_without_panic("href=\"/pkg/lazy_route_module.wasm\"") }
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

#[cfg(feature = "islands-router")]
mod keyed_lists {
    use super::*;

    /// The render mode of the route that holds the list.
    #[derive(Clone, Copy)]
    enum Mode {
        OutOfOrder,
        PartiallyBlocked,
        InOrder,
        Async,
    }

    /// The type of the keys the `<For>` gives its items.
    #[derive(Clone, Copy)]
    enum Keys {
        Integers,
        Strings,
        /// Strings that hold the end of an HTML comment and an element.
        Markup,
    }

    fn keyed_list_uri(mode: Mode, keys: Keys) -> &'static str {
        match (mode, keys) {
            (Mode::OutOfOrder, Keys::Integers) => "/out/integers",
            (Mode::OutOfOrder, Keys::Strings) => "/out/strings",
            (Mode::OutOfOrder, Keys::Markup) => "/out/markup",
            (Mode::PartiallyBlocked, Keys::Integers) => "/partial/integers",
            (Mode::PartiallyBlocked, Keys::Strings) => "/partial/strings",
            (Mode::PartiallyBlocked, Keys::Markup) => "/partial/markup",
            (Mode::InOrder, Keys::Integers) => "/in/integers",
            (Mode::InOrder, Keys::Strings) => "/in/strings",
            (Mode::InOrder, Keys::Markup) => "/in/markup",
            (Mode::Async, Keys::Integers) => "/async/integers",
            (Mode::Async, Keys::Strings) => "/async/strings",
            (Mode::Async, Keys::Markup) => "/async/markup",
        }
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

    #[component]
    fn KeyedListApp() -> impl IntoView {
        provide_meta_context();
        view! {
            <Router><main><Routes fallback=|| ()>
                <Route path=path!("/out/integers") view=IntegerKeys/>
                <Route path=path!("/out/strings") view=StringKeys/>
                <Route path=path!("/out/markup") view=MarkupKeys/>
                <Route path=path!("/partial/integers") ssr=SsrMode::PartiallyBlocked view=IntegerKeys/>
                <Route path=path!("/partial/strings") ssr=SsrMode::PartiallyBlocked view=StringKeys/>
                <Route path=path!("/partial/markup") ssr=SsrMode::PartiallyBlocked view=MarkupKeys/>
                <Route path=path!("/in/integers") ssr=SsrMode::InOrder view=IntegerKeys/>
                <Route path=path!("/in/strings") ssr=SsrMode::InOrder view=StringKeys/>
                <Route path=path!("/in/markup") ssr=SsrMode::InOrder view=MarkupKeys/>
                <Route path=path!("/async/integers") ssr=SsrMode::Async view=IntegerKeys/>
                <Route path=path!("/async/strings") ssr=SsrMode::Async view=StringKeys/>
                <Route path=path!("/async/markup") ssr=SsrMode::Async view=MarkupKeys/>
            </Routes></main></Router>
        }
    }

    fn keyed_list_shell() -> impl IntoView {
        view! { <!DOCTYPE html><html><head><MetaTags/></head><body><KeyedListApp/></body></html> }
    }

    const INTEGER_ITEMS: &str =
        "<!--bo-item-1--><li>1</li><!--bc-item-1--><!--bo-item-2--><li>2</li><!--bc-item-2-->";
    const STRING_ITEMS: &str = r#"<!--bo-item-"ada"--><li>ada</li><!--bc-item-"ada"--><!--bo-item-"bob"--><li>bob</li><!--bc-item-"bob"-->"#;
    const MARKUP_ITEMS: &str =
        r#"<!--bo-item-"--><b>ada</b>"--><li>item</li><!--bc-item-"--><b>ada</b>"-->"#;

    lets_expect! {
        expect(run_ntex(registered_page(Registration::App, KeyedListApp, keyed_list_shell, uri, HttpMethod::GET, false))) as keyed_list_markers {
            let mode = Mode::OutOfOrder;
            let keys = Keys::Integers;
            let uri = keyed_list_uri(mode, keys);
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
