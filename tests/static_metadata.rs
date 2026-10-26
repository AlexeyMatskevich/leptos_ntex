//! Static representation metadata at the public HTTP boundary.

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexRouteListing, ResponseOptions, register_leptos_routes};
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::{
    http::{Method as HttpMethod, StatusCode, header},
    web::{App, test},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct SiteRoot(PathBuf);
impl SiteRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "leptos_static_metadata_{}_{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create metadata fixture: {error}"),
            }
        }
    }
    /// A read-only deployment: files lose write permission and directories,
    /// including the metadata directory, stay traversable but immutable.
    #[cfg(unix)]
    fn make_read_only(&self) {
        use std::os::unix::fs::PermissionsExt;
        fn restrict(dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    restrict(&path);
                } else {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))
                        .unwrap();
                }
            }
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        restrict(&self.0);
    }
}
impl Drop for SiteRoot {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::set_permissions(
                self.0.join(".leptos-static-metadata"),
                std::fs::Permissions::from_mode(0o755),
            );
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The value of the selection [`Media::Plain`].
const PLAIN: &[u8] = b"text/plain; charset=utf-8";

/// The value of the selection [`Media::Malformed`], and the last value of
/// [`Media::RepeatedLastMalformed`].
const MALFORMED: &[u8] = b"not-a-media-type";

/// The value of the selection [`Media::NonUtf8`].
const NOT_UTF8: &[u8] = b"\xff";

#[derive(Clone, Copy)]
enum Media {
    Absent,
    /// A valid media type other than each media type that the section
    /// "Header fields" of the rustdoc of `ResponseOptions` gives a page of a
    /// static route for which the application selected none.
    Plain,
    Malformed,
    NonUtf8,
    /// Repeated values whose last, the value of [`Media::Plain`], is valid.
    RepeatedLastValid,
    RepeatedLastMalformed,
}
impl Media {
    fn values(self) -> Vec<header::HeaderValue> {
        let values: &[&'static [u8]] = match self {
            Self::Absent => &[],
            Self::Plain => &[PLAIN],
            Self::Malformed => &[MALFORMED],
            Self::NonUtf8 => &[NOT_UTF8],
            Self::RepeatedLastValid => &[b"text/html; charset=utf-8", PLAIN],
            Self::RepeatedLastMalformed => &[b"text/plain; charset=us-ascii", MALFORMED],
        };
        values
            .iter()
            .map(|value| header::HeaderValue::from_bytes(value).unwrap())
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Get,
    Head,
    Range,
    Conditional,
}

#[derive(Clone, Copy)]
enum Artifact {
    Complete,
    #[cfg(unix)]
    MissingLock,
    #[cfg(unix)]
    MismatchedBody,
    #[cfg(unix)]
    UnreadableLock,
}

#[derive(Clone, Copy)]
struct RequestCase {
    media: Media,
    operation: Operation,
    status: StatusCode,
    artifact: Artifact,
    read_only: bool,
}
impl Default for RequestCase {
    fn default() -> Self {
        Self {
            media: Media::Absent,
            operation: Operation::Get,
            status: StatusCode::OK,
            artifact: Artifact::Complete,
            read_only: false,
        }
    }
}

#[derive(Debug)]
struct ResponseData {
    status: StatusCode,
    media_type: Vec<header::HeaderValue>,
    repeated: Vec<String>,
    body: Vec<u8>,
}
#[derive(Debug)]
struct Observation {
    first: ResponseData,
    second: ResponseData,
    disk_body: Option<Vec<u8>>,
    second_renders: usize,
    write_denied: bool,
}

fn run_case(case: RequestCase) -> Observation {
    ntex::rt::System::new(
        "static-metadata-contract",
        leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
    )
    .block_on(observe(case))
}

async fn observe(case: RequestCase) -> Observation {
    let root = SiteRoot::new();
    let renders = Arc::new(AtomicUsize::new(0));
    let app_fn = {
        let renders = renders.clone();
        move || {
            let revision = renders.fetch_add(1, Ordering::Relaxed) + 1;
            let response = expect_context::<ResponseOptions>();
            response.set_status(case.status);
            for value in case.media.values() {
                response.append_header(header::CONTENT_TYPE, value);
            }
            response.append_header(
                header::HeaderName::from_static("x-static-value"),
                header::HeaderValue::from_static("first"),
            );
            response.append_header(
                header::HeaderName::from_static("x-static-value"),
                header::HeaderValue::from_static("second"),
            );
            view! { <main>{format!("revision:{revision}; Привет")}</main> }
        }
    };
    let routes = vec![NtexRouteListing::new(
        "/page".to_owned(),
        SsrMode::Static(StaticRoute::new()),
        [Method::Get],
        vec![],
    )];
    let options = LeptosOptions::builder()
        .output_name("static_metadata")
        .site_root(root.0.to_string_lossy().into_owned())
        .build();
    let app = test::init_service(
        App::new()
            .state(options)
            .configure(|cfg| register_leptos_routes(cfg, routes, app_fn)),
    )
    .await;
    let response =
        test::call_service(&app, test::TestRequest::with_uri("/page").to_request()).await;
    let validator = response.headers().get(header::ETAG).cloned();
    let first = ResponseData {
        status: response.status(),
        media_type: response
            .headers()
            .get_all(header::CONTENT_TYPE)
            .cloned()
            .collect(),
        repeated: response
            .headers()
            .get_all("x-static-value")
            .map(|v| v.to_str().unwrap().to_owned())
            .collect(),
        body: test::read_body(response).await.to_vec(),
    };
    let file = root.0.join("page.html");
    let disk_body = std::fs::read(&file).ok();
    #[cfg(unix)]
    let lock_files = std::fs::read_dir(&root.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "lock"))
        .collect::<Vec<_>>();
    match case.artifact {
        Artifact::Complete => {}
        #[cfg(unix)]
        Artifact::MissingLock | Artifact::MismatchedBody => {
            for lock in &lock_files {
                std::fs::remove_file(lock).unwrap();
            }
            if matches!(case.artifact, Artifact::MismatchedBody) {
                std::fs::write(&file, b"mismatched-body").unwrap();
            }
        }
        #[cfg(unix)]
        Artifact::UnreadableLock => {}
    }
    let mut write_denied = false;
    #[cfg(unix)]
    if case.read_only {
        root.make_read_only();
        if matches!(case.artifact, Artifact::UnreadableLock) {
            use std::os::unix::fs::PermissionsExt;
            for lock in &lock_files {
                std::fs::set_permissions(lock, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
        }
        write_denied = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.0.join("write-probe"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
    }
    #[cfg(not(unix))]
    let _ = (&mut write_denied, case.read_only);
    let mut request = test::TestRequest::with_uri("/page");
    request = match case.operation {
        Operation::Get => request,
        Operation::Head => request.method(HttpMethod::HEAD),
        Operation::Range => request.header(header::RANGE, "bytes=0-8"),
        Operation::Conditional => request.header(
            header::IF_NONE_MATCH,
            validator.expect("the successful fixture has an ETag"),
        ),
    };
    let before = renders.load(Ordering::Relaxed);
    let response = test::call_service(&app, request.to_request()).await;
    let second = ResponseData {
        status: response.status(),
        media_type: response
            .headers()
            .get_all(header::CONTENT_TYPE)
            .cloned()
            .collect(),
        repeated: response
            .headers()
            .get_all("x-static-value")
            .map(|v| v.to_str().unwrap().to_owned())
            .collect(),
        body: test::read_body(response).await.to_vec(),
    };
    Observation {
        first,
        second,
        disk_body,
        second_renders: renders.load(Ordering::Relaxed) - before,
        write_denied,
    }
}

#[derive(Clone, Copy)]
enum BodyOutcome {
    Complete,
    Head,
    Range,
    NotModified,
    InlineError,
}

/// The value `text/html; charset=utf-8`. The section "Header fields" of the
/// rustdoc of `ResponseOptions` gives the responses of a static route that
/// carry it.
const PAGE_DEFAULT: &[u8] = b"text/html; charset=utf-8";

/// The assertion that both responses for `/page` carry `expected` as their
/// one `Content-Type`, that the render set `status` and that the second
/// response answers as `outcome` says.
fn have_media_response(
    expected: &'static [u8],
    status: StatusCode,
    outcome: BodyOutcome,
) -> impl Fn(&Observation) -> AssertionResult {
    move |actual| {
        let initial_status = status;
        let final_status = match outcome {
            BodyOutcome::Range => StatusCode::PARTIAL_CONTENT,
            BodyOutcome::NotModified => StatusCode::NOT_MODIFIED,
            _ => initial_status,
        };
        let body_ok = match outcome {
            BodyOutcome::Complete => actual.second.body == actual.first.body,
            BodyOutcome::Head => true, // Internal response body does not prove wire HEAD behavior.
            BodyOutcome::Range => actual.first.body.get(..9) == Some(actual.second.body.as_slice()),
            BodyOutcome::NotModified => actual.second.body.is_empty(),
            BodyOutcome::InlineError => actual.disk_body.is_none() && actual.second_renders == 1,
        };
        let persisted_ok = matches!(outcome, BodyOutcome::InlineError)
            || actual.disk_body.as_ref() == Some(&actual.first.body);
        if actual.first.status == initial_status
            && actual.second.status == final_status
            && actual.first.media_type == [expected]
            && actual.second.media_type == [expected]
            && body_ok
            && persisted_ok
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected Content-Type {:?}, statuses {initial_status}/{final_status}, consistent selected body; actual {actual:?}",
                String::from_utf8_lossy(expected)
            )]))
        }
    }
}

