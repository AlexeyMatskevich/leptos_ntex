use super::*;
use crate::register_leptos_routes;
use crate::static_routes::outcome_fixture::{Generated, IoValue, PolicyErrorValue};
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
use server_fn::redirect::REDIRECT_HEADER;

/// A static render with incorrect framing/validator overrides, a valid
/// application-selected media type other than the media types of a page for
/// which the application selects none, and an unrelated marker. The file
/// response must not take its byte framing or its validators from those
/// overrides, and keeps the selected media type.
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
                                    (ntex::http::header::CONTENT_TYPE, "application/xhtml+xml; charset=utf-8"),
                                    (ntex::http::header::CONTENT_ENCODING, "bogus-encoding"),
                                    (ntex::http::header::TRANSFER_ENCODING, "chunked"),
                                    (ntex::http::header::CONTENT_RANGE, "bytes 0-0/0"),
                                    (ntex::http::header::ACCEPT_RANGES, "none"),
                                    (ntex::http::header::ETAG, "\"bogus-etag\""),
                                    (ntex::http::header::LAST_MODIFIED, "Thu, 01 Jan 1970 00:00:00 GMT"),
                                    (ntex::http::header::HeaderName::from_static("content-x-unknown"), "1"),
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
                        view=|| {
                            let path = leptos_router::hooks::use_location().pathname.get_untracked();
                            view! { <h1>{format!("{SPLAT_PAGE}{path}]")}</h1> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The text of the page of [`StaticSplatApp`] before the path of its
/// render, which `]` follows.
const SPLAT_PAGE: &str = "Static Splat File for [";

/// The body of an answer of [`StaticSplatApp`].
#[derive(Debug, PartialEq, Eq)]
enum SplatBody {
    Empty,
    /// A body that holds the page rendered for the path that it carries.
    ThePage(String),
    Other(String),
}

impl SplatBody {
    /// The body whose bytes are `body`.
    fn of(body: &[u8]) -> Self {
        let text = String::from_utf8_lossy(body).into_owned();
        if text.is_empty() {
            return Self::Empty;
        }
        match text
            .split_once(SPLAT_PAGE)
            .and_then(|(_, rest)| rest.split_once(']'))
        {
            Some((path, _)) => Self::ThePage(path.to_owned()),
            None => Self::Other(text),
        }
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
    let root = crate::tests::support::root::TempRoot::new("static_generation_contract");
    let app_fn = move || static_view(kind);
    let (_routes, generator) = crate::generate_route_list_with_ssg(app_fn);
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
    /// The value of the field `Islands-Router` of the request, when it has
    /// one.
    islands_router: Option<&'static str>,
    /// The value of the field `Accept` of the request, when it has one.
    accept: Option<&'static str>,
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
            islands_router: None,
            accept: None,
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
    unknown_content: Option<String>,
    location: Option<String>,
    vary: Option<String>,
    /// The field `serverfnredirect`.
    client_redirect: Option<String>,
    /// Each field of the response with each of its values, as
    /// `(name, value)` with the name in lower case, in the order of the
    /// names and, for one name, in the order of the response.
    fields: Vec<(String, String)>,
    /// The bytes of the file of the page before the request, when it is there.
    stored: Option<String>,
    /// The bytes of the file of the page after the request, when it is there.
    published: Option<String>,
    rendered_on_request: usize,
    disk_exists: bool,
}

impl StaticObservation {
    /// What the response shows of who answered.
    fn answered(&self) -> Answered {
        let field = |name: &str| {
            self.fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value.clone())
        };
        Answered {
            status: self.status.as_u16(),
            allow: field("allow"),
            cache_control: field("cache-control"),
        }
    }
}

/// What an [`Answer`] keeps of `ETag` or `Last-Modified`, whose values one
/// site does not share with another.
#[derive(Debug, PartialEq)]
enum Validator {
    /// The answer has no such field.
    Absent,
    /// The index of the first answer of the same site whose field has the
    /// values of this one.
    FirstIn(usize),
}

/// What a [`StaticObservation`] tells of the answer: each field of the
/// response with each of its values, with `ETag` and `Last-Modified` as
/// [`Validator`] says, and the bytes of the page [`without_nonces`].
#[derive(Debug, PartialEq)]
struct Answer {
    status: StatusCode,
    body: String,
    /// The fields of the response but `ETag` and `Last-Modified`.
    fields: Vec<(String, String)>,
    etag: Validator,
    modified: Validator,
    stored: Option<String>,
    published: Option<String>,
    rendered_on_request: usize,
    disk_exists: bool,
}

/// `text` with the value of each attribute `nonce` left out, because the
/// adapter provides each render with a nonce of its own.
fn without_nonces(text: &str) -> String {
    const ATTRIBUTE: &str = "nonce=\"";
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(ATTRIBUTE) {
        let value = start + ATTRIBUTE.len();
        kept.push_str(&rest[..value]);
        rest = &rest[value..];
        match rest.find('"') {
            Some(end) => rest = &rest[end..],
            None => break,
        }
    }
    kept.push_str(rest);
    kept
}

/// The answers of `observed`, the observations of one site in the order of
/// their requests.
fn answers(observed: Vec<StaticObservation>) -> Vec<Answer> {
    let values = |observation: &StaticObservation, name: &str| -> Vec<String> {
        observation
            .fields
            .iter()
            .filter(|(field, _)| field == name)
            .map(|(_, value)| value.clone())
            .collect()
    };
    let validator = |observation: &StaticObservation, name: &str| {
        let own = values(observation, name);
        if own.is_empty() {
            return Validator::Absent;
        }
        Validator::FirstIn(
            observed
                .iter()
                .position(|earlier| values(earlier, name) == own)
                .expect("the answer itself has its values"),
        )
    };
    let validators: Vec<(Validator, Validator)> = observed
        .iter()
        .map(|observation| {
            (
                validator(observation, "etag"),
                validator(observation, "last-modified"),
            )
        })
        .collect();
    observed
        .into_iter()
        .zip(validators)
        .map(|(observation, (etag, modified))| Answer {
            status: observation.status,
            body: without_nonces(&observation.body),
            etag,
            modified,
            fields: observation
                .fields
                .into_iter()
                .filter(|(name, _)| name != "etag" && name != "last-modified")
                .collect(),
            stored: observation.stored.as_deref().map(without_nonces),
            published: observation.published.as_deref().map(without_nonces),
            rendered_on_request: observation.rendered_on_request,
            disk_exists: observation.disk_exists,
        })
        .collect()
}

/// The registration of the routes of a site through which a request goes;
/// each registration has a handler of its own over the same site.
#[derive(Clone, Copy, PartialEq)]
enum Registration {
    First,
    Second,
}

/// One request of a sequence to a site.
#[derive(Clone, Copy)]
struct SiteRequest {
    islands_router: Option<&'static str>,
    through: Registration,
}

async fn static_request(request: StaticRequest) -> StaticObservation {
    let only = SiteRequest {
        islands_router: request.islands_router,
        through: Registration::First,
    };
    let mut observed = static_requests(&request, &[only]).await;
    observed.pop().expect("one request is made")
}

/// Prepares one site as `request` says and makes `request` to it once for
/// each element of `sequence`, in their order, each with its value of the
/// field `Islands-Router` and through its registration.
async fn static_requests(
    request: &StaticRequest,
    sequence: &[SiteRequest],
) -> Vec<StaticObservation> {
    let root = crate::tests::support::root::TempRoot::new("static_http_contract");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        let kind = request.kind;
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            static_view(kind)
        }
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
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
    let mut _reopen = None;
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
            _reopen = Some(crate::checkpoint::arm_async(
                crate::checkpoint::AsyncStep::ArtifactReopening,
                crate::checkpoint::Key::Path(path),
                crate::checkpoint::AsyncAction::Run(Box::new(move || {
                    std::fs::remove_dir_all(&owned).expect("the site root is removed");
                })),
            ));
        }
    }
    let stored = std::fs::read_to_string(&file).ok();
    let register = || {
        test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
        )
    };
    let first = register().await;
    let second = if sequence
        .iter()
        .any(|step| step.through == Registration::Second)
    {
        Some(register().await)
    } else {
        None
    };
    let mut observed = Vec::new();
    for &SiteRequest {
        islands_router,
        through,
    } in sequence
    {
        let app = match through {
            Registration::First => &first,
            Registration::Second => second.as_ref().expect("the sequence names it"),
        };
        let mut req = test::TestRequest::with_uri(request.uri).method(request.method.clone());
        match request.constraint {
            Constraint::None => {}
            Constraint::MatchCurrent => {
                let full =
                    test::call_service(app, test::TestRequest::with_uri(request.uri).to_request())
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
        if let Some(value) = islands_router {
            req = req.header("Islands-Router", value);
        }
        if let Some(value) = request.accept {
            req = req.header(header::ACCEPT, value);
        }
        let before = count.load(std::sync::atomic::Ordering::Relaxed);
        let response = test::call_service(app, req.to_request()).await;
        let rendered_on_request = count.load(std::sync::atomic::Ordering::Relaxed) - before;
        let headers = response.headers();
        let status = response.status();
        let content_type = support::http::field(headers, header::CONTENT_TYPE);
        let content_length = support::http::field(headers, header::CONTENT_LENGTH);
        let encoding = support::http::field(headers, header::CONTENT_ENCODING);
        let transfer = support::http::field(headers, header::TRANSFER_ENCODING);
        let content_range = support::http::field(headers, header::CONTENT_RANGE);
        let ranges = support::http::field(headers, header::ACCEPT_RANGES);
        let etag = support::http::field(headers, header::ETAG);
        let modified = support::http::field(headers, header::LAST_MODIFIED);
        let marker = support::http::field(
            headers,
            header::HeaderName::from_static(if matches!(request.kind, StaticAppKind::Framing) {
                "x-custom-marker"
            } else {
                "x-static-cache"
            }),
        );
        let location = support::http::field(headers, header::LOCATION);
        let vary = support::http::field(headers, header::VARY);
        let client_redirect = support::http::field(headers, REDIRECT_HEADER);
        let unknown_content = support::http::field(
            headers,
            header::HeaderName::from_static("content-x-unknown"),
        );
        let fields = support::http::fields(headers);
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        observed.push(StaticObservation {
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
            unknown_content,
            location,
            vary,
            client_redirect,
            fields,
            stored: stored.clone(),
            published: std::fs::read_to_string(&file).ok(),
            rendered_on_request,
            disk_exists: file.exists(),
        });
    }
    observed
}

/// The values of the field `Islands-Router` with which the answers of sites
/// prepared as `request` says are not those without the field. For each
/// value, through the first registration unless said otherwise, one site gets
/// `request` with the value and then without the field; another gets
/// `request` without the field, with the value and without the field again;
/// a third gets `request` without the field through the second registration,
/// then with the value and without the field.
async fn values_of_islands_router_that_change_the_answer(
    request: StaticRequest,
) -> Vec<&'static str> {
    let values = [None, Some("true"), Some("1")];
    let step = |islands_router, through| SiteRequest {
        islands_router,
        through,
    };
    let mut observed = Vec::new();
    for value in values {
        let mut sites = Vec::new();
        for order in [
            &[
                step(value, Registration::First),
                step(None, Registration::First),
            ][..],
            &[
                step(None, Registration::First),
                step(value, Registration::First),
                step(None, Registration::First),
            ],
            &[
                step(None, Registration::Second),
                step(value, Registration::First),
                step(None, Registration::First),
            ],
        ] {
            sites.push(answers(static_requests(&request, order).await));
        }
        observed.push(sites);
    }
    let (without, with) = observed
        .split_first()
        .expect("a request is made without the field");
    values[1..]
        .iter()
        .zip(with)
        .filter(|(_, with)| *with != without)
        .filter_map(|(value, _)| *value)
        .collect()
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

/// The body of the response is every byte of the file of the page before
/// the request.
fn send_the_bytes_of_the_stored_file(
    observation: &StaticObservation,
) -> lets_expect::AssertionResult {
    match &observation.stored {
        Some(stored) if *stored == observation.body => Ok(()),
        stored => Err(lets_expect::AssertionError {
            message: vec![format!(
                "Expected the bytes of the stored file {stored:?}; received {:?}",
                observation.body
            )],
        }),
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || generation_observation(kind))) as the_static_generation {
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
    let root = crate::tests::support::root::TempRoot::new("static_status_codes");
    let (_routes, generator) = crate::generate_route_list_with_ssg(StaticStatusCodeApp);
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
    expect(support::runtime::run(statuses_kept_out_of_the_site_root)) as the_statuses_whose_static_render_stays_out_of_the_site_root {
        to are_exactly_the_client_and_server_errors { equal((400..=599).collect::<Vec<u16>>()) }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(request))) as the_static_http_response {
        let request = StaticRequest::default();
        to serves_the_pregenerated_page { have(status) equal(StatusCode::OK), have(body) contains_html("Static Home"), have(rendered_on_request) equal(0_usize) }
        when the_method_is_head {
            let request = StaticRequest { method: ntex::http::Method::HEAD, ..Default::default() };
            to preserves_the_representation_metadata { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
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
            to keeps_the_media_type_of_its_name { have(content_type) equal(Some("text/html".to_owned())) }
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
        // The paired page is the one with a stored status and field other than
        // the defaults: a page with the defaults takes the same branch and
        // tells less apart. These leaves hold the answer itself for a stored
        // page; the spec after this one crosses the field with the other
        // states of the page.
        when the_request_has_the_islands_router_field {
            let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", islands_router: Some("true"), ..Default::default() };
            to serves_the_stored_page_with_its_status_and_fields_and_starts_no_render {
                send_the_bytes_of_the_stored_file,
                have(status) equal(StatusCode::CREATED),
                have(marker) equal(Some("preserved".to_owned())),
                have(content_type) equal(Some("text/html; charset=utf-8".to_owned())),
                have(vary) be_none,
                have(rendered_on_request) equal(0_usize)
            }
            when the_artifact_is_legacy_html {
                let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", artifact: ArtifactState::Legacy, islands_router: Some("true"), ..Default::default() };
                to serves_the_bytes_of_the_file_and_starts_no_render {
                    have(status) equal(StatusCode::OK),
                    have(marker) be_none,
                    have(content_type) equal(Some("text/html".to_owned())),
                    have(body) equal("external-legacy-html".to_owned()),
                    have(vary) be_none,
                    have(rendered_on_request) equal(0_usize)
                }
            }
            when the_value_is_not_the_one_that_the_client_sends {
                let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", islands_router: Some("1"), ..Default::default() };
                to serves_the_stored_page_with_its_status_and_fields_and_starts_no_render {
                    send_the_bytes_of_the_stored_file,
                    have(status) equal(StatusCode::CREATED),
                    have(marker) equal(Some("preserved".to_owned())),
                    have(content_type) equal(Some("text/html; charset=utf-8".to_owned())),
                    have(vary) be_none,
                    have(rendered_on_request) equal(0_usize)
                }
                when the_artifact_is_legacy_html {
                    let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", artifact: ArtifactState::Legacy, islands_router: Some("1"), ..Default::default() };
                    to serves_the_bytes_of_the_file_and_starts_no_render {
                        have(status) equal(StatusCode::OK),
                        have(marker) be_none,
                        have(content_type) equal(Some("text/html".to_owned())),
                        have(body) equal("external-legacy-html".to_owned()),
                        have(vary) be_none,
                        have(rendered_on_request) equal(0_usize)
                    }
                }
            }
        }
    }
}

// The state of the page, the value of the field `Islands-Router` and what the
// site answered before the request (nothing; a request without the field to
// the same handler; a request without the field to another registration of
// the same routes) share the body of the handler and the stored page, so
// they are crossed in full: each state of the page that a spec over
// `static_request` names, with each value, after each of those answers. The
// method, the validators and the range are read by the file response, which
// has a spec of its own. What the route answers in each state is held by the
// leaves of that state without the field.
lets_expect::lets_expect! {
    expect(support::runtime::run(move || values_of_islands_router_that_change_the_answer(request))) as the_values_of_islands_router_that_change_the_answer_of_a_static_route {
        let request = StaticRequest::default();
        to are_none { equal(Vec::<&'static str>::new()) }
        when the_page_has_a_stored_status_and_field {
            let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_has_a_stored_media_type {
            let request = StaticRequest { kind: StaticAppKind::Framing, uri: "/framing", ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_is_a_stored_redirect {
            let request = StaticRequest { kind: StaticAppKind::Redirect, uri: "/go", ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_is_legacy_html {
            let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", artifact: ArtifactState::Legacy, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_is_not_stored {
            let request = StaticRequest { pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_is_not_stored_and_its_render_sets_a_status_and_a_field {
            let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_page_is_not_stored_and_its_render_redirects {
            let request = StaticRequest { kind: StaticAppKind::Redirect, uri: "/go", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_body_no_longer_matches_its_metadata {
            let request = StaticRequest { artifact: ArtifactState::ChangedBody, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_published_page_disappears_before_it_is_read {
            let request = StaticRequest { pregenerate: false, artifact: ArtifactState::RemovedBeforeReopen, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_render_has_a_client_error {
            let request = StaticRequest { kind: StaticAppKind::Status, uri: "/gone", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_render_has_a_server_error {
            let request = StaticRequest { kind: StaticAppKind::Status, uri: "/server-error", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_path_is_a_traversal {
            let request = StaticRequest { kind: StaticAppKind::Splat, uri: "/files/../secret", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
        when the_path_names_a_dotfile {
            let request = StaticRequest { kind: StaticAppKind::Splat, uri: "/files/.env", pregenerate: false, ..Default::default() };
            to are_none { equal(Vec::<&'static str>::new()) }
        }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(request))) as the_captured_static_status {
        let constraint = Constraint::None;
        let pregenerate = true;
        let request = StaticRequest { kind: StaticAppKind::Headers, uri: "/headers", pregenerate, constraint, ..Default::default() };
        to replays_status_and_headers { have(status) equal(StatusCode::CREATED), have(marker) equal(Some("preserved".to_owned())), have(body) contains_html("Static Headers") }
        to does_not_rerender_a_paired_hit { have(rendered_on_request) equal(0_usize) }
        to uses_the_file_framing { have(content_length) not_equal(Some("5".to_owned())) }
        to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        when generation_is_on_demand {
            let pregenerate = false;
            to preserves_status_on_the_first_request { have(status) equal(StatusCode::CREATED), have(marker) equal(Some("preserved".to_owned())), have(disk_exists) be_true }
            to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        }
        when a_current_validator_is_sent {
            let constraint = Constraint::MatchCurrent;
            to reports_not_modified { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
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
        when the_range_is_not_utf_8 {
            let constraint = Constraint::MalformedRange;
            to ignores_range_for_a_non_200_representation { have(status) equal(StatusCode::CREATED), have(body) contains_html("Static Headers"), have(content_range) be_none }
        }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(request))) as the_static_redirect {
        let constraint = Constraint::None;
        let pregenerate = true;
        let accept = None;
        let request = StaticRequest { kind: StaticAppKind::Redirect, uri: "/go", pregenerate, constraint, accept, ..Default::default() };
        to preserves_the_redirect { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
        to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        when generation_is_on_demand {
            let pregenerate = false;
            to redirects_on_the_first_request { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
            to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        }
        when a_current_validator_is_sent {
            let constraint = Constraint::MatchCurrent;
            to keeps_redirecting { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())) }
        }
        when a_range_is_sent {
            let constraint = Constraint::Range("bytes=0-3");
            to does_not_emit_range_artifacts { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())), have(content_range) be_none, have(body) equal(String::new()) }
        }
        // The render reads its own request, whose `Accept` names HTML; the
        // request that reads the page names anything.
        when the_reader_accepts_anything {
            let accept = Some("*/*");
            to redirects_without_a_client_redirect_or_a_vary { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())), have(client_redirect) be_none, have(vary) be_none }
            when generation_is_on_demand {
                let pregenerate = false;
                to redirects_without_a_client_redirect_or_a_vary { have(status) equal(StatusCode::FOUND), have(location) equal(Some("/elsewhere".to_owned())), have(client_redirect) be_none, have(vary) be_none }
            }
        }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(request))) as the_static_error_response {
        let uri = "/gone";
        let request = StaticRequest { kind: StaticAppKind::Status, uri, pregenerate: false, ..Default::default() };
        to preserves_the_client_error_without_caching { have(answered()) equal(Answered::without_fields(404)), have(body.clone()) contains_html("Gone Body"), have(disk_exists) be_false }
        to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        when the_render_has_a_server_error {
            let uri = "/server-error";
            to preserves_the_server_error_without_caching { have(status) equal(StatusCode::INTERNAL_SERVER_ERROR), have(disk_exists) be_false }
            to is_html_in_utf8 { have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
        }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(StaticRequest { kind: StaticAppKind::Framing, uri: "/framing", ..Default::default() }))) as the_static_file_framing {
        to preserves_the_application_marker { have(marker) equal(Some("keep-me".to_owned())), have(body) contains_html("Static Framing") }
        to preserves_the_selected_media_type { have(content_type) equal(Some("application/xhtml+xml; charset=utf-8".to_owned())) }
        to uses_the_file_length { have(content_length) not_equal(Some("5".to_owned())) }
        to does_not_use_a_fake_encoding { have(encoding) be_none }
        to does_not_use_a_fake_transfer_encoding { have(transfer) be_none }
        to does_not_use_a_fake_content_range { have(content_range) be_none }
        to advertises_actual_range_support { have(ranges) equal(Some("bytes".to_owned())) }
        to does_not_use_a_fake_validator { have(etag.clone()) be_some, have(etag) not_equal(Some("\"bogus-etag\"".to_owned())) }
        to uses_the_file_modification_time { have(modified.clone()) be_some, have(modified) not_equal(Some("Thu, 01 Jan 1970 00:00:00 GMT".to_owned())) }
        to does_not_use_an_unknown_content_field { have(unknown_content) be_none }
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_request(request))) as the_static_path_rejection {
        let uri = "/files/../secret";
        let request = StaticRequest { kind: StaticAppKind::Splat, uri, pregenerate: false, ..Default::default() };
        to rejects_traversal { have(answered()) equal(Answered::refusal(404)), have(disk_exists) be_false }
        when the_path_contains_a_dotfile {
            let uri = "/files/.env";
            to rejects_the_dotfile { have(answered()) equal(Answered::refusal(404)), have(disk_exists) be_false }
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
    let root = crate::tests::support::root::TempRoot::new("controlled_regeneration");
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
    let routes = crate::generate_route_list(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let barrier = crate::checkpoint::arm_async(
        crate::checkpoint::AsyncStep::CacheMissed,
        crate::checkpoint::Key::path(&root),
        crate::checkpoint::AsyncAction::Meet(2),
    );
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
        let barrier = crate::checkpoint::arm_async(
            crate::checkpoint::AsyncStep::CacheMissed,
            crate::checkpoint::Key::path(&root),
            crate::checkpoint::AsyncAction::Meet(2),
        );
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
    expect(support::runtime::run(move || concurrent_regeneration(delete_after_first))) as the_controlled_static_regeneration {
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
    let root = crate::tests::support::root::TempRoot::new("repeated_static_hits");
    let count = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, Ordering::Relaxed);
            StaticHeaderApp()
        }
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    generator
        .try_generate(&static_options(&root))
        .await
        .expect("static generation");
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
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
        .map(|response| support::http::field(response.headers(), "x-static-cache"))
        .collect();
    RepeatedStaticObservation {
        statuses,
        headers,
        renders: count.load(Ordering::Relaxed) - before,
    }
}
lets_expect::lets_expect! {
    expect(support::runtime::run(repeated_static_hits)) as repeated_static_hits {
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
    let root = crate::tests::support::root::TempRoot::new("regeneration_eof");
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
    let routes = crate::generate_route_list(app_fn.clone());
    let runtime = routes[0].runtime.clone();
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let response =
        test::call_service(&app, test::TestRequest::with_uri("/terminal").to_request()).await;
    assert_eq!(response.status(), StatusCode::OK);
    stop.send(()).unwrap();
    support::runtime::within(
        "the cleanup sequence of the regeneration",
        futures::future::poll_fn(|cx| {
            if events.lock().unwrap().len() == 2 {
                std::task::Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        }),
    )
    .await;
    drop(runtime);
    events.lock().unwrap().clone()
}
fn terminated_regeneration(panic_on_stop: bool) -> Vec<String> {
    let unwound = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = events.clone();
    let unwinding = unwound.clone();
    crate::tests::support::runtime::run_expecting_panics(usize::from(panic_on_stop), move || {
        terminated_regeneration_inner(panic_on_stop, unwinding, observed)
    });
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
/// What the answer to `method` at the path of a static route listed for
/// `POST`, and for `GET` when `allow_get` holds, shows of who answered, and
/// whether its body is empty.
async fn static_method_response(
    configuration: bool,
    allow_get: bool,
    method: ntex::http::Method,
) -> (Answered, bool) {
    use crate::{LeptosRoutes, NtexRouteListing};
    let root = crate::tests::support::root::TempRoot::new("static_method_contract");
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
    let app = NtexApp::new().with_config(
        ntex::web::WebAppConfig::new().set_value(
            LeptosOptions::builder()
                .output_name("static_method_contract")
                .site_root(root.to_string_lossy().into_owned())
                .build(),
        ),
    );
    let app = if configuration {
        app.configure(|cfg| {
            cfg.leptos_routes(routes.clone(), || "rendered");
        })
    } else {
        app.leptos_routes(routes, || "rendered")
    };
    let app = test::init_service(app).await;
    let response = test::call_service(
        &app,
        test::TestRequest::with_uri("/method")
            .method(method)
            .to_request(),
    )
    .await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    (answered, test::read_body(response).await.is_empty())
}
lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_method_response(configuration, allow_get, method))) as the_static_method_dispatch {
        let configuration = false;
        let allow_get = false;
        let method = ntex::http::Method::POST;
        when registered_on_the_app {
            when only_post_is_listed {
                to accepts_the_listed_post { equal((Answered::without_fields(200), false)) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal((Answered::without_fields(404), true)) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal((Answered::without_fields(404), true)) } }
            }
            when get_is_also_listed {
                let allow_get = true;
                to accepts_the_listed_post { equal((Answered::without_fields(200), false)) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal((Answered::without_fields(200), false)) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal((Answered::without_fields(200), false)) } }
            }
        }
        when registered_on_service_configuration {
            let configuration = true;
            when only_post_is_listed {
                to accepts_the_listed_post { equal((Answered::without_fields(200), false)) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal((Answered::without_fields(404), true)) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal((Answered::without_fields(404), true)) } }
            }
            when get_is_also_listed {
                let allow_get = true;
                to accepts_the_listed_post { equal((Answered::without_fields(200), false)) }
                when the_request_is_get { let method = ntex::http::Method::GET; to obeys_the_method_listing { equal((Answered::without_fields(200), false)) } }
                when the_request_is_head { let method = ntex::http::Method::HEAD; to obeys_the_method_listing { equal((Answered::without_fields(200), false)) } }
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

/// The values of the contexts that a step of a regeneration reads.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RegenerationContext {
    /// The [`InheritedRegenerationContext`] of the caller.
    inherited: Option<u8>,
    /// The [`AdditionalRegenerationContext`] of the context callback.
    additional: Option<u8>,
    /// The [`RenderRegenerationContext`] of the render.
    render: Option<u8>,
}
fn regeneration_context() -> RegenerationContext {
    RegenerationContext {
        inherited: use_context::<InheritedRegenerationContext>().map(|value| value.0),
        additional: use_context::<AdditionalRegenerationContext>().map(|value| value.0),
        render: use_context::<RenderRegenerationContext>().map(|value| value.0),
    }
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
        let root = crate::tests::support::root::TempRoot::new("regeneration_scope");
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
        let (routes, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            app_fn.clone(),
            None,
            additional,
        );
        if startup {
            generator
                .try_generate(&options)
                .await
                .expect("static generation");
        } else {
            drop(generator);
            let app = test::init_service(
                NtexApp::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(options))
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
        support::runtime::within("the subscription reaches its first Pending", first_pending)
            .await
            .expect("subscription reaches initial Pending");
        commands.send(RegenerationCommand::Trigger).await.unwrap();
        support::runtime::within("the subscription is polled after its trigger", next_pending)
            .await
            .expect("regeneration completes before next Pending");
        commands.send(RegenerationCommand::Finish).await.unwrap();
        support::runtime::within("the cleanup of the owner of the subscription", cleanup_done)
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
    let panics = usize::from(end == RegenerationEnd::Panic);
    crate::tests::support::runtime::run_expecting_panics(panics, move || async move {
        regeneration_scope_inner(startup, end, panic_witness, observed, kept).await;
    });
    assert_eq!(
        unwound.load(std::sync::atomic::Ordering::SeqCst),
        end == RegenerationEnd::Panic,
        "the subscription must actually unwind only for the panic scenario"
    );
    drop(keep_sender);
    events.lock().unwrap().clone()
}
fn preserves_regeneration_scope(
    actual: &Vec<RegenerationScopeEvent>,
) -> lets_expect::AssertionResult {
    // Each SSR render gets a new root Owner: unrelated caller context must not
    // cross that boundary, while additional and render context must survive.
    let context = RegenerationContext {
        inherited: None,
        additional: Some(31),
        render: Some(79),
    };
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
    answered: Answered,
    body: SplatBody,
    rendered: usize,
    published: bool,
}

/// Requests `uri` from the wildcard static route of [`StaticSplatApp`] and
/// reports its answer and whether the page was published as `file` under
/// the site root.
async fn static_name_request(uri: &'static str, file: &'static str) -> StaticNameObservation {
    let root = crate::tests::support::root::TempRoot::new("static_name");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticSplatApp()
        }
    };
    let (routes, _generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let response = test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let body = SplatBody::of(&test::read_body(response).await);
    StaticNameObservation {
        answered,
        body,
        rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
        published: root.join(file).exists(),
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || static_name_request(uri, file))) as the_static_page_name {
        let uri = "/files/plain";
        let file = "files/plain.html";
        to publishes_the_page { have(answered) equal(Answered::without_fields(200)), have(body) equal(SplatBody::ThePage("/files/plain".to_owned())), have(published) be_true }
        // Only below a path that is kept: a refused path is refused before
        // its query could mean anything.
        when the_request_has_a_query {
            let uri = "/files/plain?v=2";
            to publishes_the_page_of_its_path { have(answered) equal(Answered::without_fields(200)), have(body) equal(SplatBody::ThePage("/files/plain".to_owned())), have(published) be_true }
            when the_query_holds_what_a_path_is_refused_for {
                let uri = "/files/plain?next=/files/../.env";
                to publishes_the_page_of_its_path { have(answered) equal(Answered::without_fields(200)), have(body) equal(SplatBody::ThePage("/files/plain".to_owned())), have(published) be_true }
            }
        }
        when the_well_known_directory_is_below_the_first_segment {
            let uri = "/files/.well-known/x";
            let file = "files/.well-known/x.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_c0_control_character {
            let uri = "/files/a%1Bb";
            let file = "files/a\u{1b}b.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_the_delete_character {
            let uri = "/files/a%7Fb";
            let file = "files/a\u{7f}b.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_c1_control_character {
            let uri = "/files/a%C2%85b";
            let file = "files/a\u{85}b.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_last_segment_is_index {
            let uri = "/files/index";
            let file = "files/index.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
            when it_differs_in_case {
                let uri = "/files/Index";
                let file = "files/Index.html";
                to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
            }
            when a_code_point_that_hfs_plus_ignores_is_inside_it {
                let uri = "/files/ind%E2%80%8Cex";
                let file = "files/ind\u{200C}ex.html";
                to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
            }
        }
        when a_directory_segment_ends_with_html {
            let uri = "/files/guide.html/x";
            let file = "files/guide.html/x.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
            when the_suffix_differs_in_case {
                let uri = "/files/guide.HTML/x";
                let file = "files/guide.HTML/x.html";
                to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
            }
        }
        when the_name_begins_with_a_dot_after_a_code_point_that_hfs_plus_ignores {
            let uri = "/files/%E2%80%8C.x";
            let file = "files/\u{200C}.x.html";
            to refuses_the_path_without_rendering { have(answered) equal(Answered::refusal(404)), have(rendered) equal(0_usize), have(published) be_false }
        }
        when the_name_holds_a_code_point_that_hfs_plus_ignores {
            let uri = "/files/a%E2%80%8Cb";
            let file = "files/a\u{200C}b.html";
            to publishes_the_page { have(answered) equal(Answered::without_fields(200)), have(body) equal(SplatBody::ThePage("/files/a%E2%80%8Cb".to_owned())), have(published) be_true }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CollidingDirectoryObservation {
    /// What the responses to the two requests show of who answered, and
    /// their bodies, in order.
    statuses: ((Answered, SplatBody), (Answered, SplatBody)),
    /// Whether `files/guide.html` under the site root is a file after both.
    page_is_a_file: bool,
}

/// Requests `first` and then `second` from the wildcard static route of
/// [`StaticSplatApp`] on an empty site root.
async fn colliding_directory_request(
    first: &'static str,
    second: &'static str,
) -> CollidingDirectoryObservation {
    let root = crate::tests::support::root::TempRoot::new("static_colliding_directory");
    let (routes, _generator) = crate::generate_route_list_with_ssg(StaticSplatApp);
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticSplatApp)),
    )
    .await;
    let mut statuses = Vec::new();
    for uri in [first, second] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        statuses.push((answered, SplatBody::of(&test::read_body(response).await)));
    }
    let second = statuses.pop().unwrap();
    CollidingDirectoryObservation {
        statuses: (statuses.pop().unwrap(), second),
        page_is_a_file: root.join("files/guide.html").is_file(),
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || colliding_directory_request(first, second))) as the_colliding_directory_request {
        let first = "/files/guide.html/x";
        let second = "/files/guide";
        to refuses_the_path_below_the_page_and_publishes_the_page {
            equal(CollidingDirectoryObservation {
                statuses: ((Answered::refusal(404), SplatBody::Empty), (Answered::without_fields(200), SplatBody::ThePage("/files/guide".to_owned()))),
                page_is_a_file: true,
            })
        }
        when the_page_is_requested_first {
            let first = "/files/guide";
            let second = "/files/guide.html/x";
            to publishes_the_page_and_refuses_the_path_below_it {
                equal(CollidingDirectoryObservation {
                    statuses: ((Answered::without_fields(200), SplatBody::ThePage("/files/guide".to_owned())), (Answered::refusal(404), SplatBody::Empty)),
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
    /// What `try_generate` returned.
    generated: Generated,
    published: bool,
}

/// Runs `try_generate` over [`StaticSlugApp`] with `slug` and reports what
/// it returned and whether the page was published as `file` under the site
/// root.
async fn slug_generation(slug: &'static str, file: &'static str) -> SlugGeneration {
    let root = crate::tests::support::root::TempRoot::new("static_slug_generation");
    let (_routes, generator) =
        crate::generate_route_list_with_ssg(move || view! { <StaticSlugApp slug /> });
    SlugGeneration {
        generated: Generated::of(&generator.try_generate(&static_options(&root)).await),
        published: root.join(file).exists(),
    }
}

/// What `try_generate` returns with `completed` pages when the file system
/// refuses the name of the page file of `path` as longer than it holds.
fn name_too_long(completed: usize, path: &str) -> Generated {
    Generated::failed(
        completed,
        vec![(
            path.to_owned(),
            PolicyErrorValue::Io(IoValue::os(rustix::io::Errno::NAMETOOLONG)),
        )],
    )
}

/// What `try_generate` returns with `completed` pages when it refuses the
/// path `path` as [`StaticPolicyError::InvalidPath`].
///
/// [`StaticPolicyError::InvalidPath`]: crate::StaticPolicyError::InvalidPath
fn invalid_path(completed: usize, path: &str) -> Generated {
    Generated::failed(
        completed,
        vec![(path.to_owned(), PolicyErrorValue::InvalidPath)],
    )
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || slug_generation(slug, file))) as the_generated_static_page_name {
        let slug = "plain";
        let file = "docs/plain.html";
        to publishes_the_page { have(generated) equal(Generated::reported(1)), have(published) be_true }
        when the_well_known_directory_is_below_the_first_segment {
            let slug = ".well-known/x";
            let file = "docs/.well-known/x.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/.well-known/x")), have(published) be_false }
        }
        when the_name_holds_a_c0_control_character {
            let slug = "a\u{1b}b";
            let file = "docs/a\u{1b}b.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/a\u{1b}b")), have(published) be_false }
        }
        when the_name_holds_a_c1_control_character {
            let slug = "a\u{85}b";
            let file = "docs/a\u{85}b.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/a\u{85}b")), have(published) be_false }
        }
        when the_value_holds_an_empty_segment {
            let slug = "a//b";
            let file = "docs/a/b.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/a//b")), have(published) be_false }
        }
        when the_value_is_index {
            let slug = "index";
            let file = "docs/index.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/index")), have(published) be_false }
            when it_differs_in_case {
                let slug = "INDEX";
                let file = "docs/INDEX.html";
                to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/INDEX")), have(published) be_false }
            }
        }
        when the_value_has_a_directory_segment_that_ends_with_html {
            let slug = "guide.html/x";
            let file = "docs/guide.html/x.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/guide.html/x")), have(published) be_false }
            when the_suffix_differs_in_case {
                let slug = "guide.Html/x";
                let file = "docs/guide.Html/x.html";
                to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/guide.Html/x")), have(published) be_false }
            }
            when a_code_point_that_hfs_plus_ignores_follows_it {
                let slug = "guide.html\u{FEFF}/x";
                let file = "docs/guide.html\u{FEFF}/x.html";
                to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/guide.html\u{FEFF}/x")), have(published) be_false }
            }
        }
        when the_value_begins_with_a_dot_after_a_code_point_that_hfs_plus_ignores {
            let slug = "\u{FEFF}.x";
            let file = "docs/\u{FEFF}.x.html";
            to fails_the_path_without_publishing { have(generated) equal(invalid_path(0, "/docs/\u{FEFF}.x")), have(published) be_false }
        }
        when the_value_holds_a_code_point_that_hfs_plus_ignores {
            let slug = "a\u{FEFF}b";
            let file = "docs/a\u{FEFF}b.html";
            to publishes_the_page { have(generated) equal(Generated::reported(1)), have(published) be_true }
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

/// The body of an answer of [`StaticAliasApp`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum AliasBody {
    Empty,
    /// A body that holds the marker of a page.
    Page(&'static str),
    Other(String),
}

/// The body `body` of an answer of [`StaticAliasApp`].
fn alias_page(body: &[u8]) -> AliasBody {
    let text = String::from_utf8_lossy(body);
    if text.is_empty() {
        return AliasBody::Empty;
    }
    ["HOME-PAGE", "ABOUT-PAGE", "SLUG-PAGE"]
        .into_iter()
        .find(|marker| text.contains(marker))
        .map_or_else(|| AliasBody::Other(text.into_owned()), AliasBody::Page)
}

#[derive(Debug, PartialEq, Eq)]
struct AliasObservation {
    /// What the response to the first request shows of who answered, and
    /// its body.
    first: (Answered, AliasBody),
    /// The body served for `/about` after the first request.
    about: AliasBody,
    /// The body served for `/` after the first request.
    home: AliasBody,
}

/// Requests `first` from [`StaticAliasApp`] on an empty site root, then
/// `/about` and `/`.
async fn alias_request(first: &'static str) -> AliasObservation {
    let root = crate::tests::support::root::TempRoot::new("static_alias");
    let (routes, _generator) = crate::generate_route_list_with_ssg(StaticAliasApp);
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticAliasApp)),
    )
    .await;
    let mut pages = Vec::new();
    for uri in [first, "/about", "/"] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        pages.push((answered, alias_page(&test::read_body(response).await)));
    }
    AliasObservation {
        about: pages[1].1.clone(),
        home: pages[2].1.clone(),
        first: pages.swap_remove(0),
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || alias_request(first))) as the_static_alias_request {
        let first = "/about";
        to serves_each_page_under_its_own_path {
            equal(AliasObservation {
                first: (Answered::without_fields(200), AliasBody::Page("ABOUT-PAGE")),
                about: AliasBody::Page("ABOUT-PAGE"),
                home: AliasBody::Page("HOME-PAGE"),
            })
        }
        when the_first_request_names_the_index_file_of_the_root {
            let first = "/index";
            to is_refused_and_keeps_each_page {
                equal(AliasObservation {
                    first: (Answered::refusal(404), AliasBody::Empty),
                    about: AliasBody::Page("ABOUT-PAGE"),
                    home: AliasBody::Page("HOME-PAGE"),
                })
            }
            when it_differs_in_case {
                let first = "/Index";
                to is_refused_and_keeps_each_page {
                    equal(AliasObservation {
                        first: (Answered::refusal(404), AliasBody::Empty),
                        about: AliasBody::Page("ABOUT-PAGE"),
                        home: AliasBody::Page("HOME-PAGE"),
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
    /// When the page is published first: the status and the body of the
    /// response to the request that published it and the pages under the
    /// site root after it.
    published: Option<(StatusCode, AliasBody, Vec<String>)>,
    /// What the response to the request for the spelling shows of who
    /// answered, and its body.
    response: (Answered, AliasBody),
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
    let root = crate::tests::support::root::TempRoot::new("static_spelling");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticAliasApp()
        }
    };
    let (routes, _generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let published = match publication {
        Publication::Absent => None,
        Publication::Published => {
            let response =
                test::call_service(&app, test::TestRequest::with_uri(page).to_request()).await;
            let status = response.status();
            let body = alias_page(&test::read_body(response).await);
            Some((status, body, pages_under(&root)))
        }
    };
    let before = count.load(std::sync::atomic::Ordering::Relaxed);
    let response =
        test::call_service(&app, test::TestRequest::with_uri(spelling).to_request()).await;
    let answered = Answered::of_fields(response.status().as_u16(), response.headers());
    let body = alias_page(&test::read_body(response).await);
    SpellingObservation {
        published,
        response: (answered, body),
        rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
        pages: pages_under(&root),
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || spelling_request(page, spelling, publication))) as the_static_page_requested_by_a_spelling {
        let page = "/about";
        let spelling = "/about";
        let publication = Publication::Absent;
        to renders_and_publishes_the_page {
            equal(SpellingObservation {
                published: None,
                response: (Answered::without_fields(200), AliasBody::Page("ABOUT-PAGE")),
                rendered: 1,
                pages: vec!["about.html".to_owned()],
            })
        }
        when the_page_is_published {
            let publication = Publication::Published;
            to serves_the_published_page_without_rendering {
                equal(SpellingObservation {
                    published: Some((StatusCode::OK, AliasBody::Page("ABOUT-PAGE"), vec!["about.html".to_owned()])),
                    response: (Answered::without_fields(200), AliasBody::Page("ABOUT-PAGE")),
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
                    response: (Answered::refusal(404), AliasBody::Empty),
                    rendered: 0,
                    pages: Vec::new(),
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to is_refused_without_serving_the_published_page {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, AliasBody::Page("ABOUT-PAGE"), vec!["about.html".to_owned()])),
                        response: (Answered::refusal(404), AliasBody::Empty),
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
                    response: (Answered::without_fields(200), AliasBody::Page("SLUG-PAGE")),
                    rendered: 1,
                    pages: vec!["caf\u{e9}.html".to_owned()],
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to serves_the_published_page_without_rendering {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, AliasBody::Page("SLUG-PAGE"), vec!["caf\u{e9}.html".to_owned()])),
                        response: (Answered::without_fields(200), AliasBody::Page("SLUG-PAGE")),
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
                        response: (Answered::refusal(404), AliasBody::Empty),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, AliasBody::Page("SLUG-PAGE"), vec!["caf\u{e9}.html".to_owned()])),
                            response: (Answered::refusal(404), AliasBody::Empty),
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
                        response: (Answered::refusal(404), AliasBody::Empty),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, AliasBody::Page("SLUG-PAGE"), vec!["caf\u{e9}.html".to_owned()])),
                            response: (Answered::refusal(404), AliasBody::Empty),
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
                    response: (Answered::without_fields(200), AliasBody::Page("SLUG-PAGE")),
                    rendered: 1,
                    pages: vec!["50%.html".to_owned()],
                })
            }
            when the_page_is_published {
                let publication = Publication::Published;
                to serves_the_published_page_without_rendering {
                    equal(SpellingObservation {
                        published: Some((StatusCode::OK, AliasBody::Page("SLUG-PAGE"), vec!["50%.html".to_owned()])),
                        response: (Answered::without_fields(200), AliasBody::Page("SLUG-PAGE")),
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
                        response: (Answered::refusal(404), AliasBody::Empty),
                        rendered: 0,
                        pages: Vec::new(),
                    })
                }
                when the_page_is_published {
                    let publication = Publication::Published;
                    to is_refused_without_serving_the_published_page {
                        equal(SpellingObservation {
                            published: Some((StatusCode::OK, AliasBody::Page("SLUG-PAGE"), vec!["50%.html".to_owned()])),
                            response: (Answered::refusal(404), AliasBody::Empty),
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
    /// What the response to the first request shows of who answered, the
    /// value its page shows, and how many times the app rendered for it.
    first: (Answered, Option<String>, usize),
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
    let root = crate::tests::support::root::TempRoot::new("static_empty_segment");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app_fn = {
        let count = count.clone();
        move || {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StaticRestApp()
        }
    };
    let (routes, _generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let mut pages = Vec::new();
    for uri in [first, canonical] {
        let before = count.load(std::sync::atomic::Ordering::Relaxed);
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let answered = Answered::of_fields(response.status().as_u16(), response.headers());
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        let rendered = count.load(std::sync::atomic::Ordering::Relaxed) - before;
        pages.push((answered, shown_rest(&body), rendered));
    }
    let canonical = pages.pop().and_then(|(_, shown, _)| shown);
    EmptySegmentObservation {
        first: pages.pop().unwrap(),
        canonical,
    }
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || empty_segment_request(first, canonical))) as the_static_request_with_empty_segments {
        let first = "/files/a/x";
        let canonical = "/files/a/x";
        to serves_the_page_of_its_path {
            equal(EmptySegmentObservation {
                first: (Answered::without_fields(200), Some("a/x".to_owned()), 1),
                canonical: Some("a/x".to_owned()),
            })
        }
        when the_first_request_has_an_empty_segment_after_the_route_prefix {
            let first = "/files//a/x";
            to is_refused_without_rendering_and_keeps_the_page_of_the_path_without_it {
                equal(EmptySegmentObservation {
                    first: (Answered::refusal(404), None, 0),
                    canonical: Some("a/x".to_owned()),
                })
            }
        }
        when the_first_request_has_an_empty_interior_segment {
            let first = "/files/a//x";
            to is_refused_without_rendering_and_keeps_the_page_of_the_path_without_it {
                equal(EmptySegmentObservation {
                    first: (Answered::refusal(404), None, 0),
                    canonical: Some("a/x".to_owned()),
                })
            }
        }
    }
}

/// The status of the response to `first` and the value that its page shows,
/// then the same of the response to `second`, where [`StaticRestApp`] has an
/// empty site root in a directory that matches names as `rule` says.
async fn spelling_alias_request(
    rule: crate::tests::support::root::NameRule,
    first: &'static str,
    second: &'static str,
) -> [(StatusCode, Option<String>); 2] {
    let root = crate::tests::support::root::TempRoot::with_name_rule("static_spelling_alias", rule);
    let (routes, _generator) = crate::generate_route_list_with_ssg(StaticRestApp);
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), StaticRestApp)),
    )
    .await;
    let mut served = Vec::new();
    for uri in [first, second] {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        let status = response.status();
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        served.push((status, shown_rest(&body)));
    }
    served.try_into().unwrap()
}

lets_expect::lets_expect! {
    expect(support::runtime::run(move || spelling_alias_request(rule, first, second))) as the_static_spelling_alias_request {
        let rule = crate::tests::support::root::NameRule::Exact;
        let first = "/files/About";
        let second = "/files/about";
        to serves_each_spelling_its_own_page {
            equal([
                (StatusCode::OK, Some("About".to_owned())),
                (StatusCode::OK, Some("about".to_owned())),
            ])
        }
        when the_spellings_differ_in_unicode_normalization {
            let first = "/files/cafe%CC%81";
            let second = "/files/caf%C3%A9";
            to serves_each_spelling_its_own_page {
                equal([
                    (StatusCode::OK, Some("cafe\u{301}".to_owned())),
                    (StatusCode::OK, Some("caf\u{e9}".to_owned())),
                ])
            }
        }
    }
}

/// The leaves that need a directory with
/// [`crate::tests::support::root::NameRule::Folding`]. They compile with
/// `--cfg leptos_ntex_case_folding_directory` and take their directories in
/// the directory that
/// [`crate::tests::support::root::CASE_FOLDING_DIRECTORY_VARIABLE`] names.
#[cfg(all(test, unix, leptos_ntex_case_folding_directory))]
mod in_a_directory_that_folds_case {
    use super::*;

    lets_expect::lets_expect! {
        expect(support::runtime::run(move || spelling_alias_request(rule, first, second))) as the_static_spelling_alias_request {
            let rule = crate::tests::support::root::NameRule::Folding;
            let first = "/files/About";
            let second = "/files/about";
            to serves_the_page_of_the_first_spelling {
                equal([
                    (StatusCode::OK, Some("About".to_owned())),
                    (StatusCode::OK, Some("About".to_owned())),
                ])
            }
            when the_spellings_differ_in_unicode_normalization {
                let first = "/files/cafe%CC%81";
                let second = "/files/caf%C3%A9";
                to serves_the_page_of_the_first_spelling {
                    equal([
                        (StatusCode::OK, Some("cafe\u{301}".to_owned())),
                        (StatusCode::OK, Some("cafe\u{301}".to_owned())),
                    ])
                }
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

/// What `run` gives, as `Debug` text, or `escaped <payload>` when a panic
/// leaves it; `Err` with why the child did not exit with status 0 and one
/// of them.
///
/// A panic in `run` prints a panic message, which would make the report of
/// a failed leaf read as a crash rather than as a failed expectation, so
/// `run` takes a child process of the leaf, which observes the outcome.
fn observed_in_a_child<T: std::fmt::Debug>(run: impl FnOnce() -> T) -> Result<String, String> {
    use support::process;
    process::play(|_| {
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
        process::observed(format_args!("{outcome}"));
    });
    process::answered(&process::this_test(), "a run observed in a child")
        .map(|report| report.observation)
}

/// What a child observes about a run that gives `value`.
fn outcome(value: impl std::fmt::Debug) -> Result<String, String> {
    Ok(format!("{value:?}"))
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "a child prints the fields as the `Debug` text of its outcome"
)]
struct LongRouteRequest {
    answered: Answered,
    rendered: usize,
    /// The pages under `files/` of the site root after the request.
    published: Vec<String>,
}

/// Requests `uri` from the wildcard static route of [`StaticSplatApp`] on an
/// empty site root, in a child process ([`observed_in_a_child`]).
fn long_route_request(uri: String) -> Result<String, String> {
    observed_in_a_child(move || {
        support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("static_long_route");
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let app_fn = {
                let count = count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    StaticSplatApp()
                }
            };
            let (routes, _generator) = crate::generate_route_list_with_ssg(app_fn.clone());
            let app = test::init_service(
                NtexApp::new()
                    .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
                    .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
            )
            .await;
            let before = count.load(std::sync::atomic::Ordering::Relaxed);
            let response =
                test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
            LongRouteRequest {
                answered: Answered::of_fields(response.status().as_u16(), response.headers()),
                rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
                published: pages_under(&root.join("files")),
            }
        })
    })
}

// `Url::parse_target` of ntex accepts at most 65535 bytes. A name this long
// cannot be stored, so the page is not rendered. The route that
// `RoutePath::canonical` writes for a path that spells it in another way is
// up to three times as long as the path. A route longer than 65535 bytes thus
// differs from the request path it comes from, and that request is refused as
// the comment above the spelling check of `handle_static_route` says.
lets_expect::lets_expect! {
    expect(long_route_request(uri)) as the_static_request_for_a_long_route {
        // The route is the path: 7 + 65528 = 65535 bytes.
        let uri = format!("/files/{}", "x".repeat(65_528));

        to is_refused_without_rendering {
            equal(outcome(LongRouteRequest {
                answered: Answered::refusal(404),
                rendered: 0,
                published: Vec::new(),
            }))
        }

        when the_path_spells_otherwise_a_route_longer_than_the_uri_parser_accepts {
            // Each name is stored, and the route writes each `%` as `%25`:
            // 7 + 324 × (3 × 67 + 1) + 3 × 27 = 65536 bytes.
            let uri = format!("/files/{}{}", format!("{}/", "%".repeat(67)).repeat(324), "%".repeat(27));
            to is_refused_without_rendering {
                equal(outcome(LongRouteRequest {
                    answered: Answered::refusal(404),
                    rendered: 0,
                    published: Vec::new(),
                }))
            }

            when it_grows_by_text_outside_ascii {
                // Each name is stored, and the route writes each `é` as
                // `%C3%A9`: 7 + 329 × (6 × 33 + 1) + 6 × 9 + 4 = 65536 bytes.
                let uri = format!("/files/{}{}xxxx", format!("{}/", "é".repeat(33)).repeat(329), "é".repeat(9));
                to is_refused_without_rendering {
                    equal(outcome(LongRouteRequest {
                        answered: Answered::refusal(404),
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
    /// What `try_generate` returned.
    generated: Generated,
    /// How many times the app rendered during `try_generate`.
    rendered: usize,
    /// The pages under `docs/` of the site root after generation.
    published: Vec<String>,
}

/// Runs `try_generate` over [`StaticSlugsApp`] with the values `plain` and
/// `slug`, in a child process ([`observed_in_a_child`]).
fn long_route_generation(slug: String) -> Result<String, String> {
    observed_in_a_child(move || {
        support::runtime::run(move || async move {
            let root = crate::tests::support::root::TempRoot::new("static_long_route_generation");
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let slugs = vec!["plain".to_owned(), slug];
            let app_fn = {
                let count = count.clone();
                move || {
                    count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    view! { <StaticSlugsApp slugs=slugs.clone() /> }
                }
            };
            let (_routes, generator) = crate::generate_route_list_with_ssg(app_fn);
            let before = count.load(std::sync::atomic::Ordering::Relaxed);
            let generated = Generated::of(&generator.try_generate(&static_options(&root)).await);
            LongRouteGeneration {
                generated,
                rendered: count.load(std::sync::atomic::Ordering::Relaxed) - before,
                published: pages_under(&root.join("docs")),
            }
        })
    })
}

lets_expect::lets_expect! {
    expect(long_route_generation(slug)) as the_generated_long_route {
        // The route is 6 + 3 + 3 × 21842 = 65535 bytes, the most that
        // `Url::parse_target` of ntex accepts.
        let slug = format!("xxx{}", "%".repeat(21_842));

        to fails_without_rendering_and_publishes_the_others {
            equal(outcome(LongRouteGeneration {
                generated: name_too_long(1, &format!("/docs/xxx{}", "%".repeat(21_842))),
                rendered: 1,
                published: vec!["plain.html".to_owned()],
            }))
        }

        when the_route_is_one_byte_longer {
            let slug = format!("xxxx{}", "%".repeat(21_842));
            to fails_without_rendering_and_publishes_the_others {
                equal(outcome(LongRouteGeneration {
                    generated: name_too_long(1, &format!("/docs/xxxx{}", "%".repeat(21_842))),
                    rendered: 1,
                    published: vec!["plain.html".to_owned()],
                }))
            }
        }

        when only_the_target_parser_refuses_the_route {
            // Each name is stored, and the route is
            // 6 + 325 × 201 + 205 = 65536 bytes.
            let slug = format!("{}{}", format!("{}/", "x".repeat(200)).repeat(325), "x".repeat(205));
            to fails_without_rendering_and_publishes_the_others {
                equal(outcome(LongRouteGeneration {
                    generated: invalid_path(
                        1,
                        &format!(
                            "/docs/{}{}",
                            format!("{}/", "x".repeat(200)).repeat(325),
                            "x".repeat(205)
                        ),
                    ),
                    rendered: 1,
                    published: vec!["plain.html".to_owned()],
                }))
            }
        }
    }
}

/// A static route `/t/:slug` whose only prerendered parameter is `slug`, and
/// whose page shows the value of the parameter as `SLUG[<value>]` and the
/// path of the request its render reads as `PATH[<path>]`.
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
                            let path = expect_context::<crate::Request>()
                                .with(|native| native.path().to_owned())
                                .unwrap_or_else(|error| format!("{error:?}"));
                            view! { <p>{format!("SLUG[{slug}]")}</p> <p>{format!("PATH[{path}]")}</p> }
                        }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// The text that a [`StaticParamApp`] page shows as `<label>[<text>]`.
fn shown(label: &str, body: &str) -> Option<String> {
    let open = format!("{label}[");
    let start = body.find(&open)? + open.len();
    let end = start + body[start..].find(']')?;
    Some(body[start..end].to_owned())
}

/// The parameter value that a [`StaticParamApp`] page shows.
fn shown_slug(body: &str) -> Option<String> {
    shown("SLUG", body)
}

#[derive(Debug, PartialEq, Eq)]
struct ParamGeneration {
    /// What `try_generate` returned: the count of completed pages, or the
    /// paths that failed.
    generated: Result<usize, Vec<String>>,
    /// The value that the page stored as `file` under the site root shows.
    stored: Option<String>,
    /// The path of its request that the render of the page stored as `file`
    /// read.
    rendered_at: Option<String>,
    /// The status of a request for `uri` after generation, the value its
    /// page shows, and how many times the app rendered for it.
    served: (StatusCode, Option<String>, usize),
}

/// Runs `try_generate` over [`StaticParamApp`] with `slug`, reads the page
/// stored as `file`, then requests `uri`.
fn param_generation(slug: &'static str, file: &'static str, uri: &'static str) -> ParamGeneration {
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("static_param_generation");
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app_fn = {
            let count = count.clone();
            move || {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                view! { <StaticParamApp slug /> }
            }
        };
        let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
        let options = static_options(&root);
        let generated = match generator.try_generate(&options).await {
            Ok(report) => Ok(report.completed),
            Err(error) => Err(error
                .failures()
                .iter()
                .map(|(path, _)| path.clone())
                .collect()),
        };
        let page = std::fs::read_to_string(root.join(file)).ok();
        let stored = page.as_deref().and_then(shown_slug);
        let rendered_at = page.as_deref().and_then(|body| shown("PATH", body));
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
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
            rendered_at,
            served: (status, shown_slug(&body), rendered),
        }
    })
}

lets_expect::lets_expect! {
    expect(param_generation(slug, file, uri)) as the_generated_parameter_value {
        let slug = "plain";
        let file = "t/plain.html";
        let uri = "/t/plain";
        to is_stored_and_served_under_its_name {
            equal(ParamGeneration {
                generated: Ok(1),
                stored: Some("plain".to_owned()),
                rendered_at: Some("/t/plain".to_owned()),
                served: (StatusCode::OK, Some("plain".to_owned()), 0),
            })
        }
        when the_value_holds_a_space {
            let slug = "hello world";
            let file = "t/hello world.html";
            let uri = "/t/hello%20world";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("hello world".to_owned()),
                    rendered_at: Some("/t/hello%20world".to_owned()),
                    served: (StatusCode::OK, Some("hello world".to_owned()), 0),
                })
            }
        }
        when the_value_holds_a_question_mark {
            let slug = "x?y";
            let file = "t/x?y.html";
            let uri = "/t/x%3Fy";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x?y".to_owned()),
                    rendered_at: Some("/t/x%3Fy".to_owned()),
                    served: (StatusCode::OK, Some("x?y".to_owned()), 0),
                })
            }
        }
        when the_value_holds_a_number_sign {
            let slug = "x#y";
            let file = "t/x#y.html";
            let uri = "/t/x%23y";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x#y".to_owned()),
                    rendered_at: Some("/t/x%23y".to_owned()),
                    served: (StatusCode::OK, Some("x#y".to_owned()), 0),
                })
            }
        }
        when the_value_holds_a_caret {
            let slug = "x^y";
            let file = "t/x^y.html";
            let uri = "/t/x%5Ey";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x^y".to_owned()),
                    rendered_at: Some("/t/x%5Ey".to_owned()),
                    served: (StatusCode::OK, Some("x^y".to_owned()), 0),
                })
            }
            when the_request_writes_the_caret_as_it_is {
                let uri = "/t/x^y";
                to is_stored_under_its_name_and_not_served {
                    equal(ParamGeneration {
                        generated: Ok(1),
                        stored: Some("x^y".to_owned()),
                        rendered_at: Some("/t/x%5Ey".to_owned()),
                        served: (StatusCode::NOT_FOUND, None, 0),
                    })
                }
            }
        }
        when the_value_begins_with_a_caret {
            let slug = "^x";
            let file = "t/^x.html";
            let uri = "/t/%5Ex";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("^x".to_owned()),
                    rendered_at: Some("/t/%5Ex".to_owned()),
                    served: (StatusCode::OK, Some("^x".to_owned()), 0),
                })
            }
            when the_request_writes_the_caret_as_it_is {
                let uri = "/t/^x";
                to is_stored_under_its_name_and_not_served {
                    equal(ParamGeneration {
                        generated: Ok(1),
                        stored: Some("^x".to_owned()),
                        rendered_at: Some("/t/%5Ex".to_owned()),
                        served: (StatusCode::NOT_FOUND, None, 0),
                    })
                }
            }
        }
        when the_value_ends_with_a_caret {
            let slug = "x^";
            let file = "t/x^.html";
            let uri = "/t/x%5E";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("x^".to_owned()),
                    rendered_at: Some("/t/x%5E".to_owned()),
                    served: (StatusCode::OK, Some("x^".to_owned()), 0),
                })
            }
            when the_request_writes_the_caret_as_it_is {
                let uri = "/t/x^";
                to is_stored_under_its_name_and_not_served {
                    equal(ParamGeneration {
                        generated: Ok(1),
                        stored: Some("x^".to_owned()),
                        rendered_at: Some("/t/x%5E".to_owned()),
                        served: (StatusCode::NOT_FOUND, None, 0),
                    })
                }
            }
        }
        when the_value_holds_text_outside_ascii {
            let slug = "été";
            let file = "t/été.html";
            let uri = "/t/%C3%A9t%C3%A9";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("été".to_owned()),
                    rendered_at: Some("/t/%C3%A9t%C3%A9".to_owned()),
                    served: (StatusCode::OK, Some("été".to_owned()), 0),
                })
            }
        }
        when the_value_is_percent_encoded_text {
            let slug = "a%41";
            let file = "t/aA.html";
            let uri = "/t/aA";
            to is_stored_and_served_under_its_decoded_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("aA".to_owned()),
                    rendered_at: Some("/t/aA".to_owned()),
                    served: (StatusCode::OK, Some("aA".to_owned()), 0),
                })
            }
        }
        when the_value_holds_a_percent_sign_that_encodes_nothing {
            let slug = "50%";
            let file = "t/50%.html";
            let uri = "/t/50%25";
            to is_stored_and_served_under_its_name {
                equal(ParamGeneration {
                    generated: Ok(1),
                    stored: Some("50%".to_owned()),
                    rendered_at: Some("/t/50%25".to_owned()),
                    served: (StatusCode::OK, Some("50%".to_owned()), 0),
                })
            }
        }
    }
}

