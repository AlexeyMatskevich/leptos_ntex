//! Static artifact publication and representation metadata at the public HTTP boundary.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexRouteListing, ResponseOptions, register_leptos_routes};
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::{
    http::{StatusCode, header},
    web::{App, test},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use support::root::TempRoot;

struct Root(TempRoot);
impl Root {
    fn new() -> Self {
        Self(TempRoot::new("static_artifacts"))
    }
    /// A read-only deployment of this root: a new root with a copy of its
    /// directories and of its regular files other than lock files, where
    /// each file has the mode 0o444 and each directory, the root among them,
    /// 0o555.
    #[cfg(unix)]
    fn deployed_read_only(&self) -> Self {
        fn deploy(from: &std::path::Path, to: &std::path::Path) {
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    std::fs::create_dir(&target).unwrap();
                    deploy(&path, &target);
                } else if !path
                    .extension()
                    .is_some_and(|extension| extension == "lock")
                {
                    std::fs::copy(&path, &target).unwrap();
                    support::mode::set(&target, 0o444).unwrap();
                }
            }
            support::mode::set(to, 0o555).unwrap();
        }
        let deployed = Self::new();
        deploy(&self.0, &deployed.0);
        deployed
    }
}
impl Drop for Root {
    // A read-only deployment has its directories at 0o555; this body gives
    // each of them 0o755 back before the drop of the field removes the root.
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            fn writable(dir: &std::path::Path) {
                let _ = support::mode::set(dir, 0o755);
                for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        writable(&entry.path());
                    }
                }
            }
            writable(&self.0);
        }
    }
}
#[derive(Debug)]
struct Observation {
    status: StatusCode,
    /// The `Cache-Control` of the first response.
    cache_control: Option<String>,
    body: Vec<u8>,
    second_status: StatusCode,
    second_body: Vec<u8>,
    language: Option<String>,
    location: Option<String>,
}
#[derive(Clone, Copy)]
enum Condition {
    None,
    Range,
    IfRange,
    NotModified,
}
/// The path of the request for the static route `/{segment}`.
fn uri_of(segment: &str) -> String {
    format!(
        "/{}",
        percent_encoding::utf8_percent_encode(segment, percent_encoding::NON_ALPHANUMERIC)
    )
}
/// The application that serves the static route `/{segment}` from the site
/// root `site_root` and counts its renders in `renders`.
async fn application(
    site_root: &std::path::Path,
    segment: &str,
    renders: &Arc<AtomicUsize>,
) -> ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError> {
    let routes = vec![NtexRouteListing::new(
        format!("/{segment}"),
        SsrMode::Static(StaticRoute::new()),
        [Method::Get],
        vec![],
    )];
    let options = LeptosOptions::builder()
        .output_name("static_artifacts")
        .site_root(site_root.to_string_lossy().into_owned())
        .build();
    let renders = Arc::clone(renders);
    test::init_service(
        App::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .configure(|cfg| {
                register_leptos_routes(cfg, routes, move || {
                    renders.fetch_add(1, Ordering::Relaxed);
                    let response = expect_context::<ResponseOptions>();
                    response.insert_header(
                        header::CONTENT_LANGUAGE,
                        header::HeaderValue::from_static("ru"),
                    );
                    response.insert_header(
                        header::CONTENT_LOCATION,
                        header::HeaderValue::from_static("/canonical"),
                    );
                    "existing-public-body"
                })
            }),
    )
    .await
}
/// The answers of one application to a request for `/{segment}` and to a
/// second request with `condition`.
fn run(segment: String, legacy: bool, condition: Condition) -> Observation {
    support::runtime::run(move || async move {
        let root = Root::new();
        let uri = uri_of(&segment);
        if legacy {
            std::fs::write(
                root.0.join(format!("{segment}.html")),
                "existing-public-body",
            )
            .unwrap();
        }
        let app = application(&root.0, &segment, &Arc::default()).await;
        let first = test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
        let status = first.status();
        let cache_control = support::http::field(first.headers(), header::CACHE_CONTROL);
        let etag = first.headers().get(header::ETAG).cloned();
        let body = test::read_body(first).await.to_vec();
        let mut request = test::TestRequest::with_uri(&uri);
        match condition {
            Condition::None => {}
            Condition::Range => {
                request = request.header(header::RANGE, "bytes=0-3");
            }
            Condition::IfRange => {
                request = request
                    .header(header::RANGE, "bytes=0-3")
                    .header(header::IF_RANGE, etag.unwrap());
            }
            Condition::NotModified => {
                request = request.header(header::IF_NONE_MATCH, etag.unwrap());
            }
        }
        let second = test::call_service(&app, request.to_request()).await;
        let second_status = second.status();
        let language = support::http::field(second.headers(), header::CONTENT_LANGUAGE);
        let location = support::http::field(second.headers(), header::CONTENT_LOCATION);
        let second_body = test::read_body(second).await.to_vec();
        Observation {
            status,
            cache_control,
            body,
            second_status,
            second_body,
            language,
            location,
        }
    })
}
fn complete(actual: &Observation) -> AssertionResult {
    if actual.status == StatusCode::OK
        && actual.second_status == StatusCode::OK
        && actual.body.starts_with(b"existing-public-body")
        && actual.second_body == actual.body
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected complete public representation, actual {actual:?}"
        )]))
    }
}
lets_expect! {
    expect(run(segment, legacy, Condition::None)) as bounded_static_filename {
        let segment = "a".repeat(230);
        let legacy = false;
        to publishes_and_reads_a_complete_response { complete }
        when html_is_one_below_name_max { let segment = "a".repeat(249); to publishes_and_reads_a_complete_response { complete } }
        when html_reaches_name_max { let segment = "a".repeat(250); to publishes_and_reads_a_complete_response { complete }
        }
        when the_long_route_segment_uses_multibyte_utf8 { let segment = format!("{}a", "界".repeat(83)); to publishes_and_reads_a_complete_response { complete } }
        when html_exceeds_name_max { let segment = "a".repeat(251); to is_not_found { have(status) equal(StatusCode::NOT_FOUND), have(cache_control) equal(Some("no-store".into())) } }
        when existing_html_reaches_name_max { let segment = "a".repeat(250); let legacy = true; to reads_the_existing_representation { complete } }
    }
    expect(run("page".into(), false, condition)) as static_representation_metadata {
        let condition = Condition::None;
        to retains_language_and_location { have(language) equal(Some("ru".into())), have(location) equal(Some("/canonical".into())) }
        when the_request_has_a_range { let condition = Condition::Range; to retains_required_representation_fields { have(second_status) equal(StatusCode::PARTIAL_CONTENT), have(language) equal(Some("ru".into())), have(location) equal(Some("/canonical".into())) } }
        when the_range_has_a_matching_if_range { let condition = Condition::IfRange; to omits_redundant_language { have(second_status) equal(StatusCode::PARTIAL_CONTENT), have(language) be_none, have(location) equal(Some("/canonical".into())) } }
        when the_request_revalidates_the_representation { let condition = Condition::NotModified; to omits_redundant_language { have(second_status) equal(StatusCode::NOT_MODIFIED), have(language) be_none, have(location) equal(Some("/canonical".into())) } }
    }
}