lets_expect! {
    expect(run_case(case)) as the_static_response_media_type {
        let media = Media::Absent;
        let operation = Operation::Get;
        let status = StatusCode::OK;
        let case = RequestCase { media, operation, status, ..Default::default() };
        to uses_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
        when the_media_type_is_another_valid_type {
            let media = Media::Plain;
            to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
        }
        when the_media_type_is_malformed {
            let media = Media::Malformed;
            to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
        }
        when the_media_type_is_not_utf8 {
            let media = Media::NonUtf8;
            to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
        }
        when the_media_type_has_repeated_values {
            let media = Media::RepeatedLastValid;
            to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
        }
        when the_last_repeated_media_type_is_malformed {
            let media = Media::RepeatedLastMalformed;
            to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
        }
        when the_request_is_head {
            let operation = Operation::Head;
            to uses_the_page_default_for_the_representation_metadata { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Head) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Head) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Head) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Head) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Head) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Head) }
            }
        }
        when the_request_selects_a_byte_range {
            let operation = Operation::Range;
            to uses_the_page_default_for_the_selected_bytes { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Range) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Range) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Range) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Range) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Range) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Range) }
            }
        }
        when the_request_validator_matches {
            let operation = Operation::Conditional;
            to uses_the_page_default_for_the_validated_representation { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::NotModified) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::NotModified) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
            }
        }
        when the_render_set_another_success_status {
            let status = StatusCode::CREATED;
            to uses_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
            when the_request_validator_matches {
                let operation = Operation::Conditional;
                to uses_the_page_default_for_the_validated_representation { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
                when the_media_type_is_another_valid_type {
                    let media = Media::Plain;
                    to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::NotModified) }
                }
                when the_media_type_is_malformed {
                    let media = Media::Malformed;
                    to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
                }
                when the_media_type_is_not_utf8 {
                    let media = Media::NonUtf8;
                    to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
                }
                when the_media_type_has_repeated_values {
                    let media = Media::RepeatedLastValid;
                    to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::NotModified) }
                }
                when the_last_repeated_media_type_is_malformed {
                    let media = Media::RepeatedLastMalformed;
                    to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::NotModified) }
                }
            }
        }
        when the_render_set_a_redirection_status {
            let status = StatusCode::FOUND;
            to uses_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type { have_media_response(PLAIN, status, BodyOutcome::Complete) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default { have_media_response(PAGE_DEFAULT, status, BodyOutcome::Complete) }
            }
        }
        when the_render_is_an_inline_error {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            to uses_the_page_default_for_the_error_page { have_media_response(PAGE_DEFAULT, status, BodyOutcome::InlineError) }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_application_media_type { have_media_response(PLAIN, status, BodyOutcome::InlineError) }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to sends_the_application_value_as_it_is { have_media_response(MALFORMED, status, BodyOutcome::InlineError) }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to sends_the_application_value_as_it_is { have_media_response(NOT_UTF8, status, BodyOutcome::InlineError) }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to sends_the_last_application_value { have_media_response(PLAIN, status, BodyOutcome::InlineError) }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to sends_the_last_application_value { have_media_response(MALFORMED, status, BodyOutcome::InlineError) }
            }
        }
    }
}