/// What the page of a static child route of [`slash_parent_generation`]
/// renders.
const SLASH_CHILD_PAGE: &str = "SLASH-CHILD-PAGE";

/// A parent route `path!("/blog/")` with the static children
/// `path!("post")` and `path!(":page?")`, whose only prerendered value of
/// `page` is `2`.
fn slash_parent_app() -> impl IntoView {
    use leptos_router::components::{Outlet, ParentRoute};
    let pages = StaticRoute::new().prerender_params(|| async {
        let mut params = leptos_router::static_routes::StaticParamsMap::new();
        params.insert("page", vec!["2".to_owned()]);
        params
    });
    view! {
        <Router>
            <Routes fallback=|| "missing">
                <ParentRoute path=path!("/blog/") view=Outlet>
                    <Route path=path!("post") ssr=SsrMode::Static(StaticRoute::new()) view=|| SLASH_CHILD_PAGE/>
                    <Route path=path!(":page?") ssr=SsrMode::Static(pages) view=|| SLASH_CHILD_PAGE/>
                </ParentRoute>
            </Routes>
        </Router>
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SlashParentGeneration {
    /// What `try_generate` returned: the count of completed pages, or the
    /// paths that failed.
    generated: Result<usize, Vec<String>>,
    /// The pages under the site root.
    pages: Vec<String>,
    /// The status of `GET /blog/post` after generation, and whether its
    /// body is the page of the child.
    post: (StatusCode, bool),
    /// What the answer to `GET /blog//post` after generation shows of who
    /// answered, and whether its body is empty.
    doubled: (Answered, bool),
}

/// Runs `try_generate` over [`slash_parent_app`], then requests
/// `/blog/post` and `/blog//post` of its listings.
fn slash_parent_generation() -> SlashParentGeneration {
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("slash_parent_generation");
        let (routes, generator) = crate::generate_route_list_with_ssg(slash_parent_app);
        let options = static_options(&root);
        let generated = match generator.try_generate(&options).await {
            Ok(report) => Ok(report.completed),
            Err(error) => Err(error
                .failures()
                .iter()
                .map(|(path, _)| path.clone())
                .collect()),
        };
        let pages = pages_under(&root);
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .configure(|cfg| register_leptos_routes(cfg, routes.clone(), slash_parent_app)),
        )
        .await;
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/blog/post").to_request()).await;
        let status = response.status();
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        let doubled = test::call_service(
            &app,
            test::TestRequest::with_uri("/blog//post").to_request(),
        )
        .await;
        let doubled = (
            Answered::of_fields(doubled.status().as_u16(), doubled.headers()),
            test::read_body(doubled).await.is_empty(),
        );
        SlashParentGeneration {
            generated,
            pages,
            post: (status, body.contains(SLASH_CHILD_PAGE)),
            doubled,
        }
    })
}