/// What a read-only deployment stores for its page.
#[cfg(unix)]
#[derive(Clone, Copy)]
enum Stored {
    /// The page and its metadata record, as a request published them.
    Pair,
    /// The page `existing-public-body` without a metadata record, written
    /// with no application and no request.
    WithoutARecord,
}
/// The answer of an application, created on a read-only deployment that no
/// application has read, to its first request.
#[cfg(unix)]
#[derive(Debug)]
struct Deployed {
    status: StatusCode,
    body: Vec<u8>,
    language: Option<String>,
    location: Option<String>,
    /// The renders of the page by the application of the deployment.
    renders: usize,
    /// The page of the deployment, read before the request.
    html: Vec<u8>,
}
/// The answer to a request for `/{segment}` that an application gives from a
/// read-only deployment that stores `stored` for it.
#[cfg(unix)]
fn read_from_a_read_only_deployment(segment: String, stored: Stored) -> Deployed {
    support::runtime::run(move || async move {
        let uri = uri_of(&segment);
        let source = Root::new();
        match stored {
            Stored::Pair => {
                let app = application(&source.0, &segment, &Arc::default()).await;
                let published =
                    test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
                assert_eq!(
                    published.status(),
                    StatusCode::OK,
                    "the request that publishes the pair of the deployment"
                );
                test::read_body(published).await;
            }
            Stored::WithoutARecord => std::fs::write(
                source.0.join(format!("{segment}.html")),
                "existing-public-body",
            )
            .unwrap(),
        }
        let deployed = source.deployed_read_only();
        let html = std::fs::read(deployed.0.join(format!("{segment}.html"))).unwrap();
        let renders = Arc::new(AtomicUsize::new(0));
        let app = application(&deployed.0, &segment, &renders).await;
        let response =
            test::call_service(&app, test::TestRequest::with_uri(&uri).to_request()).await;
        let status = response.status();
        let language = support::http::field(response.headers(), header::CONTENT_LANGUAGE);
        let location = support::http::field(response.headers(), header::CONTENT_LOCATION);
        let body = test::read_body(response).await.to_vec();
        Deployed {
            status,
            body,
            language,
            location,
            renders: renders.load(Ordering::Relaxed),
            html,
        }
    })
}
/// The page of the deployment with the fields of its record, without a
/// render.
#[cfg(unix)]
fn the_saved_pair(actual: &Deployed) -> AssertionResult {
    if actual.status == StatusCode::OK
        && actual.html.starts_with(b"existing-public-body")
        && actual.body == actual.html
        && actual.language.as_deref() == Some("ru")
        && actual.location.as_deref() == Some("/canonical")
        && actual.renders == 0
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the saved pair of the deployment, actual {actual:?}"
        )]))
    }
}
/// The page that the fixture wrote, without fields and without a render.
#[cfg(unix)]
fn the_page_without_a_record(actual: &Deployed) -> AssertionResult {
    if actual.status == StatusCode::OK
        && actual.body == b"existing-public-body"
        && actual.language.is_none()
        && actual.location.is_none()
        && actual.renders == 0
    {
        Ok(())
    } else {
        Err(AssertionError::new(vec![format!(
            "expected the page of the deployment without a record, actual {actual:?}"
        )]))
    }
}

#[cfg(unix)]
lets_expect! {
    expect(read_from_a_read_only_deployment("a".repeat(250), stored)) as the_read_only_long_artifact {
        let stored = Stored::Pair;
        to reads_the_complete_saved_representation { the_saved_pair }
        when the_artifact_has_no_metadata { let stored = Stored::WithoutARecord; to reads_the_legacy_representation { the_page_without_a_record } }
    }
}