#[cfg(unix)]
mod read_only {
    use super::*;

    fn serve_snapshot(actual: &Observation) -> AssertionResult {
        if actual.second.status == StatusCode::CREATED
            && actual.second.media_type == [PLAIN]
            && actual.second.repeated == ["first", "second"]
            && actual.second.body == actual.first.body
            && actual.disk_body.as_ref() == Some(&actual.first.body)
            && actual.second_renders == 0
            && actual.write_denied
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected persisted status201/media/repeated headers/body without render under read-only permissions; actual {actual:?}"
            )]))
        }
    }

    fn reject_snapshot(actual: &Observation) -> AssertionResult {
        if actual.second.status == StatusCode::INTERNAL_SERVER_ERROR
            && actual.second.body.is_empty()
            && actual.write_denied
        {
            Ok(())
        } else {
            Err(AssertionError::new(vec![format!(
                "expected rejection without a shared snapshot body under read-only permissions; actual {actual:?}"
            )]))
        }
    }

    lets_expect! {
        expect(run_case(case)) as a_read_only_static_deployment {
            let artifact = Artifact::MissingLock;
            let case = RequestCase { media: Media::Plain, status: StatusCode::CREATED, artifact, read_only: true, ..Default::default() };
            to serves_the_persisted_representation_without_rendering { serve_snapshot }
            when the_html_does_not_match_its_metadata {
                let artifact = Artifact::MismatchedBody;
                to rejects_the_inconsistent_representation { reject_snapshot }
            }
            when the_existing_lock_is_unreadable {
                let artifact = Artifact::UnreadableLock;
                to does_not_bypass_coordination_permissions { reject_snapshot }
            }
        }
    }
}