lets_expect::lets_expect! {
    expect(slash_parent_generation()) as the_pages_of_static_children_of_a_route_whose_path_ends_with_a_slash {
        to are_generated_and_served_at_the_paths_without_a_double_slash {
            equal(SlashParentGeneration {
                generated: Ok(3),
                pages: vec![
                    "blog/2.html".to_owned(),
                    "blog/index.html".to_owned(),
                    "blog/post.html".to_owned(),
                ],
                post: (StatusCode::OK, true),
                doubled: (Answered::without_fields(404), true),
            })
        }
    }
}

/// What the page of a static render read from the request it observed.
#[derive(Debug, PartialEq, Eq)]
struct ObservedRequest {
    method: String,
    path: String,
    /// The query of the request.
    query: String,
    /// The query of the URL that the Leptos router of the page reads.
    search: String,
    /// Each header line as `(name, value)`, as `support::http::fields`
    /// lists them.
    headers: Vec<(String, String)>,
    /// The scheme that ntex resolves for the request.
    scheme: String,
    /// The peer address of the request.
    peer: Option<String>,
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
                            let search = leptos_router::hooks::use_location()
                                .search
                                .get_untracked();
                            let observed = expect_context::<crate::Request>()
                                .with(|request| {
                                    let headers = support::http::fields(request.headers());
                                    ObservedRequest {
                                        method: request.method().as_str().to_owned(),
                                        path: request.path().to_owned(),
                                        query: request.query_string().to_owned(),
                                        search,
                                        headers,
                                        scheme: request.connection_info().scheme().to_owned(),
                                        peer: request
                                            .peer_addr()
                                            .map(|address| address.to_string()),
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
    /// A request for a page that is not stored yet, with a query, a peer
    /// address, a host, a cookie, a forwarded scheme and an `Accept` of its
    /// own.
    Visitor,
}

/// The requests that the renders of [`StaticRequestApp`] observed when
/// `start` started them on an empty site root.
fn observed_requests(start: RenderStart) -> Vec<ObservedRequest> {
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("static_render_request");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let app_fn = {
            let seen = seen.clone();
            move || view! { <StaticRequestApp seen=seen.clone() /> }
        };
        let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
        match start {
            RenderStart::Startup => {
                generator
                    .try_generate(&static_options(&root))
                    .await
                    .expect("static generation");
            }
            RenderStart::Visitor => {
                drop(generator);
                let app = test::init_service(
                    NtexApp::new()
                        .with_config(
                            ntex::web::WebAppConfig::new().set_value(static_options(&root)),
                        )
                        .configure(|cfg| {
                            register_leptos_routes(cfg, routes.clone(), app_fn.clone())
                        }),
                )
                .await;
                let response = test::call_service(
                    &app,
                    test::TestRequest::with_uri("/observed?session=visitor")
                        .peer_addr("203.0.113.7:40000".parse().unwrap())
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
                query: String::new(),
                search: String::new(),
                headers: vec![
                    ("accept".to_owned(), "text/html".to_owned()),
                    ("host".to_owned(), "localhost:8080".to_owned()),
                ],
                scheme: "http".to_owned(),
                peer: None,
            }])
        }

        when a_visitor_requests_a_page_that_is_not_stored {
            let start = RenderStart::Visitor;
            to is_the_request_of_the_adapter_and_not_of_the_visitor {
                equal(vec![ObservedRequest {
                    method: "GET".to_owned(),
                    path: "/observed".to_owned(),
                    query: String::new(),
                    search: String::new(),
                    headers: vec![
                        ("accept".to_owned(), "text/html".to_owned()),
                        ("host".to_owned(), "localhost:8080".to_owned()),
                    ],
                    scheme: "http".to_owned(),
                    peer: None,
                }])
            }
        }
    }
}

/// A call of `try_generate` into the application.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StartupCall {
    /// The `additional_context` callback, outside the render of a page.
    GeneratorContext,
    /// The `prerender_params` of the static route whose first segment this
    /// names.
    Params(&'static str),
    /// The `additional_context` callback, in the render of a page.
    RenderContext,
}

/// The routes of the app that [`startup_calls`] generates.
#[derive(Clone, Copy)]
enum StartupRoutes {
    /// Static routes `/a/:id` and `/b/:id`, with one parameter value each.
    TwoStaticWithOnePathEach,
    /// One static route `/one/:id`, with two parameter values.
    OneStaticWithTwoPaths,
    /// One route that is not static.
    NoStatic,
}

/// The static route `/<name>/:id` of [`startup_app`], whose parameter values
/// are `ids`; it records the calls of its `prerender_params` in `calls`.
fn startup_route(
    name: &'static str,
    ids: &'static [&'static str],
    calls: std::sync::Arc<std::sync::Mutex<Vec<StartupCall>>>,
) -> StaticRoute {
    StaticRoute::new().prerender_params(move || {
        calls.lock().unwrap().push(StartupCall::Params(name));
        async move {
            let mut params = leptos_router::static_routes::StaticParamsMap::new();
            params.insert("id", ids.iter().map(|id| (*id).to_owned()).collect());
            params
        }
    })
}

