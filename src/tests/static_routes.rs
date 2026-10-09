use super::*;
use crate::register_leptos_routes;
use leptos::config::LeptosOptions;
use leptos_meta::provide_meta_context;
use leptos_router::{
    SsrMode,
    components::{Route, Router, Routes},
    path,
    static_routes::StaticRoute,
};
use ntex::http::{StatusCode, header};
use ntex::web::{App as NtexApp, test};

/// A static render with incorrect framing/validator overrides, a valid
/// application-selected UTF-8 HTML MIME, and an unrelated marker. NamedFile
/// must derive byte framing/validators while preserving the explicit MIME.
#[component]
fn StaticFramingHeaderApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/framing")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                for (name, value) in [
                                    (ntex::http::header::CONTENT_LENGTH, "5"),
                                    (ntex::http::header::CONTENT_TYPE, "text/html; charset=utf-8"),
                                    (ntex::http::header::CONTENT_ENCODING, "bogus-encoding"),
                                    (ntex::http::header::TRANSFER_ENCODING, "chunked"),
                                    (ntex::http::header::CONTENT_RANGE, "bytes 0-0/0"),
                                    (ntex::http::header::ACCEPT_RANGES, "none"),
                                    (ntex::http::header::ETAG, "\"bogus-etag\""),
                                    (ntex::http::header::LAST_MODIFIED, "Thu, 01 Jan 1970 00:00:00 GMT"),
                                ] {
                                    res.insert_header(
                                        name,
                                        ntex::http::header::HeaderValue::from_static(value),
                                    );
                                }
                                res.insert_header(
                                    ntex::http::header::HeaderName::from_static("x-custom-marker"),
                                    ntex::http::header::HeaderValue::from_static("keep-me"),
                                );
                            }
                            view! { <h1>"Static Framing"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// A `SsrMode::Static` route registered with a terminal `*splat` segment —
/// matched by every distinct URL under `/files/` (the "wildcard static
/// route" scenario).
#[component]
fn StaticSplatApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/files/*any")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Static Splat File"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

#[derive(Clone, Copy)]
enum StaticAppKind {
    Home,
    Headers,
    Framing,
    Status,
    Redirect,
    Splat,
}

fn static_view(kind: StaticAppKind) -> AnyView {
    match kind {
        StaticAppKind::Home => StaticApp().into_any(),
        StaticAppKind::Headers => StaticHeaderApp().into_any(),
        StaticAppKind::Framing => StaticFramingHeaderApp().into_any(),
        StaticAppKind::Status => StaticStatusApp().into_any(),
        StaticAppKind::Redirect => StaticRedirectApp().into_any(),
        StaticAppKind::Splat => StaticSplatApp().into_any(),
    }
}

fn static_options(root: &std::path::Path) -> LeptosOptions {
    LeptosOptions::builder()
        .output_name("static_contract")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build()
}

#[derive(Debug)]
struct GenerationObservation {
    index: Option<String>,
    about: Option<String>,
    ok: Option<String>,
    gone: bool,
    server_error: bool,
}

async fn generation_observation(kind: StaticAppKind) -> GenerationObservation {
    let root = temp_site_root("static_generation_contract");
    let app_fn = move || static_view(kind);
    let (_routes, generator) = gen_route_list_with_ssg(app_fn);
    generator
        .try_generate(&static_options(&root))
        .await
        .expect("static generation");
    GenerationObservation {
        index: std::fs::read_to_string(root.join("index.html")).ok(),
        about: std::fs::read_to_string(root.join("about.html")).ok(),
        ok: std::fs::read_to_string(root.join("ok.html")).ok(),
        gone: root.join("gone.html").exists(),
        server_error: root.join("server-error.html").exists(),
    }
}

#[derive(Clone)]
enum Constraint {
    None,
    MatchCurrent,
    FailedMatch,
    Range(&'static str),
    MalformedRange,
}
#[derive(Clone, Copy)]
enum ArtifactState {
    Paired,
    ChangedBody,
    Legacy,
    RemovedBeforeReopen,
}

#[derive(Clone)]
struct StaticRequest {
    kind: StaticAppKind,
    uri: &'static str,
    pregenerate: bool,
    method: ntex::http::Method,
    constraint: Constraint,
    artifact: ArtifactState,
}
impl Default for StaticRequest {
    fn default() -> Self {
        Self {
            kind: StaticAppKind::Home,
            uri: "/",
            pregenerate: true,
            method: ntex::http::Method::GET,
            constraint: Constraint::None,
            artifact: ArtifactState::Paired,
        }
    }
}

#[derive(Debug)]
struct StaticObservation {
    status: StatusCode,
    body: String,
    content_type: Option<String>,
    content_length: Option<String>,
    encoding: Option<String>,
    transfer: Option<String>,
    content_range: Option<String>,
    ranges: Option<String>,
    etag: Option<String>,
    modified: Option<String>,
    marker: Option<String>,
    location: Option<String>,
    rendered_on_request: usize,
    disk_exists: bool,
}

async fn static_request(request: StaticRequest) -> StaticObservation {
    let root = temp_site_root("static_http_contract");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        let kind = request.kind;
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            static_view(kind)
        }
    };
    let (routes, generator) = gen_route_list_with_ssg(app_fn.clone());
    let options = static_options(&root);
    if request.pregenerate {
        generator
            .try_generate(&options)
            .await
            .expect("static generation");
    }
    let file = root.join(if request.uri == "/" {
        "index.html".to_owned()
    } else {
        format!("{}.html", request.uri.trim_start_matches('/'))
    });
    let mut _reopen_hook = None;
    match request.artifact {
        ArtifactState::Paired => {}
        ArtifactState::ChangedBody => std::fs::write(&file, "inconsistent-old-body").unwrap(),
        ArtifactState::Legacy => {
            let metadata = file
                .parent()
                .unwrap()
                .join(".leptos-static-metadata")
                .join(file.file_name().unwrap());
            let _ = std::fs::remove_file(metadata);
            std::fs::write(&file, "external-legacy-html").unwrap();
        }
        ArtifactState::RemovedBeforeReopen => {
            let path = root.to_path_buf();
            let owned = root.clone();
            _reopen_hook = Some(crate::static_routes::test_hooks::on_reopen(
                path,
                Box::new(move || std::fs::remove_dir_all(&owned)),
            ));
        }
    }
    let app = test::init_service(
        NtexApp::new()
            .state(options)
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let mut req = test::TestRequest::with_uri(request.uri).method(request.method);
    match request.constraint {
        Constraint::None => {}
        Constraint::MatchCurrent => {
            let full =
                test::call_service(&app, test::TestRequest::with_uri(request.uri).to_request())
                    .await;
            req = req.header(
                header::IF_NONE_MATCH,
                full.headers()
                    .get(header::ETAG)
                    .expect("full representation has validator")
                    .clone(),
            );
        }
        Constraint::FailedMatch => {
            req = req.header(header::IF_MATCH, "\"not-current\"");
        }
        Constraint::Range(range) => {
            req = req.header(header::RANGE, range);
        }
        Constraint::MalformedRange => {
            req = req.header(
                header::RANGE,
                header::HeaderValue::from_bytes(b"bytes=\xff").unwrap(),
            );
        }
    }
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let response = test::call_service(&app, req.to_request()).await;
    let rendered_on_request = count.load(std::sync::atomic::Ordering::Relaxed) - before;
    let value = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let status = response.status();
    let content_type = value(header::CONTENT_TYPE);
    let content_length = value(header::CONTENT_LENGTH);
    let encoding = value(header::CONTENT_ENCODING);
    let transfer = value(header::TRANSFER_ENCODING);
    let content_range = value(header::CONTENT_RANGE);
    let ranges = value(header::ACCEPT_RANGES);
    let etag = value(header::ETAG);
    let modified = value(header::LAST_MODIFIED);
    let marker = value(header::HeaderName::from_static(
        if matches!(request.kind, StaticAppKind::Framing) {
            "x-custom-marker"
        } else {
            "x-static-cache"
        },
    ));
    let location = value(header::LOCATION);
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    StaticObservation {
        status,
        body,
        content_type,
        content_length,
        encoding,
        transfer,
        content_range,
        ranges,
        etag,
        modified,
        marker,
        location,
        rendered_on_request,
        disk_exists: file.exists(),
    }
}

fn contains_html(text: &'static str) -> impl Fn(&String) -> lets_expect::AssertionResult {
    move |actual| {
        if actual.contains(text) {
            Ok(())
        } else {
            Err(lets_expect::AssertionError {
                message: vec![format!(
                    "Expected HTML containing {text:?}; received {actual:?}"
                )],
            })
        }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(generation_observation(kind))) as the_static_generation {
        let kind = StaticAppKind::Home;
        to writes_the_home_page { have(index) be_some_and contains_html("Static Home") }
        to writes_the_other_declared_page { have(about) be_some_and contains_html("Static About") }
        when the_routes_include_errors {
            let kind = StaticAppKind::Status;
            to writes_the_success { have(ok) be_some_and contains_html("Static OK") }
            to does_not_persist_client_errors { have(gone) be_false }
            to does_not_persist_server_errors { have(server_error) be_false }
        }
    }
}

/// The response statuses that [`StaticStatusCodeApp`] renders: `200` and every
/// code from 400 to 599.
fn rendered_status_codes() -> Vec<u16> {
    std::iter::once(200).chain(400..=599).collect()
}

/// A `SsrMode::Static` route `/status/:code` whose prerendered parameters are
/// [`rendered_status_codes`]; the page sets its `code` as the response status.
#[component]
fn StaticStatusCodeApp() -> impl IntoView {
    provide_meta_context();
    let codes = StaticRoute::new().prerender_params(|| async {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert(
            "code",
            rendered_status_codes()
                .iter()
                .map(ToString::to_string)
                .collect(),
        );
        params
    });

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/status/:code")
                        ssr=SsrMode::Static(codes)
                        view=|| {
                            let code = leptos_router::hooks::use_params_map()
                                .with_untracked(|params| params.get("code"))
                                .and_then(|code| code.parse::<u16>().ok())
                                .and_then(|code| StatusCode::from_u16(code).ok())
                                .expect("the route parameter is a status code");
                            if let Some(res) = use_context::<crate::ResponseOptions>() {
                                res.set_status(code);
                            }
                            view! { <h1>"Status Page"</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The codes among [`rendered_status_codes`] whose page one `try_generate`
/// pass of [`StaticStatusCodeApp`] left without a file `status/<code>.html` in
/// the site root.
async fn statuses_kept_out_of_the_site_root() -> Vec<u16> {
    let root = temp_site_root("static_status_codes");
    let (_routes, generator) = gen_route_list_with_ssg(StaticStatusCodeApp);
    generator
        .try_generate(&static_options(&root))
        .await
        .expect("static generation");
    rendered_status_codes()
        .into_iter()
        .filter(|code| !root.join("status").join(format!("{code}.html")).exists())
        .collect()
}

lets_expect::lets_expect! {
    expect(run_ntex(statuses_kept_out_of_the_site_root())) as the_statuses_whose_static_render_stays_out_of_the_site_root {
        to are_exactly_the_client_and_server_errors { equal((400..=599).collect::<Vec<u16>>()) }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(request))) as the_static_http_response {
        let request = StaticRequest::default();
        to serves_the_pregenerated_page { have(status) equal(StatusCode::OK), have(body) contains_html("Static Home"), have(rendered_on_request) equal(0_usize) }
        when the_method_is_head {
            let request = StaticRequest { method: ntex::http::Method::HEAD, ..Default::default() };
            to preserves_the_representation_metadata { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/html".to_owned())) }
        }
        when the_file_has_not_been_generated {
            let request = StaticRequest { pregenerate: false, ..Default::default() };
            to generates_and_serves_the_page { have(status) equal(StatusCode::OK), have(body) contains_html("Static Home"), have(disk_exists) be_true }
        }
        when the_body_no_longer_matches_its_metadata {
            let request = StaticRequest { artifact: ArtifactState::ChangedBody, ..Default::default() };
            to regenerates_a_valid_representation { have(status) equal(StatusCode::OK), have(body) contains_html("Static Home"), have(rendered_on_request) equal(1_usize) }
        }
        when the_artifact_is_legacy_html {
            let request = StaticRequest { artifact: ArtifactState::Legacy, ..Default::default() };
            to serves_the_existing_legacy_format { have(status) equal(StatusCode::OK), have(body) equal("external-legacy-html".to_owned()), have(rendered_on_request) equal(0_usize) }
        }
        when the_artifact_disappears_before_reopen {
            let request = StaticRequest { pregenerate: false, artifact: ArtifactState::RemovedBeforeReopen, ..Default::default() };
            to reports_a_controlled_failure { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR), have(body) equal(String::new()) }
        }
        when a_current_validator_is_sent {
            let request = StaticRequest { constraint: Constraint::MatchCurrent, ..Default::default() };
            to reports_not_modified { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
        }
        when a_partial_range_is_requested {
            let request = StaticRequest { constraint: Constraint::Range("bytes=0-3"), ..Default::default() };
            to serves_the_selected_bytes { have(status) equal(StatusCode::PARTIAL_CONTENT), have(body.len()) equal(4_usize), have(content_range) be_some }
        }
        when a_range_is_unsatisfiable {
            let request = StaticRequest { constraint: Constraint::Range("bytes=9000-9999"), ..Default::default() };
            to reports_range_not_satisfiable { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(body) equal(String::new()) }
        }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(request))) as the_captured_static_status {
        let constraint = Constraint::None;
        let pregenerate = true;
        let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", pregenerate, constraint, ..Default::default() };
        to replays_status_and_headers { have(status) equal(StatusCode::CREATED), have(marker) equal(Some("preserved".to_owned())), have(body) contains_html("Static Headers") }
        to does_not_rerender_a_paired_hit { have(rendered_on_request) equal(0_usize) }
        to uses_the_file_framing { have(content_length) not_equal(Some("5".to_owned())) }
        when generation_is_on_demand {
            let pregenerate = false;
            to preserves_status_on_the_first_request { have(status) equal(StatusCode::CREATED), have(marker) equal(Some("preserved".to_owned())), have(disk_exists) be_true }
        }
        when a_current_validator_is_sent {
            let constraint = Constraint::MatchCurrent;
            to reports_not_modified { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
        }
        when if_match_fails {
            let constraint = Constraint::FailedMatch;
            to reports_the_failed_precondition { have(status) equal(StatusCode::PRECONDITION_FAILED), have(body) equal(String::new()) }
        }
        when a_partial_range_is_requested {
            let constraint = Constraint::Range("bytes=0-3");
            to ignores_range_for_a_non_200_representation { have(status) equal(StatusCode::CREATED), have(body) contains_html("Static Headers"), have(content_range) be_none }
        }
        when the_range_is_unsatisfiable {
            let constraint = Constraint::Range("bytes=9000-9999");
            to ignores_range_for_a_non_200_representation { have(status) equal(StatusCode::CREATED), have(body) contains_html("Static Headers"), have(content_range) be_none }
        }
        when the_range_is_non_text {
            let constraint = Constraint::MalformedRange;
            to ignores_range_for_a_non_200_representation { have(status) equal(StatusCode::CREATED), have(body) contains_html("Static Headers"), have(content_range) be_none }
        }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(request))) as the_static_redirect {
        let constraint = Constraint::None;
        let pregenerate = true;
        let request = StaticRequest { kind: StaticAppKind::Redirect, uri: "/go", pregenerate, constraint, ..Default::default() };
        to preserves_the_redirect { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
        when generation_is_on_demand {
            let pregenerate = false;
            to redirects_on_the_first_request { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
        }
        when a_current_validator_is_sent {
            let constraint = Constraint::MatchCurrent;
            to keeps_redirecting { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
        }
        when a_range_is_sent {
            let constraint = Constraint::Range("bytes=0-3");
            to does_not_emit_range_artifacts { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())), have(content_range) be_none, have(body) equal(String::new()) }
        }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(request))) as the_static_error_response {
        let uri = "/gone";
        let request = StaticRequest { kind: StaticAppKind::Status, uri, pregenerate: false, ..Default::default() };
        to preserves_the_client_error_without_caching { have(status) equal(StatusCode::NOT_FOUND), have(disk_exists) be_false }
        when the_render_has_a_server_error {
            let uri = "/server-error";
            to preserves_the_server_error_without_caching { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR), have(disk_exists) be_false }
        }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(StaticRequest { kind: StaticAppKind::Framing, uri: "/framing", ..Default::default() }))) as the_static_file_framing {
        to preserves_the_application_marker { have(marker) equal(Some("keep-me".to_owned())), have(body) contains_html("Static Framing") }
        to preserves_the_explicit_html_media_type { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        to uses_the_file_length { have(content_length) not_equal(Some("5".to_owned())) }
        to does_not_use_a_fake_encoding { have(encoding) be_none }
        to does_not_use_a_fake_transfer_encoding { have(transfer) be_none }
        to does_not_use_a_fake_content_range { have(content_range) be_none }
        to advertises_actual_range_support { have(ranges) equal(Some("bytes".to_owned())) }
        to uses_the_file_validator { have(etag.clone()) be_some, have(etag) not_equal(Some("\"bogus-etag\"".to_owned())) }
        to uses_the_file_modification_time { have(modified.clone()) be_some, have(modified) not_equal(Some("Thu, 01 Jan 1970 00:00:00 GMT".to_owned())) }
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_request(request))) as the_static_path_rejection {
        let uri = "/files/../secret";
        let request = StaticRequest { kind: StaticAppKind::Splat, uri, pregenerate: false, ..Default::default() };
        to rejects_traversal { have(status) equal(StatusCode::NOT_FOUND), have(disk_exists) be_false }
        when the_path_contains_a_dotfile {
            let uri = "/files/.env";
            to rejects_the_dotfile { have(status) equal(StatusCode::NOT_FOUND), have(disk_exists) be_false }
        }
    }
}

#[derive(Debug)]
struct RegenerationObservation {
    listeners: usize,
    statuses: Vec<StatusCode>,
    bodies: Vec<String>,
}

async fn concurrent_regeneration(delete_after_first: bool) -> RegenerationObservation {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let root = temp_site_root("controlled_regeneration");
    let listeners = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let listeners = listeners.clone();
        move || {
            let listeners = listeners.clone();
            view! {
                <Router><Routes fallback=|| "missing">
                    <Route path=path!("/regen") ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| {
                        listeners.fetch_add(1, Ordering::SeqCst);
                        futures::stream::pending::<()>()
                    })) view=|| "regenerated"/>
                </Routes></Router>
            }
        }
    };
    let routes = crate::tests::gen_route_list(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let barrier = crate::static_routes::test_hooks::two_misses(root.to_path_buf());
    let (first, second) = futures::join!(
        test::call_service(&app, test::TestRequest::with_uri("/regen").to_request()),
        test::call_service(&app, test::TestRequest::with_uri("/regen").to_request())
    );
    drop(barrier);
    let mut statuses = vec![first.status(), second.status()];
    let mut bodies = vec![
        String::from_utf8(test::read_body(first).await.to_vec()).unwrap(),
        String::from_utf8(test::read_body(second).await.to_vec()).unwrap(),
    ];
    if delete_after_first {
        std::fs::remove_file(root.join("regen.html")).unwrap();
        let barrier = crate::static_routes::test_hooks::two_misses(root.to_path_buf());
        let (first, second) = futures::join!(
            test::call_service(&app, test::TestRequest::with_uri("/regen").to_request()),
            test::call_service(&app, test::TestRequest::with_uri("/regen").to_request())
        );
        drop(barrier);
        statuses.extend([first.status(), second.status()]);
        bodies.extend([
            String::from_utf8(test::read_body(first).await.to_vec()).unwrap(),
            String::from_utf8(test::read_body(second).await.to_vec()).unwrap(),
        ]);
    }
    RegenerationObservation {
        listeners: listeners.load(Ordering::SeqCst),
        statuses,
        bodies,
    }
}

fn all_regenerated(bodies: &[String]) -> lets_expect::AssertionResult {
    if bodies.iter().all(|body| body.contains("regenerated")) {
        Ok(())
    } else {
        Err(lets_expect::AssertionError {
            message: vec![format!(
                "Expected regenerated HTML in every response, received {bodies:?}"
            )],
        })
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(concurrent_regeneration(delete_after_first))) as the_controlled_static_regeneration {
        let delete_after_first = false;
        to serves_both_cold_callers { have(statuses) equal(vec![StatusCode::OK; 2]), have(bodies) all_regenerated }
        to installs_one_listener { have(listeners) equal(1_usize) }
        when the_persisted_file_is_deleted {
            let delete_after_first = true;
            to serves_the_next_cold_callers { have(statuses) equal(vec![StatusCode::OK; 4]), have(bodies) all_regenerated }
            to reuses_the_existing_listener { have(listeners) equal(1_usize) }
        }
    }
}

#[derive(Debug)]
struct RepeatedStaticObservation {
    statuses: Vec<StatusCode>,
    headers: Vec<Option<String>>,
    renders: usize,
}
async fn repeated_static_hits() -> RepeatedStaticObservation {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let root = temp_site_root("repeated_static_hits");
    let count = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, Ordering::Relaxed);
            StaticHeaderApp()
        }
    };
    let (routes, generator) = gen_route_list_with_ssg(app_fn.clone());
    generator
        .try_generate(&static_options(&root))
        .await
        .expect("static generation");
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let before = count.load(Ordering::Relaxed);
    let first =
        test::call_service(&app, test::TestRequest::with_uri("/headers").to_request()).await;
    let second =
        test::call_service(&app, test::TestRequest::with_uri("/headers").to_request()).await;
    let third =
        test::call_service(&app, test::TestRequest::with_uri("/headers").to_request()).await;
    let statuses = vec![first.status(), second.status(), third.status()];
    let headers = [&first, &second, &third]
        .into_iter()
        .map(|response| {
            response
                .headers()
                .get("x-static-cache")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })
        .collect();
    RepeatedStaticObservation {
        statuses,
        headers,
        renders: count.load(Ordering::Relaxed) - before,
    }
}
lets_expect::lets_expect! {
    expect(run_ntex(repeated_static_hits())) as repeated_static_hits {
        to replays_the_status_every_time { have(statuses) equal(vec![StatusCode::CREATED; 3]) }
        to replays_the_headers_every_time { have(headers) equal(vec![Some("preserved".to_owned()); 3]) }
        to reuses_the_persisted_representation { have(renders) equal(0_usize) }
    }
}

struct PollUnwindWitness(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for PollUnwindWitness {
    fn drop(&mut self) {
        self.0.store(
            std::thread::panicking(),
            std::sync::atomic::Ordering::SeqCst,
        );
    }
}

struct OwnerReadingStream {
    stop: futures::channel::oneshot::Receiver<()>,
    value: StoredValue<usize>,
    panic_on_stop: bool,
    unwound: std::sync::Arc<std::sync::atomic::AtomicBool>,
    events: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}
impl futures::Stream for OwnerReadingStream {
    type Item = ();
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        use std::future::Future;
        match std::pin::Pin::new(&mut self.stop).poll(cx) {
            std::task::Poll::Pending => std::task::Poll::Pending,
            std::task::Poll::Ready(_) if self.panic_on_stop => {
                let _witness = PollUnwindWitness(self.unwound.clone());
                panic!("regeneration poll probe")
            }
            std::task::Poll::Ready(_) => std::task::Poll::Ready(None),
        }
    }
}
impl Drop for OwnerReadingStream {
    fn drop(&mut self) {
        self.events
            .lock()
            .unwrap()
            .push(format!("stream:{:?}", self.value.try_get_value()));
    }
}
async fn terminated_regeneration_inner(
    panic_on_stop: bool,
    unwound: std::sync::Arc<std::sync::atomic::AtomicBool>,
    events: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) -> Vec<String> {
    use std::sync::{Arc, Mutex};
    let root = temp_site_root("regeneration_eof");
    let (stop, receiver) = futures::channel::oneshot::channel();
    let receiver = Arc::new(Mutex::new(Some(receiver)));
    let app_fn = {
        let events = events.clone();
        move || {
            let events = events.clone();
            let receiver = receiver.clone();
            let unwound = unwound.clone();
            view! { <Router><Routes fallback=|| "missing">
                <Route path=path!("/terminal") ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| {
                    let events_for_cleanup = events.clone();
                    on_cleanup(move || events_for_cleanup.lock().unwrap().push("owner".to_owned()));
                    OwnerReadingStream { stop: receiver.lock().unwrap().take().unwrap(), value: StoredValue::new(7), panic_on_stop, unwound: unwound.clone(), events: events.clone() }
                })) view=|| "terminal"/>
            </Routes></Router> }
        }
    };
    let routes = crate::tests::gen_route_list(app_fn.clone());
    let runtime = routes[0].runtime.clone();
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let response =
        test::call_service(&app, test::TestRequest::with_uri("/terminal").to_request()).await;
    assert_eq!(response.status(), StatusCode::OK);
    stop.send(()).unwrap();
    ntex::time::timeout(
        ntex::time::Millis(1000),
        futures::future::poll_fn(|cx| {
            if events.lock().unwrap().len() == 2 {
                std::task::Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        }),
    )
    .await
    .expect("regeneration EOF did not finish its cleanup sequence");
    drop(runtime);
    events.lock().unwrap().clone()
}
fn terminated_regeneration(panic_on_stop: bool) -> Vec<String> {
    let unwound = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = events.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_ntex(terminated_regeneration_inner(
            panic_on_stop,
            unwound.clone(),
            observed,
        ))
    }));
    if let Err(payload) = result {
        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("regeneration poll probe"),
            "unrelated panic must fail the scenario"
        );
    }
    assert_eq!(
        unwound.load(std::sync::atomic::Ordering::SeqCst),
        panic_on_stop,
        "the stream must actually unwind only for the panic scenario"
    );
    events.lock().unwrap().clone()
}
lets_expect::lets_expect! {
    expect(terminated_regeneration(panic_on_stop)) as the_terminated_regeneration_stream {
        let panic_on_stop = false;
        to drops_before_its_reactive_values_are_cleaned { equal(vec!["stream:Some(7)".to_owned(), "owner".to_owned()]) }
        when polling_the_stream_panics {
            let panic_on_stop = true;
            to preserves_the_same_cleanup_order { equal(vec!["stream:Some(7)".to_owned(), "owner".to_owned()]) }
        }
    }
}
async fn static_method_response(
    configuration: bool,
    allow_get: bool,
    method: ntex::http::Method,
) -> StatusCode {
    use crate::{LeptosRoutes, NtexRouteListing};
    let root = temp_site_root("static_method_contract");
    std::fs::create_dir_all(&*root).unwrap();
    std::fs::write(root.join("method.html"), "legacy-method").unwrap();
    let mut methods = vec![leptos_router::Method::Post];
    if allow_get {
        methods.push(leptos_router::Method::Get);
    }
    let routes = vec![NtexRouteListing::new(
        "/method".to_owned(),
        SsrMode::Static(StaticRoute::new()),
        methods,
        Vec::new(),
    )];
    let app = NtexApp::new().state(
        LeptosOptions::builder()
            .output_name("static_method_contract")
            .site_root(root.to_string_lossy().into_owned())
            .build(),
    );
    let app = if configuration {
        app.configure(|cfg| {
            cfg.leptos_routes(routes.clone(), || "rendered");
        })
    } else {
        app.leptos_routes(routes, || "rendered")
    };
    let app = test::init_service(app).await;
    test::call_service(
        &app,
        test::TestRequest::with_uri("/method")
            .method(method)
            .to_request(),
    )
    .await
    .status()
}
lets_expect::lets_expect! {
    expect(run_ntex(static_method_response(configuration, allow_get, method))) as the_static_method_dispatch {
        let configuration = false;
        let allow_get = false;
        let method = ntex::http::Method::POST;
        when registered_on_the_app {
            when only_post_is_listed {
                to accepts_the_listed_post { equal(StatusCode::OK) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal(StatusCode::NOT_FOUND) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal(StatusCode::NOT_FOUND) } }
            }
            when get_is_also_listed {
                let allow_get = true;
                to accepts_the_listed_post { equal(StatusCode::OK) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal(StatusCode::OK) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal(StatusCode::OK) } }
            }
        }
        when registered_on_service_configuration {
            let configuration = true;
            when only_post_is_listed {
                to accepts_the_listed_post { equal(StatusCode::OK) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal(StatusCode::NOT_FOUND) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal(StatusCode::NOT_FOUND) } }
            }
            when get_is_also_listed {
                let allow_get = true;
                to accepts_the_listed_post { equal(StatusCode::OK) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal(StatusCode::OK) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal(StatusCode::OK) } }
            }
        }
    }
}

#[derive(Clone)]
struct InheritedRegenerationContext(u8);
#[derive(Clone)]
struct AdditionalRegenerationContext(u8);
#[derive(Clone)]
struct RenderRegenerationContext(u8);

type RegenerationContext = (Option<u8>, Option<u8>, Option<u8>);
fn regeneration_context() -> RegenerationContext {
    (
        use_context::<InheritedRegenerationContext>().map(|value| value.0),
        use_context::<AdditionalRegenerationContext>().map(|value| value.0),
        use_context::<RenderRegenerationContext>().map(|value| value.0),
    )
}
#[derive(Clone, Debug, PartialEq)]
enum RegenerationScopeEvent {
    Context(&'static str, RegenerationContext),
    Drop(RegenerationContext, Option<usize>),
    Cleanup,
}
#[derive(Clone, Copy, PartialEq)]
enum RegenerationEnd {
    Eof,
    Panic,
}
#[derive(Clone, Copy)]
enum RegenerationCommand {
    Trigger,
    Finish,
}
struct ScopedSubscriptionProbe {
    commands: futures::channel::mpsc::Receiver<RegenerationCommand>,
    pending_before: Option<futures::channel::oneshot::Sender<()>>,
    pending_after: Option<futures::channel::oneshot::Sender<()>>,
    triggered: bool,
    end: RegenerationEnd,
    unwound: std::sync::Arc<std::sync::atomic::AtomicBool>,
    value: StoredValue<usize>,
    events: std::sync::Arc<std::sync::Mutex<Vec<RegenerationScopeEvent>>>,
}
impl futures::Stream for ScopedSubscriptionProbe {
    type Item = ();
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        match futures::Stream::poll_next(std::pin::Pin::new(&mut self.commands), cx) {
            std::task::Poll::Pending => {
                let (stage, signal) = if self.triggered {
                    ("pending_after", self.pending_after.take())
                } else {
                    ("pending_before", self.pending_before.take())
                };
                if let Some(signal) = signal {
                    self.events
                        .lock()
                        .unwrap()
                        .push(RegenerationScopeEvent::Context(
                            stage,
                            regeneration_context(),
                        ));
                    let _ = signal.send(());
                }
                std::task::Poll::Pending
            }
            std::task::Poll::Ready(Some(RegenerationCommand::Trigger)) => {
                self.events
                    .lock()
                    .unwrap()
                    .push(RegenerationScopeEvent::Context(
                        "trigger",
                        regeneration_context(),
                    ));
                self.triggered = true;
                std::task::Poll::Ready(Some(()))
            }
            std::task::Poll::Ready(Some(RegenerationCommand::Finish)) => {
                self.events
                    .lock()
                    .unwrap()
                    .push(RegenerationScopeEvent::Context(
                        "terminal",
                        regeneration_context(),
                    ));
                if self.end == RegenerationEnd::Panic {
                    let _witness = PollUnwindWitness(self.unwound.clone());
                    panic!("controlled regeneration context panic");
                }
                std::task::Poll::Ready(None)
            }
            std::task::Poll::Ready(None) => panic!("fixture sender must outlive the subscription"),
        }
    }
}
impl Drop for ScopedSubscriptionProbe {
    fn drop(&mut self) {
        self.events
            .lock()
            .unwrap()
            .push(RegenerationScopeEvent::Drop(
                regeneration_context(),
                self.value.try_get_value(),
            ));
    }
}

async fn regeneration_scope_inner(
    startup: bool,
    end: RegenerationEnd,
    unwound: std::sync::Arc<std::sync::atomic::AtomicBool>,
    events: std::sync::Arc<std::sync::Mutex<Vec<RegenerationScopeEvent>>>,
    keep_sender: std::sync::Arc<
        std::sync::Mutex<Option<futures::channel::mpsc::Sender<RegenerationCommand>>>,
    >,
) {
    use crate::LeptosRoutes;
    use futures::SinkExt;
    use std::sync::{Arc, Mutex};
    let body = async move {
        let root = temp_site_root("regeneration_scope");
        let options = static_options(&root);
        let (mut commands, receiver) = futures::channel::mpsc::channel(1);
        *keep_sender.lock().unwrap() = Some(commands.clone());
        let (pending_before, first_pending) = futures::channel::oneshot::channel();
        let (pending_after, next_pending) = futures::channel::oneshot::channel();
        let (cleaned, cleanup_done) = futures::channel::oneshot::channel();
        let controls = Arc::new(Mutex::new(Some((
            receiver,
            pending_before,
            pending_after,
            cleaned,
        ))));
        let app_fn = {
            let events = events.clone();
            move || {
                provide_context(RenderRegenerationContext(79));
                let events = events.clone();
                let controls = controls.clone();
                let unwound = unwound.clone();
                view! { <Router><Routes fallback=|| "missing">
                    <Route path=path!("/scope") ssr=SsrMode::Static(StaticRoute::new().regenerate(move |_| {
                        events.lock().unwrap().push(RegenerationScopeEvent::Context("factory", regeneration_context()));
                        let (receiver, pending_before, pending_after, cleaned) = controls.lock().unwrap().take().unwrap();
                        let cleanup_events = events.clone();
                        on_cleanup(move || {
                            cleanup_events.lock().unwrap().push(RegenerationScopeEvent::Cleanup);
                            let _ = cleaned.send(());
                        });
                        ScopedSubscriptionProbe {
                            commands: receiver, pending_before: Some(pending_before), pending_after: Some(pending_after),
                            triggered: false, end, unwound: unwound.clone(), value: StoredValue::new(7), events: events.clone(),
                        }
                    })) view=|| "contextual generation"/>
                </Routes></Router> }
            }
        };
        let additional = || provide_context(AdditionalRegenerationContext(31));
        let (routes, generator) =
            gen_route_list_with_exclusions_and_ssg_and_context(app_fn.clone(), None, additional);
        if startup {
            generator
                .try_generate(&options)
                .await
                .expect("static generation");
        } else {
            drop(generator);
            let app = test::init_service(
                NtexApp::new()
                    .state(options)
                    .leptos_routes_with_context(routes, additional, app_fn),
            )
            .await;
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/scope").to_request()).await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "on-demand initial render"
            );
            let _ = test::read_body(response).await;
        }
        first_pending
            .await
            .expect("subscription reaches initial Pending");
        commands.send(RegenerationCommand::Trigger).await.unwrap();
        next_pending
            .await
            .expect("regeneration completes before next Pending");
        commands.send(RegenerationCommand::Finish).await.unwrap();
        cleanup_done
            .await
            .expect("subscription owner cleanup completes");
    };
    let caller = Owner::new();
    caller.with(|| provide_context(InheritedRegenerationContext(53)));
    let body = caller.with(|| leptos::reactive::computed::ScopedFuture::new(body));
    crate::owner::OwnerContextFuture::new(body).await;
}

fn regeneration_scope(startup: bool, end: RegenerationEnd) -> Vec<RegenerationScopeEvent> {
    let unwound = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let panic_witness = unwound.clone();
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = events.clone();
    let keep_sender = std::sync::Arc::new(std::sync::Mutex::new(None));
    let kept = keep_sender.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_ntex(async move {
            ntex::time::timeout(
                ntex::time::Millis(2000),
                regeneration_scope_inner(startup, end, panic_witness, observed, kept),
            )
            .await
            .expect("controlled subscription lifecycle completes");
        })
    }));
    assert_eq!(
        unwound.load(std::sync::atomic::Ordering::SeqCst),
        end == RegenerationEnd::Panic,
        "the subscription must actually unwind only for the panic scenario"
    );
    if let Err(payload) = outcome {
        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("controlled regeneration context panic"),
            "a timeout or unrelated panic must not satisfy the terminal scenario"
        );
    }
    drop(keep_sender);
    events.lock().unwrap().clone()
}
fn preserves_regeneration_scope(
    actual: &Vec<RegenerationScopeEvent>,
) -> lets_expect::AssertionResult {
    // Each SSR render gets a new root Owner: unrelated caller context must not
    // cross that boundary, while additional and render context must survive.
    let context = (None, Some(31), Some(79));
    lets_expect::equal(vec![
        RegenerationScopeEvent::Context("factory", context),
        RegenerationScopeEvent::Context("pending_before", context),
        RegenerationScopeEvent::Context("trigger", context),
        RegenerationScopeEvent::Context("pending_after", context),
        RegenerationScopeEvent::Context("terminal", context),
        RegenerationScopeEvent::Drop(context, Some(7)),
        RegenerationScopeEvent::Cleanup,
    ])(actual)
}
lets_expect::lets_expect! {
    expect(regeneration_scope(startup, end)) as reactive_scope_of_static_regeneration {
        let startup = true;
        let end = RegenerationEnd::Eof;
        to preserves_its_scope_through_completion { preserves_regeneration_scope }
        when subscription_poll_panics {
            let end = RegenerationEnd::Panic;
            to preserves_its_scope_during_unwind { preserves_regeneration_scope }
        }
        when first_render_is_on_demand {
            let startup = false;
            to preserves_its_scope_through_completion { preserves_regeneration_scope }
            when subscription_poll_panics {
                let end = RegenerationEnd::Panic;
                to preserves_its_scope_during_unwind { preserves_regeneration_scope }
            }
        }
    }
}

#[derive(Debug)]
struct StaticNameObservation {
    status: StatusCode,
    rendered: usize,
    published: bool,
}

/// Requests `uri` from the wildcard static route of [`StaticSplatApp`] and
/// reports whether the page was published as `file` under the site root.
async fn static_name_request(uri: &'static str, file: &'static str) -> StaticNameObservation {
    let root = temp_site_root("static_name");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticSplatApp()
        }
    };
    let (routes, _generator) = gen_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let response = test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
    StaticNameObservation {
        status: response.status(),
        rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
        published: root.join(file).exists(),
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(static_name_request(uri, file))) as the_static_page_name {
        let uri = "/files/plain";
        let file = "files/plain.html";
        to publishes_the_page { have(status) equal(StatusCode::OK), have(published) be_true }
        when the_well_known_directory_is_below_the_first_segment {
            let uri = "/files/.well-known/x";
            let file = "files/.well-known/x.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_c0_control_character {
            let uri = "/files/a%1Bb";
            let file = "files/a\u{1b}b.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_the_delete_character {
            let uri = "/files/a%7Fb";
            let file = "files/a\u{7f}b.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_c1_control_character {
            let uri = "/files/a%C2%85b";
            let file = "files/a\u{85}b.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_last_segment_is_index {
            let uri = "/files/index";
            let file = "files/index.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
            when it_differs_in_case {
                let uri = "/files/Index";
                let file = "files/Index.html";
                to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
            }
            when a_code_point_that_hfs_plus_ignores_is_inside_it {
                let uri = "/files/ind%E2%80%8Cex";
                let file = "files/ind\u{200C}ex.html";
                to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
            }
        }
        when a_directory_segment_ends_with_html {
            let uri = "/files/guide.html/x";
            let file = "files/guide.html/x.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
            when the_suffix_differs_in_case {
                let uri = "/files/guide.HTML/x";
                let file = "files/guide.HTML/x.html";
                to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
            }
        }
        when the_name_begins_with_a_dot_after_a_code_point_that_hfs_plus_ignores {
            let uri = "/files/%E2%80%8C.x";
            let file = "files/\u{200C}.x.html";
            to refuses_the_path_without_rendering { have(status) equal(StatusCode::NOT_FOUND), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_code_point_that_hfs_plus_ignores {
            let uri = "/files/a%E2%80%8Cb";
            let file = "files/a\u{200C}b.html";
            to publishes_the_page { have(status) equal(StatusCode::OK), have(published) be_true }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CollidingDirectoryObservation {
    /// The statuses of the responses to the two requests, in order.
    statuses: (StatusCode, StatusCode),
    /// Whether `files/guide.html` under the site root is a file after both.
    page_is_a_file: bool,
}

/// Requests `first` and then `second` from the wildcard static route of
/// [`StaticSplatApp`] on an empty site root.
async fn colliding_directory_request(
    first: &'static str,
    second: &'static str,
) -> CollidingDirectoryObservation {
    let root = temp_site_root("static_colliding_directory");
    let (routes, _generator) = gen_route_list_with_ssg(StaticSplatApp);
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticSplatApp)),
    )
    .await;
    let mut statuses = Vec::new();
    for uri in [first, second] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        statuses.push(response.status());
    }
    CollidingDirectoryObservation {
        statuses: (statuses[0], statuses[1]),
        page_is_a_file: root.join("files/guide.html").is_file(),
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(colliding_directory_request(first, second))) as the_colliding_directory_request {
        let first = "/files/guide.html/x";
        let second = "/files/guide";
        to refuses_the_path_below_the_page_and_publishes_the_page {
            equal(CollidingDirectoryObservation {
                statuses: (StatusCode::NOT_FOUND, StatusCode::OK),
                page_is_a_file: true,
            })
        }
        when the_page_is_requested_first {
            let first = "/files/guide";
            let second = "/files/guide.html/x";
            to publishes_the_page_and_refuses_the_path_below_it {
                equal(CollidingDirectoryObservation {
                    statuses: (StatusCode::OK, StatusCode::NOT_FOUND),
                    page_is_a_file: true,
                })
            }
        }
    }
}

/// A `SsrMode::Static` route `/docs/:slug` whose only prerendered parameter
/// is `slug`.
#[component]
fn StaticSlugApp(slug: &'static str) -> impl IntoView {
    provide_meta_context();
    let slugs = StaticRoute::new().prerender_params(move || async move {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert("slug", vec![slug.to_owned()]);
        params
    });

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/docs/:slug")
                        ssr=SsrMode::Static(slugs)
                        view=|| view! { <h1>"Static Slug Page"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

#[derive(Debug)]
struct SlugGeneration {
    failed: Vec<String>,
    published: bool,
}

/// Runs `try_generate` over [`StaticSlugApp`] with `slug` and reports the
/// paths it returned as failed and whether the page was published as `file`
/// under the site root.
async fn slug_generation(slug: &'static str, file: &'static str) -> SlugGeneration {
    let root = temp_site_root("static_slug_generation");
    let (_routes, generator) = gen_route_list_with_ssg(move || view! { <StaticSlugApp slug /> });
    let failed = match generator.try_generate(&static_options(&root)).await {
        Ok(_) => Vec::new(),
        Err(error) => error
            .failures()
            .iter()
            .map(|(path, _)| path.clone())
            .collect(),
    };
    SlugGeneration {
        failed,
        published: root.join(file).exists(),
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(slug_generation(slug, file))) as the_generated_static_page_name {
        let slug = "plain";
        let file = "docs/plain.html";
        to publishes_the_page { have(failed) equal(Vec::<String>::new()), have(published) be_true }
        when the_well_known_directory_is_below_the_first_segment {
            let slug = ".well-known/x";
            let file = "docs/.well-known/x.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/.well-known/x".to_owned()]), have(published) be_false }
        }
        when the_name_holds_a_c0_control_character {
            let slug = "a\u{1b}b";
            let file = "docs/a\u{1b}b.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/a\u{1b}b".to_owned()]), have(published) be_false }
        }
        when the_name_holds_a_c1_control_character {
            let slug = "a\u{85}b";
            let file = "docs/a\u{85}b.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/a\u{85}b".to_owned()]), have(published) be_false }
        }
        when the_value_holds_an_empty_segment {
            let slug = "a//b";
            let file = "docs/a/b.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/a//b".to_owned()]), have(published) be_false }
        }
        when the_value_is_index {
            let slug = "index";
            let file = "docs/index.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/index".to_owned()]), have(published) be_false }
            when it_differs_in_case {
                let slug = "INDEX";
                let file = "docs/INDEX.html";
                to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/INDEX".to_owned()]), have(published) be_false }
            }
        }
        when the_value_has_a_directory_segment_that_ends_with_html {
            let slug = "guide.html/x";
            let file = "docs/guide.html/x.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/guide.html/x".to_owned()]), have(published) be_false }
            when the_suffix_differs_in_case {
                let slug = "guide.Html/x";
                let file = "docs/guide.Html/x.html";
                to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/guide.Html/x".to_owned()]), have(published) be_false }
            }
            when a_code_point_that_hfs_plus_ignores_follows_it {
                let slug = "guide.html\u{FEFF}/x";
                let file = "docs/guide.html\u{FEFF}/x.html";
                to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/guide.html\u{FEFF}/x".to_owned()]), have(published) be_false }
            }
        }
        when the_value_begins_with_a_dot_after_a_code_point_that_hfs_plus_ignores {
            let slug = "\u{FEFF}.x";
            let file = "docs/\u{FEFF}.x.html";
            to fails_the_path_without_publishing { have(failed) equal(vec!["/docs/\u{FEFF}.x".to_owned()]), have(published) be_false }
        }
        when the_value_holds_a_code_point_that_hfs_plus_ignores {
            let slug = "a\u{FEFF}b";
            let file = "docs/a\u{FEFF}b.html";
            to publishes_the_page { have(failed) equal(Vec::<String>::new()), have(published) be_true }
        }
    }
}

/// Static routes `/`, `/about` and `/:slug`, each of which renders its own
/// marker.
#[component]
fn StaticAliasApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"HOME-PAGE"</h1> }
                    />
                    <Route
                        path=path!("/about")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"ABOUT-PAGE"</h1> }
                    />
                    <Route
                        path=path!("/:slug")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"SLUG-PAGE"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The marker of the [`StaticAliasApp`] page that `body` holds.
fn alias_page(body: &str) -> Option<&'static str> {
    ["HOME-PAGE", "ABOUT-PAGE", "SLUG-PAGE"]
        .into_iter()
        .find(|marker| body.contains(marker))
}

#[derive(Debug, PartialEq, Eq)]
struct AliasObservation {
    /// The status and page of the response to the first request.
    first: (StatusCode, Option<&'static str>),
    /// The page served for `/about` after the first request.
    about: Option<&'static str>,
    /// The page served for `/` after the first request.
    home: Option<&'static str>,
}

/// Requests `first` from [`StaticAliasApp`] on an empty site root, then
/// `/about` and `/`.
async fn alias_request(first: &'static str) -> AliasObservation {
    let root = temp_site_root("static_alias");
    let (routes, _generator) = gen_route_list_with_ssg(StaticAliasApp);
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticAliasApp)),
    )
    .await;
    let mut pages = Vec::new();
    for uri in [first, "/about", "/"] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let status = response.status();
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        pages.push((status, alias_page(&body)));
    }
    AliasObservation {
        first: pages[0],
        about: pages[1].1,
        home: pages[2].1,
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(alias_request(first))) as the_static_alias_request {
        let first = "/about";
        to serves_each_page_under_its_own_path {
            equal(AliasObservation {
                first: (StatusCode::OK, Some("ABOUT-PAGE")),
                about: Some("ABOUT-PAGE"),
                home: Some("HOME-PAGE"),
            })
        }
        when the_first_request_names_the_index_file_of_the_root {
            let first = "/index";
            to is_refused_and_keeps_each_page {
                equal(AliasObservation {
                    first: (StatusCode::NOT_FOUND, None),
                    about: Some("ABOUT-PAGE"),
                    home: Some("HOME-PAGE"),
                })
            }
            when it_differs_in_case {
                let first = "/Index";
                to is_refused_and_keeps_each_page {
                    equal(AliasObservation {
                        first: (StatusCode::NOT_FOUND, None),
                        about: Some("ABOUT-PAGE"),
                        home: Some("HOME-PAGE"),
                    })
                }
            }
        }
    }
}

/// Whether the page of a [`StaticAliasApp`] path is published before the
/// request that a spelling of the path makes.
#[derive(Clone, Copy, Debug)]
enum Publication {
    /// The site root is empty: the request is a cache miss.
    Absent,
    /// A request for the path as the page is rendered for published the page
    /// first: the request is a cache hit.
    Published,
}

#[derive(Debug, PartialEq, Eq)]
struct SpellingObservation {
    /// When the page is published first: the status of the response to the
    /// request that published it and the pages under the site root after it.
    published: Option<(StatusCode, Vec<String>)>,
    /// The status of the response to the request for the spelling and the
    /// page that it shows.
    response: (StatusCode, Option<&'static str>),
    /// How many times the app rendered for the request for the spelling.
    rendered: usize,
    /// The pages under the site root after the request for the spelling.
    pages: Vec<String>,
}

/// Requests `spelling` from [`StaticAliasApp`]; with
/// [`Publication::Published`], requests `page` first.
async fn spelling_request(
    page: &'static str,
    spelling: &'static str,
    publication: Publication,
) -> SpellingObservation {
    let root = temp_site_root("static_spelling");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticAliasApp()
        }
    };
    let (routes, _generator) = gen_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let published = match publication {
        Publication::Absent => None,
        Publication::Published => {
            let response =
                test::call_service(&app, test::TestRequest::with_uri(page).to_request()).await;
            let status = response.status();
            test::read_body(response).await;
            Some((status, pages_under(&root)))
        }
    };
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let response =
        test::call_service(&app, test::TestRequest::with_uri(spelling).to_request()).await;
    let status = response.status();
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    SpellingObservation {
        published,
        response: (status, alias_page(&body)),
        rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
        pages: pages_under(&root),
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(spelling_request(page, spelling, publication))) as the_static_page_requested_by_a_spelling {
        let page = "/about";
        let spelling = "/about";
        let publication = Publication::Absent;
        to renders_and_publishes_the_page {
            equal(SpellingObservation {
                published: None,
                response: (StatusCode::OK, Some("ABOUT-PAGE")),
                rendered: 1,
                pages: vec!["about.html".to_owned()],
            })
        }
        when the_page_is_published {
            let publication = Publication::Published;
            to serves_the_published_page_without_rendering {
                equal(SpellingObservation {
                    published: Some((StatusCode::OK, vec!["about.html".to_owned()])),
                    response: (StatusCode::OK, Some("ABOUT-PAGE")),
                    rendered: 0,
                    pages: vec!["about.html".to_owned()],
                })
            }
        }
        when the_spelling_percent_encodes_a_character_that_the_page_path_holds_as_it_is {
            let spelling = "/%61bout";
            to is_refused_without_rendering_or_publishing {
                equal(SpellingObservation {
                    published: None,
                    response: (StatusCode::NOT_FOUND, None),
                    rendered: 0,
                    pages: Vec::new(),
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to is_refused_without_serving_the_published_page {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, vec!["about.html".to_owned()])),
                        response: (StatusCode::NOT_FOUND, None),
                        rendered: 0,
                        pages: vec!["about.html".to_owned()],
                    })
                }
            }
        }
        when the_page_path_percent_encodes_text_outside_ascii {
            let page = "/caf%C3%A9";
            let spelling = "/caf%C3%A9";
            to renders_and_publishes_the_page {
                equal(SpellingObservation {
                    published: None,
                    response: (StatusCode::OK, Some("SLUG-PAGE")),
                    rendered: 1,
                    pages: vec!["caf\u{e9}.html".to_owned()],
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to serves_the_published_page_without_rendering {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, vec!["caf\u{e9}.html".to_owned()])),
                        response: (StatusCode::OK, Some("SLUG-PAGE")),
                        rendered: 0,
                        pages: vec!["caf\u{e9}.html".to_owned()],
                    })
                }
            }
            when the_spelling_writes_the_hex_digits_in_lowercase {
                let spelling = "/caf%c3%a9";
                to is_refused_without_rendering_or_publishing {
                    equal(SpellingObservation {
                        published: None,
                        response: (StatusCode::NOT_FOUND, None),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, vec!["caf\u{e9}.html".to_owned()])),
                            response: (StatusCode::NOT_FOUND, None),
                            rendered: 0,
                            pages: vec!["caf\u{e9}.html".to_owned()],
                        })
                    }
                }
            }
            when the_spelling_holds_the_text_unencoded {
                let spelling = "/caf\u{e9}";
                to is_refused_without_rendering_or_publishing {
                    equal(SpellingObservation {
                        published: None,
                        response: (StatusCode::NOT_FOUND, None),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, vec!["caf\u{e9}.html".to_owned()])),
                            response: (StatusCode::NOT_FOUND, None),
                            rendered: 0,
                            pages: vec!["caf\u{e9}.html".to_owned()],
                        })
                    }
                }
            }
        }
        when the_page_path_holds_a_percent_sign {
            let page = "/50%25";
            let spelling = "/50%25";
            to renders_and_publishes_the_page {
                equal(SpellingObservation {
                    published: None,
                    response: (StatusCode::OK, Some("SLUG-PAGE")),
                    rendered: 1,
                    pages: vec!["50%.html".to_owned()],
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to serves_the_published_page_without_rendering {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, vec!["50%.html".to_owned()])),
                        response: (StatusCode::OK, Some("SLUG-PAGE")),
                        rendered: 0,
                        pages: vec!["50%.html".to_owned()],
                    })
                }
            }
            when the_spelling_holds_the_percent_sign_unencoded {
                let spelling = "/50%";
                to is_refused_without_rendering_or_publishing {
                    equal(SpellingObservation {
                        published: None,
                        response: (StatusCode::NOT_FOUND, None),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, vec!["50%.html".to_owned()])),
                            response: (StatusCode::NOT_FOUND, None),
                            rendered: 0,
                            pages: vec!["50%.html".to_owned()],
                        })
                    }
                }
            }
        }
    }
}

/// A static route `/files/*rest` whose page shows the value of `rest` as
/// `REST[<value>]`.
#[component]
fn StaticRestApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/files/*rest")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| {
                            let rest = leptos_router::hooks::use_params_map()
                                .with_untracked(|params| params.get("rest"))
                                .unwrap_or_default();
                            view! { <p>{format!("REST[{rest}]")}</p> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The value of `rest` that a [`StaticRestApp`] page shows.
fn shown_rest(body: &str) -> Option<String> {
    let start = body.find("REST[")? + "REST[".len();
    let end = start + body[start..].find(']')?;
    Some(body[start..end].to_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct EmptySegmentObservation {
    /// The status of the response to the first request, the value its page
    /// shows, and how many times the app rendered for it.
    first: (StatusCode, Option<String>, usize),
    /// The value that the page served for the path without empty segments
    /// shows after the first request.
    canonical: Option<String>,
}

/// Requests `first` from [`StaticRestApp`] on an empty site root, then
/// `canonical`.
async fn empty_segment_request(
    first: &'static str,
    canonical: &'static str,
) -> EmptySegmentObservation {
    let root = temp_site_root("static_empty_segment");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticRestApp()
        }
    };
    let (routes, _generator) = gen_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let mut pages = Vec::new();
    for uri in [first, canonical] {
        let before = count.load(std::sync::atomic::Ordering::Relaxed);
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let status = response.status();
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        let rendered = count.load(std::sync::atomic::Ordering::Relaxed) - before;
        pages.push((status, shown_rest(&body), rendered));
    }
    let canonical = pages.pop().and_then(|(_, shown, _)| shown);
    EmptySegmentObservation {
        first: pages.pop().unwrap(),
        canonical,
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(empty_segment_request(first, canonical))) as the_static_request_with_empty_segments {
        let first = "/files/a/x";
        let canonical = "/files/a/x";
        to serves_the_page_of_its_path {
            equal(EmptySegmentObservation {
                first: (StatusCode::OK, Some("a/x".to_owned()), 1),
                canonical: Some("a/x".to_owned()),
            })
        }
        when the_first_request_has_an_empty_segment_after_the_route_prefix {
            let first = "/files//a/x";
            to is_refused_without_rendering_and_keeps_the_page_of_the_path_without_it {
                equal(EmptySegmentObservation {
                    first: (StatusCode::NOT_FOUND, None, 0),
                    canonical: Some("a/x".to_owned()),
                })
            }
        }
        when the_first_request_has_an_empty_interior_segment {
            let first = "/files/a//x";
            to is_refused_without_rendering_and_keeps_the_page_of_the_path_without_it {
                equal(EmptySegmentObservation {
                    first: (StatusCode::NOT_FOUND, None, 0),
                    canonical: Some("a/x".to_owned()),
                })
            }
        }
    }
}

/// A request to [`StaticRestApp`] and the value of `rest` that it names.
type RestRequest = (&'static str, &'static str);

/// Whether the file system of the site root opens one file for two names.
/// Measured on the site root of the fixture, not assumed from the platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileNames {
    OneFile,
    Distinct,
}

#[derive(Debug)]
struct SpellingAliasObservation {
    /// The values of `rest` that the two requests name, in order.
    values: (&'static str, &'static str),
    /// Whether the file system of the site root opens a file that the
    /// fixture names by the first value for the second value.
    names: FileNames,
    /// The status of the response to the first request.
    first: StatusCode,
    /// The value that the page served for the second request shows.
    second: Option<String>,
}

/// Requests `first` and then `second` from [`StaticRestApp`] on an empty site
/// root.
async fn spelling_alias_request(
    first: RestRequest,
    second: RestRequest,
) -> SpellingAliasObservation {
    let root = temp_site_root("static_spelling_alias");
    let probe = root.join("probe");
    std::fs::create_dir(&probe).unwrap();
    std::fs::write(probe.join(first.1), "").unwrap();
    let names = if probe.join(second.1).exists() {
        FileNames::OneFile
    } else {
        FileNames::Distinct
    };
    let (routes, _generator) = gen_route_list_with_ssg(StaticRestApp);
    let app = test::init_service(
        NtexApp::new()
            .state(static_options(&root))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticRestApp)),
    )
    .await;
    let first_status = test::call_service(&app, test::TestRequest::with_uri(first.0).to_request())
        .await
        .status();
    let response =
        test::call_service(&app, test::TestRequest::with_uri(second.0).to_request()).await;
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    SpellingAliasObservation {
        values: (first.1, second.1),
        names,
        first: first_status,
        second: shown_rest(&body),
    }
}

/// The first page is served, and the page served for the second request
/// shows the value of the first where the file system opens one file for both
/// names, and its own value otherwise.
fn show_the_first_value_where_the_names_open_one_file(
    actual: &SpellingAliasObservation,
) -> lets_expect::AssertionResult {
    let expected = match actual.names {
        FileNames::OneFile => actual.values.0,
        FileNames::Distinct => actual.values.1,
    };
    if actual.first == StatusCode::OK && actual.second.as_deref() == Some(expected) {
        Ok(())
    } else {
        Err(lets_expect::AssertionError {
            message: vec![format!(
                "Expected the first page to be served with 200 and the second page to show {expected:?}; received {actual:?}"
            )],
        })
    }
}

lets_expect::lets_expect! {
    expect(run_ntex(spelling_alias_request(first, second))) as the_static_spelling_alias_request {
        let first = ("/files/About", "About");
        let second = ("/files/about", "about");
        to serves_the_page_of_the_first_spelling_where_the_file_system_folds_case {
            show_the_first_value_where_the_names_open_one_file
        }
        when the_spellings_differ_in_unicode_normalization {
            let first = ("/files/cafe%CC%81", "cafe\u{301}");
            let second = ("/files/caf%C3%A9", "caf\u{e9}");
            to serves_the_page_of_the_first_spelling_where_the_file_system_normalizes {
                show_the_first_value_where_the_names_open_one_file
            }
        }
    }
}

/// The pages under `dir`, as paths relative to it, in order: the files in it
/// and in its subdirectories, leaving out the entries whose names begin with
/// `.`, which belong to the storage.
fn pages_under(dir: &std::path::Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.map(Result::unwrap) {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(dir).unwrap();
                files.push(relative.to_string_lossy().into_owned());
            }
        }
    }
    files.sort();
    files
}

/// Set in a child process that [`observed_in_a_child`] starts.
const CHILD_RUN: &str = "LEPTOS_NTEX_STATIC_CHILD_RUN";
/// The start of the line that the child prints about its run.
const OUTCOME: &str = "outcome: ";

/// What `run` gives, as `Debug` text, or `escaped <payload>` when a panic
/// leaves it; `None` when the child prints neither.
///
/// A panic in `run` prints a panic message, which would make the report of
/// a failed leaf read as a crash rather than as a failed expectation, so
/// `run` takes a process of its own: the subject re-executes this test
/// binary for the selected leaf, the child runs `run` and prints the line,
/// and the parent reads it and drops what the child wrote to stderr.
fn observed_in_a_child<T: std::fmt::Debug>(run: impl FnOnce() -> T) -> Option<String> {
    use std::io::Read;
    if std::env::var_os(CHILD_RUN).is_some() {
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            Ok(value) => format!("{value:?}"),
            Err(payload) => {
                let payload = payload
                    .downcast_ref::<&str>()
                    .map(|text| (*text).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a payload that is not text".to_owned());
                format!("escaped {payload}")
            }
        };
        // libtest has already written this leaf's name without a line break.
        println!();
        println!("{OUTCOME}{outcome}");
        std::process::exit(0);
    }
    let leaf = std::thread::current()
        .name()
        .expect("libtest names the selected leaf")
        .to_owned();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &leaf, "--nocapture", "--test-threads=1"])
        .env(CHILD_RUN, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn the child process");
    let mut stderr = child.stderr.take().unwrap();
    let stderr = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
    });
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .expect("read the child process");
    child.wait().expect("wait for the child process");
    stderr.join().expect("read stderr");
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(OUTCOME))
        .map(str::to_owned)
}

/// The line that a child prints about a run that gives `value`.
fn outcome(value: impl std::fmt::Debug) -> Option<String> {
    Some(format!("{value:?}"))
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a child prints the fields as the `Debug` text of its outcome"
)]
struct LongRouteRequest {
    status: StatusCode,
    rendered: usize,
    /// The pages under `files/` of the site root after the request.
    published: Vec<String>,
}

/// Requests `uri` from the wildcard static route of [`StaticSplatApp`] on an
/// empty site root, in a child process ([`observed_in_a_child`]).
fn long_route_request(uri: String) -> Option<String> {
    observed_in_a_child(move || {
        run_ntex(async move {
            let root = temp_site_root("static_long_route");
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let app_fn = {
                let count = count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    StaticSplatApp()
                }
            };
            let (routes, _generator) = gen_route_list_with_ssg(app_fn.clone());
            let app = test::init_service(
                NtexApp::new()
                    .state(static_options(&root))
                    .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
            )
            .await;
            let before = count.load(std::sync::atomic::Ordering::Relaxed);
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
            LongRouteRequest {
                status: response.status(),
                rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
                published: pages_under(&root.join("files")),
            }
        })
    })
}

// `http::Uri` accepts at most 65534 bytes. A name this long cannot be stored,
// so a page that is rendered fails to be published. The route that
// `RoutePath::canonical` writes for a path that spells it in another way is
// up to three times as long as the path.
lets_expect::lets_expect! {
    expect(long_route_request(uri)) as the_static_request_for_a_long_route {
        // The route is the path: 7 + 65527 = 65534 bytes.
        let uri = format!("/files/{}", "x".repeat(65_527));

        to renders_the_page_and_fails_to_store_it {
            equal(outcome(LongRouteRequest {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                rendered: 1,
                published: Vec::new(),
            }))
        }

        when the_route_is_longer_than_the_uri_parser_accepts {
            // The route writes each `%` as `%25`: 9 + 3 × 21842 = 65535 bytes.
            let uri = format!("/files/xx{}", "%".repeat(21_842));
            to is_refused_without_rendering {
                equal(outcome(LongRouteRequest {
                    status: StatusCode::NOT_FOUND,
                    rendered: 0,
                    published: Vec::new(),
                }))
            }

            when it_grows_by_text_outside_ascii {
                // The route writes each `é` as `%C3%A9`: 9 + 6 × 10921 = 65535
                // bytes.
                let uri = format!("/files/xx{}", "é".repeat(10_921));
                to is_refused_without_rendering {
                    equal(outcome(LongRouteRequest {
                        status: StatusCode::NOT_FOUND,
                        rendered: 0,
                        published: Vec::new(),
                    }))
                }
            }
        }
    }
}

/// A `SsrMode::Static` route `/docs/:slug` whose prerendered parameter values
/// are `slugs`.
#[component]
fn StaticSlugsApp(slugs: Vec<String>) -> impl IntoView {
    provide_meta_context();
    let slugs = StaticRoute::new().prerender_params(move || {
        let slugs = slugs.clone();
        async move {
            let mut params = leptos_router::static_routes::StaticParamsMap::new();
            params.insert("slug", slugs);
            params
        }
    });

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/docs/:slug")
                        ssr=SsrMode::Static(slugs)
                        view=|| view! { <h1>"Static Slugs Page"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a child prints the fields as the `Debug` text of its outcome"
)]
struct LongRouteGeneration {
    /// The paths that `try_generate` returned as failed.
    failed: Vec<String>,
    /// How many times the app rendered during `try_generate`.
    rendered: usize,
    /// The pages under `docs/` of the site root after generation.
    published: Vec<String>,
}

/// Runs `try_generate` over [`StaticSlugsApp`] with the values `plain` and
/// `slug`, in a child process ([`observed_in_a_child`]).
fn long_route_generation(slug: String) -> Option<String> {
    observed_in_a_child(move || {
        run_ntex(async move {
            let root = temp_site_root("static_long_route_generation");
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let slugs = vec!["plain".to_owned(), slug];
            let app_fn = {
                let count = count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    view! { <StaticSlugsApp slugs=slugs.clone() /> }
                }
            };
            let (_routes, generator) = gen_route_list_with_ssg(app_fn);
            let before = count.load(std::sync::atomic::Ordering::Relaxed);
            let failed = match generator.try_generate(&static_options(&root)).await {
                Ok(_) => Vec::new(),
                Err(error) => error
                    .failures()
                    .iter()
                    .map(|(path, _)| path.clone())
                    .collect(),
            };
            LongRouteGeneration {
                failed,
                rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
                published: pages_under(&root.join("docs")),
            }
        })
    })
}

lets_expect::lets_expect! {
    expect(long_route_generation(slug)) as the_generated_long_route {
        // The route is 6 + 2 + 3 × 21842 = 65534 bytes, the most that
        // `http::Uri` accepts.
        let slug = format!("xx{}", "%".repeat(21_842));

        to renders_the_page_fails_to_store_it_and_publishes_the_others {
            equal(outcome(LongRouteGeneration {
                failed: vec![format!("/docs/xx{}", "%".repeat(21_842))],
                rendered: 2,
                published: vec!["plain.html".to_owned()],
            }))
        }

        when the_route_is_one_byte_longer {
            let slug = format!("xxx{}", "%".repeat(21_842));
            to fails_without_rendering_and_publishes_the_others {
                equal(outcome(LongRouteGeneration {
                    failed: vec![format!("/docs/xxx{}", "%".repeat(21_842))],
                    rendered: 1,
                    published: vec!["plain.html".to_owned()],
                }))
            }
        }
    }
}

/// A static route `/t/:slug` whose only prerendered parameter is `slug`, and
/// whose page shows the value of the parameter as `SLUG[<value>]`.
#[component]
fn StaticParamApp(slug: &'static str) -> impl IntoView {
    provide_meta_context();
    let slugs = StaticRoute::new().prerender_params(move || async move {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert("slug", vec![slug.to_owned()]);
        params
    });

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/t/:slug")
                        ssr=SsrMode::Static(slugs)
                        view=|| {
                            let slug = leptos_router::hooks::use_params_map()
                                .with_untracked(|params| params.get("slug"))
                                .unwrap_or_default();
                            view! { <p>{format!("SLUG[{slug}]")}</p> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The parameter value that a [`StaticParamApp`] page shows.
fn shown_slug(body: &str) -> Option<String> {
    let start = body.find("SLUG[")? + "SLUG[".len();
    let end = start + body[start..].find(']')?;
    Some(body[start..end].to_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct ParamGeneration {
    /// What `try_generate` returned: the count of completed paths, or the
    /// paths that failed.
    generated: Result<usize, Vec<String>>,
    /// The value that the page stored as `file` under the site root shows.
    stored: Option<String>,
    /// The status of a request for `uri` after generation, the value its
    /// page shows, and how many times the app rendered for it.
    served: (StatusCode, Option<String>, usize),
}

/// Runs `try_generate` over [`StaticParamApp`] with `slug`, reads the page
/// stored as `file`, then requests `uri`. The run takes a thread of its own,
/// so that a panic in it is observed as `Err`.
fn param_generation(
    slug: &'static str,
    file: &'static str,
    uri: &'static str,
) -> Result<ParamGeneration, &'static str> {
    std::thread::spawn(move || {
        run_ntex(async move {
            let root = temp_site_root("static_param_generation");
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let app_fn = {
                let count = count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    view! { <StaticParamApp slug /> }
                }
            };
            let (routes, generator) = gen_route_list_with_ssg(app_fn.clone());
            let options = static_options(&root);
            let generated = match generator.try_generate(&options).await {
                Ok(report) => Ok(report.completed),
                Err(error) => Err(error
                    .failures()
                    .iter()
                    .map(|(path, _)| path.clone())
                    .collect()),
            };
            let stored = std::fs::read_to_string(root.join(file))
                .ok()
                .and_then(|body| shown_slug(&body));
            let app = test::init_service(
                NtexApp::new()
                    .state(options)
                    .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
            )
            .await;
            let before = count.load(std::sync::atomic::Ordering::Relaxed);
            let response =
                test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
            let status = response.status();
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            let rendered = count.load(std::sync::atomic::Ordering::Relaxed) - before;
            ParamGeneration {
                generated,
                stored,
                served: (status, shown_slug(&body), rendered),
            }
        })
    })
    .join()
    .map_err(|_| "the run panicked")
}

lets_expect::lets_expect! {
    expect(param_generation(slug, file, uri)) as the_generated_parameter_value {
        let slug = "plain";
        let file = "t/plain.html";
        let uri = "/t/plain";
        to is_stored_and_served_under_its_name {
            equal(Ok(ParamGeneration {
                generated: Ok(1),
                stored: Some("plain".to_owned()),
                served: (StatusCode::OK, Some("plain".to_owned()), 0),
            }))
        }
        when the_value_holds_a_space {
            let slug = "hello world";
            let file = "t/hello world.html";
            let uri = "/t/hello%20world";
            to is_stored_and_served_under_its_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("hello world".to_owned()),
                    served: (StatusCode::OK, Some("hello world".to_owned()), 0),
                }))
            }
        }
        when the_value_holds_a_question_mark {
            let slug = "x?y";
            let file = "t/x?y.html";
            let uri = "/t/x%3Fy";
            to is_stored_and_served_under_its_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x?y".to_owned()),
                    served: (StatusCode::OK, Some("x?y".to_owned()), 0),
                }))
            }
        }
        when the_value_holds_a_number_sign {
            let slug = "x#y";
            let file = "t/x#y.html";
            let uri = "/t/x%23y";
            to is_stored_and_served_under_its_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x#y".to_owned()),
                    served: (StatusCode::OK, Some("x#y".to_owned()), 0),
                }))
            }
        }
        when the_value_holds_text_outside_ascii {
            let slug = "été";
            let file = "t/été.html";
            let uri = "/t/%C3%A9t%C3%A9";
            to is_stored_and_served_under_its_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("été".to_owned()),
                    served: (StatusCode::OK, Some("été".to_owned()), 0),
                }))
            }
        }
        when the_value_is_percent_encoded_text {
            let slug = "a%41";
            let file = "t/aA.html";
            let uri = "/t/aA";
            to is_stored_and_served_under_its_decoded_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("aA".to_owned()),
                    served: (StatusCode::OK, Some("aA".to_owned()), 0),
                }))
            }
        }
        when the_value_holds_a_percent_sign_that_encodes_nothing {
            let slug = "50%";
            let file = "t/50%.html";
            let uri = "/t/50%25";
            to is_stored_and_served_under_its_name {
                equal(Ok(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("50%".to_owned()),
                    served: (StatusCode::OK, Some("50%".to_owned()), 0),
                }))
            }
        }
    }
}

/// What the page of a static render read from the request it observed.
#[derive(Debug, PartialEq, Eq)]
struct ObservedRequest {
    method: String,
    path: String,
    /// Each header line as `(name, value)`, sorted.
    headers: Vec<(String, String)>,
    /// The scheme that ntex resolves for the request.
    scheme: String,
}

/// A static route `/observed` whose page adds to `seen` what it reads from
/// its request.
#[component]
fn StaticRequestApp(seen: std::sync::Arc<std::sync::Mutex<Vec<ObservedRequest>>>) -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/observed")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=move || {
                            let observed = expect_context::<crate::Request>()
                                .with(|request| {
                                    let mut headers = request
                                        .headers()
                                        .iter()
                                        .map(|(name, value)| {
                                            (
                                                name.as_str().to_owned(),
                                                String::from_utf8_lossy(value.as_bytes())
                                                    .into_owned(),
                                            )
                                        })
                                        .collect::<Vec<_>>();
                                    headers.sort();
                                    ObservedRequest {
                                        method: request.method().as_str().to_owned(),
                                        path: request.path().to_owned(),
                                        headers,
                                        scheme: request.connection_info().scheme().to_owned(),
                                    }
                                })
                                .expect("the request of the render");
                            seen.lock().unwrap().push(observed);
                            view! { <p>"observed"</p> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// What starts the render of a static page.
#[derive(Clone, Copy, Debug)]
enum RenderStart {
    /// `try_generate` at startup.
    Startup,
    /// A request for a page that is not stored yet, with a host, a cookie,
    /// a forwarded scheme and an `Accept` of its own.
    Visitor,
}

/// The requests that the renders of [`StaticRequestApp`] observed when
/// `start` started them on an empty site root.
fn observed_requests(start: RenderStart) -> Vec<ObservedRequest> {
    run_ntex(async move {
        let root = temp_site_root("static_render_request");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let app_fn = {
            let seen = seen.clone();
            move || view! { <StaticRequestApp seen=seen.clone() /> }
        };
        let (routes, generator) = gen_route_list_with_ssg(app_fn.clone());
        match start {
            RenderStart::Startup => {
                generator
                    .try_generate(&static_options(&root))
                    .await
                    .expect("static generation");
            }
            RenderStart::Visitor => {
                drop(generator);
                let app =
                    test::init_service(NtexApp::new().state(static_options(&root)).configure(
                        |cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone()),
                    ))
                    .await;
                let response = test::call_service(
                    &app,
                    test::TestRequest::with_uri("/observed")
                        .header(header::HOST, "visitor.example")
                        .header(header::COOKIE, "session=visitor")
                        .header("x-forwarded-proto", "https")
                        .header(header::ACCEPT, "application/xhtml+xml")
                        .to_request(),
                )
                .await;
                assert_eq!(response.status(), StatusCode::OK, "the visitor's request");
            }
        }
        std::mem::take(&mut *seen.lock().unwrap())
    })
}

lets_expect::lets_expect! {
    expect(observed_requests(start)) as the_request_a_static_render_observes {
        let start = RenderStart::Startup;

        to is_the_request_of_the_adapter {
            equal(vec![ObservedRequest {
                method: "GET".to_owned(),
                path: "/observed".to_owned(),
                headers: vec![
                    ("accept".to_owned(), "text/html".to_owned()),
                    ("host".to_owned(), "localhost:8080".to_owned()),
                ],
                scheme: "http".to_owned(),
            }])
        }

        when a_visitor_requests_a_page_that_is_not_stored {
            let start = RenderStart::Visitor;
            to is_the_request_of_the_adapter_and_not_of_the_visitor {
                equal(vec![ObservedRequest {
                    method: "GET".to_owned(),
                    path: "/observed".to_owned(),
                    headers: vec![
                        ("accept".to_owned(), "text/html".to_owned()),
                        ("host".to_owned(), "localhost:8080".to_owned()),
                    ],
                    scheme: "http".to_owned(),
                }])
            }
        }
    }
}