fn startup_app(
    routes: StartupRoutes,
    calls: std::sync::Arc<std::sync::Mutex<Vec<StartupCall>>>,
) -> AnyView {
    match routes {
        StartupRoutes::TwoStaticWithOnePathEach => view! {
            <Router><Routes fallback=|| "missing">
                <Route path=path!("/a/:id") ssr=SsrMode::Static(startup_route("a", &["1"], calls.clone())) view=|| "a"/>
                <Route path=path!("/b/:id") ssr=SsrMode::Static(startup_route("b", &["1"], calls)) view=|| "b"/>
            </Routes></Router>
        }
        .into_any(),
        StartupRoutes::OneStaticWithTwoPaths => view! {
            <Router><Routes fallback=|| "missing">
                <Route path=path!("/one/:id") ssr=SsrMode::Static(startup_route("one", &["1", "2"], calls)) view=|| "one"/>
            </Routes></Router>
        }
        .into_any(),
        StartupRoutes::NoStatic => view! {
            <Router><Routes fallback=|| "missing">
                <Route path=path!("/dynamic") view=|| "dynamic"/>
            </Routes></Router>
        }
        .into_any(),
    }
}

/// The calls that `try_generate` makes into an app with `routes`, in order,
/// with the generator bound to a policy when `bounded`.
fn startup_calls(routes: StartupRoutes, bounded: bool) -> Vec<StartupCall> {
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("startup_calls");
        let options = static_options(&root);
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let app_fn = {
            let calls = calls.clone();
            move || startup_app(routes, calls.clone())
        };
        let context = {
            let calls = calls.clone();
            move || {
                calls
                    .lock()
                    .unwrap()
                    .push(if use_context::<crate::Request>().is_some() {
                        StartupCall::RenderContext
                    } else {
                        StartupCall::GeneratorContext
                    });
            }
        };
        let (_routes, generator) =
            crate::generate_route_list_with_exclusions_and_ssg_and_context(app_fn, None, context);
        if bounded {
            let policy = crate::StaticRoutePolicy::open(
                &*root,
                crate::StaticStorageLimits::new(),
                crate::StaticWorkLimits::new(),
            )
            .await
            .expect("the policy opens");
            policy
                .configure_generator(&generator)
                .expect("the policy binds");
        }
        // The walk of the routes calls the callback too.
        calls.lock().unwrap().clear();
        generator
            .try_generate(&options)
            .await
            .expect("static generation");
        calls.lock().unwrap().clone()
    })
}

lets_expect::lets_expect! {
    expect(startup_calls(routes, bounded)) as the_calls_of_try_generate_into_the_application {
        let routes = StartupRoutes::TwoStaticWithOnePathEach;
        let bounded = false;

        to run_the_context_callback_once_before_the_parameters_and_in_each_render {
            equal(vec![
                StartupCall::GeneratorContext,
                StartupCall::Params("a"),
                StartupCall::Params("b"),
                StartupCall::RenderContext,
                StartupCall::RenderContext,
            ])
        }
        when the_generator_is_bound_to_a_policy {
            let bounded = true;
            to run_the_context_callback_once_before_the_parameters_and_in_each_render {
                equal(vec![
                    StartupCall::GeneratorContext,
                    StartupCall::Params("a"),
                    StartupCall::RenderContext,
                    StartupCall::Params("b"),
                    StartupCall::RenderContext,
                ])
            }
        }
        when the_app_has_one_static_route_with_two_paths {
            let routes = StartupRoutes::OneStaticWithTwoPaths;
            to run_the_context_callback_once_before_the_parameters_and_in_each_render {
                equal(vec![
                    StartupCall::GeneratorContext,
                    StartupCall::Params("one"),
                    StartupCall::RenderContext,
                    StartupCall::RenderContext,
                ])
            }
        }
        when the_app_has_no_static_route {
            let routes = StartupRoutes::NoStatic;
            to run_the_context_callback_once {
                equal(vec![StartupCall::GeneratorContext])
            }
        }
    }
}

/// How the application creates the `StaticRouteGenerator` that
/// [`generator_scope`] runs.
#[derive(Clone, Copy)]
enum GeneratorEntry {
    /// `StaticRouteGenerator::new` over the route list that
    /// `RouteList::generate` makes of the app.
    New,
    /// `generate_route_list_with_exclusions_and_ssg_and_context`, through
    /// which the other `generate_route_list*` functions go.
    GeneratedWithTheRouteList,
}

/// The reactive Owner current where the application creates the generator.
#[derive(Clone, Copy)]
enum CreatorScope {
    /// No Owner.
    NoOwner,
    /// An Owner without a shared context that provides a `CreatorMarker`.
    OwnerWithAContext,
    /// A root Owner with a shared context.
    OwnerWithASharedContext,
}

/// The context of the Owner current where the generator is created.
#[derive(Clone, Copy)]
struct CreatorMarker(u8);

/// The context that the `additional_context` callback provides.
#[derive(Clone, Copy)]
struct RouteMarker(u8);

/// A call that `try_generate` makes into the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GeneratorCall {
    /// The `additional_context` callback, outside the render of a page,
    /// before it provides its `RouteMarker`.
    ContextCallback,
    /// The `prerender_params` of the route.
    Params,
    /// The `additional_context` callback, in the render of the page, before
    /// it provides its `RouteMarker`.
    RenderContextCallback,
    /// The regeneration function of the route, which the render of the page
    /// installs.
    Regeneration,
}

/// What a call into the application can read of its reactive Owner.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CallScope {
    /// The `CreatorMarker` it reads.
    creator_context: Option<u8>,
    /// Whether its Owner has a shared context.
    shared_context: bool,
    /// The `RouteMarker` it reads.
    route_context: Option<u8>,
}

fn call_scope() -> CallScope {
    CallScope {
        creator_context: use_context::<CreatorMarker>().map(|marker| marker.0),
        shared_context: Owner::current_shared_context().is_some(),
        route_context: use_context::<RouteMarker>().map(|marker| marker.0),
    }
}

/// What `try_generate` and the generation of the page of its route had done
/// when a cleanup hook ran.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// No page of the route was rendered.
    ResolvingPaths,
    /// A page of the route was rendered, and `try_generate` had not returned.
    Rendering,
    /// `try_generate` had returned, and the regeneration stream of the page
    /// had not been told to end.
    Returned,
    /// The regeneration stream of the page was told to end.
    StreamToldToEnd,
}

impl Phase {
    const ALL: [Phase; 4] = [
        Phase::ResolvingPaths,
        Phase::Rendering,
        Phase::Returned,
        Phase::StreamToldToEnd,
    ];
}

/// An app with the static route `/env/:id`.
fn generator_scope_app(route: StaticRoute) -> impl IntoView {
    view! {
        <Router><Routes fallback=|| "missing">
            <Route path=path!("/env/:id") ssr=SsrMode::Static(route) view=|| "env"/>
        </Routes></Router>
    }
}

/// The calls that `try_generate` makes into an app, and the cleanup hooks
/// that the calls outside the render of a page register.
#[derive(Debug)]
struct GeneratorScope {
    /// The `additional_context` callback outside the render of a page and
    /// the `prerender_params` of the route, in their order, with what each
    /// read of its Owner.
    generator_calls: Vec<(GeneratorCall, CallScope)>,
    /// The `additional_context` callback in the render of the page and the
    /// regeneration function, in their order, with what each read of its
    /// Owner.
    page_calls: Vec<(GeneratorCall, CallScope)>,
    /// For the hook of each call outside the render of a page that ran, in
    /// the order of the calls, the phase in which it ran.
    hook_phases: Vec<(GeneratorCall, Phase)>,
    /// For the hook of each call outside the render of a page that ran, in
    /// the order of the calls, whether an Owner was current in it.
    owner_in_hooks: Vec<(GeneratorCall, bool)>,
}

/// Runs `try_generate` for an app with one static route `/env/:id`, with one
/// parameter value and a regeneration function whose stream ends when the
/// fixture tells it to, with the generator from `entry` under `creator`.
/// Each call into the application records what it reads of its Owner, and
/// the calls outside the render of a page register an `on_cleanup` hook.
/// After `try_generate` has returned, the fixture lets the other tasks of
/// its thread run, with `support::runtime::settle`, reads the hooks that
/// ran, then tells the stream to end and waits for the hooks that have not
/// run until [`super::step_deadline`] has passed. The creator's Owner lives
/// until then.
fn generator_scope(entry: GeneratorEntry, creator: CreatorScope) -> GeneratorScope {
    use futures::channel::{mpsc, oneshot};
    use std::sync::atomic::{AtomicUsize, Ordering};
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("generator_scope");
        let options = static_options(&root);
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let phase = std::sync::Arc::new(AtomicUsize::new(0));
        let (hook_events, mut hooks) = mpsc::unbounded();
        let report_cleanup = {
            let phase = phase.clone();
            move |call: GeneratorCall| {
                let phase = phase.clone();
                let hook_events = hook_events.clone();
                on_cleanup(move || {
                    let _ = hook_events.unbounded_send((
                        call,
                        Phase::ALL[phase.load(Ordering::SeqCst)],
                        Owner::current().is_some(),
                    ));
                });
            }
        };
        let (end_stream, stream_end) = oneshot::channel::<()>();
        let stream_end = std::sync::Arc::new(std::sync::Mutex::new(Some(stream_end)));
        let route = {
            let params_calls = calls.clone();
            let regeneration_calls = calls.clone();
            let report_cleanup = report_cleanup.clone();
            StaticRoute::new()
                .prerender_params(move || {
                    params_calls
                        .lock()
                        .unwrap()
                        .push((GeneratorCall::Params, call_scope()));
                    report_cleanup(GeneratorCall::Params);
                    async move {
                        let mut params = leptos_router::static_routes::StaticParamsMap::new();
                        params.insert("id", vec!["1".to_owned()]);
                        params
                    }
                })
                .regenerate(move |_| {
                    regeneration_calls
                        .lock()
                        .unwrap()
                        .push((GeneratorCall::Regeneration, call_scope()));
                    let end = stream_end
                        .lock()
                        .unwrap()
                        .take()
                        .expect("the page installs its regeneration once");
                    futures::StreamExt::filter_map(futures::stream::once(end), |_| {
                        std::future::ready(None::<()>)
                    })
                })
        };
        let app_fn = {
            let route = route.clone();
            move || generator_scope_app(route.clone())
        };
        // The callback records the calls of `try_generate` alone: a call of
        // the walk of the routes, before the generator exists, records
        // nothing.
        let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let context = {
            let calls = calls.clone();
            let phase = phase.clone();
            let created = created.clone();
            move || {
                if !created.load(Ordering::SeqCst) {
                    // A call of the walk.
                } else if use_context::<crate::Request>().is_some() {
                    phase.store(Phase::Rendering as usize, Ordering::SeqCst);
                    calls
                        .lock()
                        .unwrap()
                        .push((GeneratorCall::RenderContextCallback, call_scope()));
                } else {
                    calls
                        .lock()
                        .unwrap()
                        .push((GeneratorCall::ContextCallback, call_scope()));
                    report_cleanup(GeneratorCall::ContextCallback);
                }
                provide_context(RouteMarker(3));
            }
        };
        let creator_owner = match creator {
            CreatorScope::NoOwner => None,
            CreatorScope::OwnerWithAContext => {
                let owner = Owner::new();
                owner.with(|| provide_context(CreatorMarker(7)));
                Some(owner)
            }
            CreatorScope::OwnerWithASharedContext => {
                let _restore = crate::owner::RestoreOwner::capture();
                Some(Owner::new_root(Some(std::sync::Arc::new(
                    hydration_context::SsrSharedContext::new(),
                ))))
            }
        };
        let create = move || match entry {
            GeneratorEntry::New => {
                // A walk of `RouteList::generate` runs in the gate of the
                // walks of the adapter.
                let routes = crate::routes::walk_gate::exclusive(|| {
                    let _restore = crate::owner::RestoreOwner::capture();
                    Owner::new_root(None)
                        .with(|| {
                            provide_context(leptos_router::location::RequestUrl::new(""));
                            provide_context(crate::ResponseOptions::default());
                            provide_context(leptos_meta::ServerMetaContext::new().0);
                            leptos_router::RouteList::generate(&app_fn)
                        })
                        .expect("the app has a route")
                });
                crate::StaticRouteGenerator::new(&routes, app_fn, context)
            }
            GeneratorEntry::GeneratedWithTheRouteList => {
                crate::generate_route_list_with_exclusions_and_ssg_and_context(
                    app_fn, None, context,
                )
                .1
            }
        };
        let generator = {
            let _restore = crate::owner::RestoreOwner::capture();
            match &creator_owner {
                Some(owner) => owner.with(create),
                None => create(),
            }
        };
        created.store(true, Ordering::SeqCst);
        calls.lock().unwrap().clear();
        phase.store(Phase::ResolvingPaths as usize, Ordering::SeqCst);
        generator
            .try_generate(&options)
            .await
            .expect("static generation");
        phase.store(Phase::Returned as usize, Ordering::SeqCst);
        super::support::runtime::settle().await;
        let mut ran: Vec<(GeneratorCall, Phase, bool)> =
            std::iter::from_fn(|| hooks.try_recv().ok()).collect();
        phase.store(Phase::StreamToldToEnd as usize, Ordering::SeqCst);
        end_stream
            .send(())
            .expect("the regeneration stream waits for its end");
        while ran.len() < 2 {
            match ntex::time::timeout(super::step_deadline(), futures::StreamExt::next(&mut hooks))
                .await
            {
                Ok(Some(hook)) => ran.push(hook),
                _ => break,
            }
        }
        drop(creator_owner);
        ran.sort_by_key(|(call, _, _)| *call);
        let (generator_calls, page_calls) =
            calls.lock().unwrap().drain(..).partition(|(call, _)| {
                matches!(call, GeneratorCall::ContextCallback | GeneratorCall::Params)
            });
        GeneratorScope {
            generator_calls,
            page_calls,
            hook_phases: ran.iter().map(|(call, phase, _)| (*call, *phase)).collect(),
            owner_in_hooks: ran.iter().map(|(call, _, owner)| (*call, *owner)).collect(),
        }
    })
}

/// The calls outside the render of a page, under an Owner where the
/// `CreatorMarker` reads `creator_context` and the shared context is
/// `shared_context`; `prerender_params` also reads the context that the
/// callback provided.
fn generator_calls_under(
    creator_context: Option<u8>,
    shared_context: bool,
) -> Vec<(GeneratorCall, CallScope)> {
    vec![
        (
            GeneratorCall::ContextCallback,
            CallScope {
                creator_context,
                shared_context,
                route_context: None,
            },
        ),
        (
            GeneratorCall::Params,
            CallScope {
                creator_context,
                shared_context,
                route_context: Some(3),
            },
        ),
    ]
}

lets_expect::lets_expect! {
    expect(generator_scope(entry, creator)) as the_reactive_scope_of_the_calls_of_try_generate {
        let entry = GeneratorEntry::New;
        let creator = CreatorScope::NoOwner;
        let under_the_owner_of_the_render = vec![
            (
                GeneratorCall::RenderContextCallback,
                CallScope { creator_context: None, shared_context: true, route_context: None },
            ),
            (
                GeneratorCall::Regeneration,
                CallScope { creator_context: None, shared_context: true, route_context: Some(3) },
            ),
        ];
        let once_the_generation_of_the_page_ends = vec![
            (GeneratorCall::ContextCallback, Phase::StreamToldToEnd),
            (GeneratorCall::Params, Phase::StreamToldToEnd),
        ];
        let without_an_owner = vec![
            (GeneratorCall::ContextCallback, false),
            (GeneratorCall::Params, false),
        ];

        to call_the_callback_and_the_parameters_under_an_owner_of_the_generator {
            have(generator_calls) equal(generator_calls_under(None, false))
        }
        to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
            have(page_calls) equal(under_the_owner_of_the_render)
        }
        to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
            have(hook_phases) equal(once_the_generation_of_the_page_ends)
        }
        to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
            have(owner_in_hooks) equal(without_an_owner)
        }
        when the_generator_is_created_under_an_owner_with_a_context {
            let creator = CreatorScope::OwnerWithAContext;
            to call_the_callback_and_the_parameters_under_a_child_of_the_creators_owner {
                have(generator_calls) equal(generator_calls_under(Some(7), false))
            }
            to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
                have(page_calls) equal(under_the_owner_of_the_render)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
                have(hook_phases) equal(once_the_generation_of_the_page_ends)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
                have(owner_in_hooks) equal(without_an_owner)
            }
        }
        when the_generator_is_created_under_an_owner_with_a_shared_context {
            let creator = CreatorScope::OwnerWithASharedContext;
            to call_the_callback_and_the_parameters_under_a_child_of_the_creators_owner {
                have(generator_calls) equal(generator_calls_under(None, true))
            }
            to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
                have(page_calls) equal(under_the_owner_of_the_render)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
                have(hook_phases) equal(once_the_generation_of_the_page_ends)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
                have(owner_in_hooks) equal(without_an_owner)
            }
        }
        when the_generator_comes_with_the_route_list {
            let entry = GeneratorEntry::GeneratedWithTheRouteList;
            to call_the_callback_and_the_parameters_under_a_child_of_the_owner_of_the_route_walk {
                have(generator_calls) equal(generator_calls_under(None, true))
            }
            to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
                have(page_calls) equal(under_the_owner_of_the_render)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
                have(hook_phases) equal(once_the_generation_of_the_page_ends)
            }
            to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
                have(owner_in_hooks) equal(without_an_owner)
            }
            when the_route_list_is_generated_under_an_owner_with_a_context {
                let creator = CreatorScope::OwnerWithAContext;
                to call_the_callback_and_the_parameters_under_a_child_of_the_owner_of_the_route_walk {
                    have(generator_calls) equal(generator_calls_under(None, true))
                }
                to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
                    have(page_calls) equal(under_the_owner_of_the_render)
                }
                to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
                    have(hook_phases) equal(once_the_generation_of_the_page_ends)
                }
                to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
                    have(owner_in_hooks) equal(without_an_owner)
                }
            }
            when the_route_list_is_generated_under_an_owner_with_a_shared_context {
                let creator = CreatorScope::OwnerWithASharedContext;
                to call_the_callback_and_the_parameters_under_a_child_of_the_owner_of_the_route_walk {
                    have(generator_calls) equal(generator_calls_under(None, true))
                }
                to render_the_page_and_call_its_regeneration_function_under_the_owner_of_the_render {
                    have(page_calls) equal(under_the_owner_of_the_render)
                }
                to run_the_cleanup_hooks_of_the_callback_and_the_parameters_once_the_generation_of_the_page_ends {
                    have(hook_phases) equal(once_the_generation_of_the_page_ends)
                }
                to run_the_cleanup_hooks_of_the_callback_and_the_parameters_without_an_owner {
                    have(owner_in_hooks) equal(without_an_owner)
                }
            }
        }
    }
}

/// The context that a regeneration function provides.
#[derive(Clone, Copy)]
struct FunctionMarker(u8);

/// What a regeneration function reads of its reactive Owner.
#[derive(Debug, PartialEq)]
struct FunctionScope {
    /// The `RouteMarker` that the `additional_context` callback provided in
    /// the render of the page.
    render_context: Option<u8>,
    /// The `FunctionMarker` that the regeneration function called before it
    /// provided.
    earlier_function_context: Option<u8>,
}

fn function_scope() -> FunctionScope {
    FunctionScope {
        render_context: use_context::<RouteMarker>().map(|marker| marker.0),
        earlier_function_context: use_context::<FunctionMarker>().map(|marker| marker.0),
    }
}

/// An app with the static page `/regen/:id`, a child route `/:id` that
/// declares `child` in a parent route `/regen` that declares `parent`.
fn regeneration_app(parent: StaticRoute, child: StaticRoute) -> impl IntoView {
    use leptos_router::components::{Outlet, ParentRoute};
    view! {
        <Router><Routes fallback=|| "missing">
            <ParentRoute path=path!("/regen") ssr=SsrMode::Static(parent) view=Outlet>
                <Route path=path!("/:id") ssr=SsrMode::Static(child) view=|| "regen"/>
            </ParentRoute>
        </Routes></Router>
    }
}

/// The render of a static page that installs its regeneration.
#[derive(Clone, Copy)]
enum InstallingRender {
    /// `try_generate` renders the page.
    Startup,
    /// A request for the page that is not on disk renders it.
    CacheMiss,
}

/// Where the first regeneration function of the page registers an
/// `on_cleanup` hook.
#[derive(Clone, Copy, Debug, PartialEq)]
enum HookSite {
    /// The call of the function.
    Function,
    /// The first poll of its stream.
    StreamPoll,
}

/// When a cleanup hook of the first regeneration function ran.
#[derive(Debug, PartialEq)]
struct HookTiming {
    /// It ran after the first poll of the function's stream and before that
    /// stream was told to end.
    ran_while_its_stream_ran: bool,
    /// It ran by the time that the stream of the function was dropped, while
    /// the stream of the second function still waited.
    ran_while_the_other_stream_ran: bool,
}

/// The cleanup hooks that ran, with whether an Owner was current in each.
type HookEvents = futures::channel::mpsc::UnboundedSender<(HookSite, bool)>;

/// Registers an `on_cleanup` hook that reports `site` and whether an Owner
/// is current where it runs.
fn report_cleanup(site: HookSite, events: HookEvents) {
    on_cleanup(move || {
        let _ = events.unbounded_send((site, Owner::current().is_some()));
    });
}

/// The stream of the first regeneration function: it registers a cleanup
/// hook at its first poll and says that it was polled, ends once `end`
/// resolves, and says when it is dropped.
struct SignalledStream {
    first_poll: Option<(futures::channel::oneshot::Sender<()>, HookEvents)>,
    end: futures::channel::oneshot::Receiver<()>,
    dropped: Option<futures::channel::oneshot::Sender<()>>,
}

impl futures::Stream for SignalledStream {
    type Item = ();

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<()>> {
        use std::future::Future;
        let this = self.get_mut();
        if let Some((polled, events)) = this.first_poll.take() {
            report_cleanup(HookSite::StreamPoll, events);
            let _ = polled.send(());
        }
        std::pin::Pin::new(&mut this.end).poll(cx).map(|_| None)
    }
}

impl Drop for SignalledStream {
    fn drop(&mut self) {
        if let Some(dropped) = self.dropped.take() {
            let _ = dropped.send(());
        }
    }
}

/// What the regeneration functions of a page read of their Owners, and when
/// and under which Owner the cleanup hooks of the first function ran.
#[derive(Debug)]
struct RegenerationRun {
    /// What each function read of its Owner, in the order of their calls.
    scopes: Vec<FunctionScope>,
    /// When each hook of the first function ran.
    hook_timings: Vec<(HookSite, HookTiming)>,
    /// Whether an Owner was current in each hook of the first function;
    /// `None` for a hook that did not run.
    owner_in_hooks: Vec<(HookSite, Option<bool>)>,
}

/// Runs the regeneration functions of the static page `/regen/1`, installed
/// by `render`. The parent route `/regen` declares the first function,
/// which provides a `FunctionMarker` and registers a cleanup hook, as its
/// stream does at its first poll; the child route `/:id` declares the
/// second, whose stream waits without an event. Once the first stream was
/// polled, and again once it was told to end and was dropped, the fixture
/// lets the other tasks of its thread run, with `support::runtime::settle`,
/// and reads the hooks that ran; then it lets the second stream end and
/// waits for a hook that has not run by then until [`super::step_deadline`]
/// has passed.
fn regeneration_run(render: InstallingRender) -> RegenerationRun {
    use futures::channel::{mpsc, oneshot};
    support::runtime::run(move || async move {
        let root = crate::tests::support::root::TempRoot::new("regeneration_run");
        let options = static_options(&root);
        let scopes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (hook_events, mut hooks) = mpsc::unbounded();
        let (polled_signal, polled) = oneshot::channel();
        let (end_first, first_ends) = oneshot::channel();
        let (dropped_signal, dropped) = oneshot::channel();
        let (release_second, second_released) = oneshot::channel();
        let first_stream = std::sync::Arc::new(std::sync::Mutex::new(Some(SignalledStream {
            first_poll: Some((polled_signal, hook_events.clone())),
            end: first_ends,
            dropped: Some(dropped_signal),
        })));
        let second_released = std::sync::Arc::new(std::sync::Mutex::new(Some(second_released)));
        let parent = {
            let scopes = scopes.clone();
            let hook_events = hook_events.clone();
            StaticRoute::new()
                .prerender_params(|| async {
                    let mut params = leptos_router::static_routes::StaticParamsMap::new();
                    params.insert("id", vec!["1".to_owned()]);
                    params
                })
                .regenerate(move |_| {
                    scopes.lock().unwrap().push(function_scope());
                    provide_context(FunctionMarker(1));
                    report_cleanup(HookSite::Function, hook_events.clone());
                    first_stream
                        .lock()
                        .unwrap()
                        .take()
                        .expect("the page installs its regeneration once")
                })
        };
        let child = {
            let scopes = scopes.clone();
            StaticRoute::new().regenerate(move |_| {
                scopes.lock().unwrap().push(function_scope());
                let released = second_released
                    .lock()
                    .unwrap()
                    .take()
                    .expect("the page installs its regeneration once");
                futures::StreamExt::filter_map(futures::stream::once(released), |_| {
                    std::future::ready(None::<()>)
                })
            })
        };
        let app_fn = move || regeneration_app(parent.clone(), child.clone());
        let context = || provide_context(RouteMarker(3));
        let (routes, generator) = crate::generate_route_list_with_exclusions_and_ssg_and_context(
            app_fn.clone(),
            None,
            context,
        );
        match render {
            InstallingRender::Startup => {
                generator
                    .try_generate(&options)
                    .await
                    .expect("static generation");
            }
            InstallingRender::CacheMiss => {
                use crate::LeptosRoutes;
                drop(generator);
                let app = test::init_service(
                    NtexApp::new()
                        .with_config(ntex::web::WebAppConfig::new().set_value(options))
                        .leptos_routes_with_context(routes, context, app_fn),
                )
                .await;
                let response =
                    test::call_service(&app, test::TestRequest::with_uri("/regen/1").to_request())
                        .await;
                assert!(
                    response.status().is_success(),
                    "the static page must answer"
                );
            }
        }
        super::support::runtime::within(
            "the stream of the first function is polled once installed",
            polled,
        )
        .await
        .expect("the stream reports its first poll");
        super::support::runtime::settle().await;
        let mut ran = Vec::new();
        ran.extend(std::iter::from_fn(|| hooks.try_recv().ok()));
        let ran_while_its_stream_ran = ran.len();
        let _ = end_first.send(());
        super::support::runtime::within(
            "the stream of the first function is dropped once it ends",
            dropped,
        )
        .await
        .expect("the stream reports its drop");
        super::support::runtime::settle().await;
        ran.extend(std::iter::from_fn(|| hooks.try_recv().ok()));
        let ran_while_the_other_stream_ran = ran.len();
        let _ = release_second.send(());
        while ran.len() < 2 {
            match ntex::time::timeout(super::step_deadline(), futures::StreamExt::next(&mut hooks))
                .await
            {
                Ok(Some(hook)) => ran.push(hook),
                _ => break,
            }
        }
        let ran_by =
            |count: usize, site: HookSite| ran[..count].iter().any(|(hook, _)| *hook == site);
        let sites = [HookSite::Function, HookSite::StreamPoll];
        RegenerationRun {
            scopes: scopes.lock().unwrap().drain(..).collect(),
            hook_timings: sites
                .into_iter()
                .map(|site| {
                    (
                        site,
                        HookTiming {
                            ran_while_its_stream_ran: ran_by(ran_while_its_stream_ran, site),
                            ran_while_the_other_stream_ran: ran_by(
                                ran_while_the_other_stream_ran,
                                site,
                            ),
                        },
                    )
                })
                .collect(),
            owner_in_hooks: sites
                .into_iter()
                .map(|site| {
                    (
                        site,
                        ran.iter()
                            .find(|(hook, _)| *hook == site)
                            .map(|(_, owner)| *owner),
                    )
                })
                .collect(),
        }
    })
}

lets_expect::lets_expect! {
    expect(regeneration_run(render)) as the_reactive_scopes_of_the_regeneration_functions_of_a_page {
        let render = InstallingRender::Startup;
        let in_the_scope_of_the_render = vec![
            FunctionScope { render_context: Some(3), earlier_function_context: None },
            FunctionScope { render_context: Some(3), earlier_function_context: Some(1) },
        ];
        let kept_while_the_other_stream_runs = vec![
            (HookSite::Function, HookTiming { ran_while_its_stream_ran: false, ran_while_the_other_stream_ran: false }),
            (HookSite::StreamPoll, HookTiming { ran_while_its_stream_ran: false, ran_while_the_other_stream_ran: false }),
        ];
        let without_an_owner = vec![
            (HookSite::Function, Some(false)),
            (HookSite::StreamPoll, Some(false)),
        ];

        to read_the_contexts_of_the_render_and_of_the_functions_called_before_it {
            have(scopes) equal(in_the_scope_of_the_render)
        }
        to keep_the_cleanup_hooks_of_a_function_while_another_stream_of_the_page_runs {
            have(hook_timings) equal(kept_while_the_other_stream_runs)
        }
        to run_the_cleanup_hooks_of_a_function_without_an_owner {
            have(owner_in_hooks) equal(without_an_owner)
        }
        when a_cache_miss_renders_the_page {
            let render = InstallingRender::CacheMiss;
            to read_the_contexts_of_the_render_and_of_the_functions_called_before_it {
                have(scopes) equal(in_the_scope_of_the_render)
            }
            to keep_the_cleanup_hooks_of_a_function_while_another_stream_of_the_page_runs {
                have(hook_timings) equal(kept_while_the_other_stream_runs)
            }
            to run_the_cleanup_hooks_of_a_function_without_an_owner {
                have(owner_in_hooks) equal(without_an_owner)
            }
        }
    }
}

/// Two static routes: `/top`, whose page is stored in the site root, and
/// `/nested/page`, whose page is stored below it.
#[component]
fn StaticDepthApp() -> impl IntoView {
    provide_meta_context();

    view! {
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Not Found"</h1> }>
                    <Route
                        path=path!("/top")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Top"</h1> }
                    />
                    <Route
                        path=path!("/nested/page")
                        ssr=SsrMode::Static(StaticRoute::new())
                        view=|| view! { <h1>"Nested"</h1> }
                    />
                </Routes>
            </main>
        </Router>
    }
}

/// What three requests of a stored page of [`StaticDepthApp`] gave and
/// opened.
#[derive(Debug, PartialEq)]
struct HitsOfAStoredPage {
    statuses: Vec<StatusCode>,
    /// The renders that the requests ran.
    renders: usize,
    /// How many times the requests opened the publication lock of the
    /// directory of the page by its name.
    lock_entries_opened: u64,
    /// How many times the requests looked a lock entry of the directory of
    /// the page up by its name.
    lock_entries_looked_up: u64,
    /// How many directories the requests opened below the site root.
    directories_opened: u64,
}

/// Three requests of `uri` through the routes of [`StaticDepthApp`], whose
/// pages the generation stored before.
async fn hits_of_a_stored_page(uri: &'static str) -> HitsOfAStoredPage {
    use crate::checkpoint::{Key, Observed, watch};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let root = crate::tests::support::root::TempRoot::new("hits_of_a_stored_page");
    let renders = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let renders = renders.clone();
        move || {
            renders.fetch_add(1, Ordering::Relaxed);
            StaticDepthApp()
        }
    };
    let (routes, generator) = crate::generate_route_list_with_ssg(app_fn.clone());
    generator
        .try_generate(&static_options(&root))
        .await
        .expect("static generation");
    // The handler takes the site root that this keeps for the path.
    let site = crate::fs_boundary::SiteRoot::existing(&root).expect("the site root exists");
    let lock_entries = watch(Observed::LockEntryOpened, Key::address(site.directory()));
    let page_directory = crate::path::ArtifactPath::parse(uri)
        .expect("the fixture names a stored page")
        .file()
        .as_path()
        .parent()
        .map_or_else(|| root.to_path_buf(), |parent| root.join(parent));
    let page_directory =
        cap_std::fs::Dir::open_ambient_dir(&page_directory, cap_std::ambient_authority())
            .expect("the generation made the directory of the page");
    let lookups = watch(
        Observed::LockEntryLookedUp,
        Key::Object(
            crate::platform::capability_object(&page_directory.dir_metadata().unwrap())
                .expect("a directory has an object on Unix"),
        ),
    );
    let directories = watch(Observed::DirectoryOpened, Key::address(site.directory()));
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(static_options(&root)))
            .configure(|cfg| register_leptos_routes(cfg, routes.clone(), app_fn.clone())),
    )
    .await;
    let before = renders.load(Ordering::Relaxed);
    let mut statuses = Vec::new();
    for _ in 0..3 {
        let response =
            test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
        statuses.push(response.status());
    }
    HitsOfAStoredPage {
        statuses,
        renders: renders.load(Ordering::Relaxed) - before,
        lock_entries_opened: lock_entries.passes(),
        lock_entries_looked_up: lookups.passes(),
        directories_opened: directories.passes(),
    }
}

// The requests of a stored page open the publication lock of its directory
// once, and a directory only below the site root. They look the lock up by
// its name only below the site root, where the name finds the kept lock.
lets_expect::lets_expect! {
    expect(support::runtime::run(move || hits_of_a_stored_page(uri))) as three_requests_of_a_stored_page {
        let uri = "/top";
        to open_the_lock_once_and_no_directory {
            equal(HitsOfAStoredPage { statuses: vec![StatusCode::OK; 3], renders: 0, lock_entries_opened: 1, lock_entries_looked_up: 0, directories_opened: 0 })
        }
        when the_page_is_below_the_site_root {
            let uri = "/nested/page";
            to open_the_lock_once_and_the_directory_of_the_page_each_time {
                equal(HitsOfAStoredPage { statuses: vec![StatusCode::OK; 3], renders: 0, lock_entries_opened: 1, lock_entries_looked_up: 3, directories_opened: 3 })
            }
        }
    }
}
