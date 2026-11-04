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

/// The `ETag` that the answers for `/page` give to a pair of the page that
/// was written over the pair that gave an earlier `ETag`.
mod revalidation {
    use super::*;
    use std::path::Path;

    /// The body that the application renders for `/page` first, as
    /// `<main>{body}</main>`, with the status `200` and `x-generation: one`.
    const FIRST: &str = "first-generation";

    /// Whether the pair of `/page` keeps its metadata record from before the
    /// request that gives the earlier `ETag` on.
    #[derive(Clone, Copy)]
    enum Record {
        Kept,
        Removed,
    }

    /// The pair that is written over the pair of the earlier `ETag`, and
    /// how.
    #[derive(Clone, Copy)]
    enum Second {
        /// The bytes of the pair, written into its files.
        SameWrittenInPlace,
        /// The bytes of the pair, in new files renamed onto its files.
        SameRenamedIntoPlace,
        /// The pair of another render of the page, whose body has the same
        /// length, written into its files; the HTML file keeps its time of
        /// modification.
        BodyOfTheSameLength,
        /// The pair of another render of the page, whose body is longer,
        /// written into its files.
        LongerBody,
        /// The HTML of the pair and its record with the status `201`,
        /// written into its files.
        OtherStatus,
        /// The HTML of the pair and its record with `x-generation: two`,
        /// written into its files.
        OtherField,
    }

    /// The answers for `/page` under the site root to which the site root of
    /// the pair was renamed, in their order: to a request of the method of
    /// the cell with `If-None-Match` and the earlier `ETag`, to a `GET` with
    /// `Range: bytes=0-3` and `If-Range` with that `ETag`, and to a `GET`
    /// with `If-None-Match` and the `ETag` of the first of these answers,
    /// each field sent when the answer that gives its `ETag` has one; and
    /// the renders of the page for them.
    #[derive(Debug, PartialEq)]
    struct Revalidation {
        conditional: StatusCode,
        same_tag: bool,
        ranged: StatusCode,
        repeated: StatusCode,
        renders: usize,
    }

    fn options(root: &Path) -> LeptosOptions {
        LeptosOptions::builder()
            .output_name("static_revalidation")
            .site_root(root.to_string_lossy().into_owned())
            .build()
    }

    async fn site(
        root: &Path,
        body: &'static str,
        renders: Arc<AtomicUsize>,
    ) -> ntex::Pipeline<
        impl ntex::Service<
            ntex::http::Request,
            Response = ntex::web::WebResponse,
            Error = ntex::web::Error,
        >,
    > {
        let app_fn = move || {
            renders.fetch_add(1, Ordering::Relaxed);
            let response = expect_context::<ResponseOptions>();
            response.set_status(StatusCode::OK);
            response.insert_header(
                header::HeaderName::from_static("x-generation"),
                header::HeaderValue::from_static("one"),
            );
            view! { <main>{body}</main> }
        };
        let routes = vec![NtexRouteListing::new(
            "/page".to_owned(),
            SsrMode::Static(StaticRoute::new()),
            [Method::Get],
            vec![],
        )];
        test::init_service(
            App::new()
                .state(options(root))
                .configure(|cfg| register_leptos_routes(cfg, routes, app_fn)),
        )
        .await
    }

    /// The status and the `ETag` of the answer of `app` to `request` for
    /// `/page`.
    async fn answer<S>(
        app: &ntex::Pipeline<S>,
        request: test::TestRequest,
    ) -> (StatusCode, Option<header::HeaderValue>)
    where
        S: ntex::Service<
                ntex::http::Request,
                Response = ntex::web::WebResponse,
                Error = ntex::web::Error,
            >,
    {
        let response = test::call_service(app, request.uri("/page").to_request()).await;
        let status = response.status();
        let tag = response.headers().get(header::ETAG).cloned();
        let _ = test::read_body(response).await;
        (status, tag)
    }

    /// The pair that a render of `/page` with `body` publishes, in a site
    /// root of its own: its HTML and its metadata record.
    async fn rendered(body: &'static str) -> (Vec<u8>, Vec<u8>) {
        let root = SiteRoot::new();
        let app = site(&root.0, body, Arc::default()).await;
        answer(&app, test::TestRequest::default()).await;
        (
            std::fs::read(root.0.join("page.html")).unwrap(),
            std::fs::read(root.0.join(".leptos-static-metadata").join("page.html")).unwrap(),
        )
    }

    /// `record` with the value at `index` of its outer array replaced by
    /// what `change` makes of it.
    fn changed(
        record: &[u8],
        index: usize,
        change: impl FnOnce(&mut serde_json::Value),
    ) -> Vec<u8> {
        let mut value: serde_json::Value = serde_json::from_slice(record).unwrap();
        change(&mut value[index]);
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_ne!(bytes, record, "fixture: the record changes");
        bytes
    }

    /// The inode, the length and the time of modification of the file at
    /// `path`.
    fn identity(path: &Path) -> (u64, u64, std::time::SystemTime) {
        let metadata = std::fs::metadata(path).unwrap();
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
        #[cfg(not(unix))]
        let inode = 0;
        (inode, metadata.len(), metadata.modified().unwrap())
    }

    /// Writes `bytes` into the file at `path`, which keeps its inode and,
    /// when `keep_time` holds, its time of modification.
    fn write_in_place(path: &Path, bytes: &[u8], keep_time: bool) {
        let modified = std::fs::metadata(path).unwrap().modified().unwrap();
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
        file.set_len(bytes.len() as u64).unwrap();
        if keep_time {
            file.set_times(std::fs::FileTimes::new().set_modified(modified))
                .unwrap();
        }
    }

    /// `request` with the field `name` carrying `tag`, when `tag` is set.
    fn carrying(
        request: test::TestRequest,
        name: header::HeaderName,
        tag: &Option<header::HeaderValue>,
    ) -> test::TestRequest {
        match tag {
            Some(tag) => request.header(name, tag.clone()),
            None => request,
        }
    }

    /// Puts `bytes` at `path` through a new file renamed onto it.
    fn rename_into_place(path: &Path, bytes: &[u8]) {
        let staged = path.with_extension("staged");
        std::fs::write(&staged, bytes).unwrap();
        std::fs::rename(&staged, path).unwrap();
    }

    fn run(method: HttpMethod, record: Record, second: Second) -> Revalidation {
        ntex::rt::System::new(
            "static-revalidation",
            leptos_ntex_unofficial::RequestRuntime::new(ntex::rt::DefaultRuntime),
        )
        .block_on(revalidate(method, record, second))
    }

    async fn revalidate(method: HttpMethod, record: Record, second: Second) -> Revalidation {
        let root = SiteRoot::new();
        let html = root.0.join("page.html");
        let stored = root.0.join(".leptos-static-metadata").join("page.html");
        {
            let app = site(&root.0, FIRST, Arc::default()).await;
            answer(&app, test::TestRequest::default()).await;
        }
        if matches!(record, Record::Removed) {
            std::fs::remove_file(&stored).unwrap();
        }
        let earlier = {
            let app = site(&root.0, FIRST, Arc::default()).await;
            answer(&app, test::TestRequest::default()).await.1
        };
        let (old_html, old_record) = (
            std::fs::read(&html).unwrap(),
            std::fs::read(&stored).unwrap_or_default(),
        );
        let (new_html, new_record) = match second {
            Second::SameWrittenInPlace | Second::SameRenamedIntoPlace => {
                (old_html.clone(), old_record.clone())
            }
            Second::BodyOfTheSameLength => rendered("other-generation").await,
            Second::LongerBody => rendered("a-longer-generation").await,
            Second::OtherStatus => (
                old_html.clone(),
                changed(&old_record, 2, |status| *status = serde_json::json!(201)),
            ),
            Second::OtherField => (
                old_html.clone(),
                changed(&old_record, 3, |fields| {
                    for field in fields.as_array_mut().unwrap() {
                        if field[0] == "x-generation" {
                            field[1] = serde_json::json!(b"two".to_vec());
                        }
                    }
                }),
            ),
        };
        match second {
            Second::BodyOfTheSameLength => assert!(
                old_html.len() == new_html.len() && old_html != new_html,
                "fixture: the HTML has another body of the same length"
            ),
            Second::LongerBody => assert!(
                old_html.len() < new_html.len(),
                "fixture: the HTML is longer"
            ),
            Second::SameWrittenInPlace
            | Second::SameRenamedIntoPlace
            | Second::OtherStatus
            | Second::OtherField => {}
        }
        let kept = matches!(record, Record::Kept);
        let pinned = identity(&html);
        match second {
            Second::SameRenamedIntoPlace => {
                if kept {
                    rename_into_place(&stored, &new_record);
                }
                rename_into_place(&html, &new_html);
            }
            Second::LongerBody => {
                if kept {
                    std::fs::write(&stored, &new_record).unwrap();
                }
                write_in_place(&html, &new_html, false);
            }
            Second::SameWrittenInPlace
            | Second::BodyOfTheSameLength
            | Second::OtherStatus
            | Second::OtherField => {
                if kept {
                    std::fs::write(&stored, &new_record).unwrap();
                }
                write_in_place(&html, &new_html, true);
                assert_eq!(
                    identity(&html),
                    pinned,
                    "fixture: the HTML file keeps its inode, its length and its time of modification"
                );
            }
        }
        // A new path keeps the pair out of what this process remembers of
        // the pair at the old one: at the old path, a read whose two file
        // identities equal those of that memory takes its parts and its tag
        // without reading the record (`verified::lookup` in
        // `src/static_routes.rs`; the section "Static routes and deployment"
        // of the README).
        let moved = SiteRoot::new();
        std::fs::remove_dir(&moved.0).unwrap();
        std::fs::rename(&root.0, &moved.0).unwrap();
        let renders = Arc::new(AtomicUsize::new(0));
        let app = site(&moved.0, FIRST, renders.clone()).await;
        let (conditional, tag) = answer(
            &app,
            carrying(
                test::TestRequest::default().method(method),
                header::IF_NONE_MATCH,
                &earlier,
            ),
        )
        .await;
        let (ranged, _) = answer(
            &app,
            carrying(
                test::TestRequest::default().header(header::RANGE, "bytes=0-3"),
                header::IF_RANGE,
                &earlier,
            ),
        )
        .await;
        let (repeated, _) = answer(
            &app,
            carrying(test::TestRequest::default(), header::IF_NONE_MATCH, &tag),
        )
        .await;
        Revalidation {
            conditional,
            same_tag: tag.is_some() && tag == earlier,
            ranged,
            repeated,
            renders: renders.load(Ordering::Relaxed),
        }
    }

    /// The [`Revalidation`] of a pair whose `ETag` is the earlier one.
    fn current() -> Revalidation {
        Revalidation {
            conditional: StatusCode::NOT_MODIFIED,
            same_tag: true,
            ranged: StatusCode::PARTIAL_CONTENT,
            repeated: StatusCode::NOT_MODIFIED,
            renders: 0,
        }
    }

    /// The [`Revalidation`] of a pair whose `ETag` is not the earlier one,
    /// with the status `status` of its record.
    fn replaced(status: StatusCode) -> Revalidation {
        Revalidation {
            conditional: status,
            same_tag: false,
            ranged: status,
            repeated: StatusCode::NOT_MODIFIED,
            renders: 0,
        }
    }

    lets_expect! {
        expect(run(method, record, second)) as the_regenerated_page_validator {
            let method = HttpMethod::GET;
            let record = Record::Kept;
            let second = Second::SameWrittenInPlace;
            to answers_the_earlier_tag_as_current { equal(current()) }
            when the_same_pair_is_renamed_into_place {
                let second = Second::SameRenamedIntoPlace;
                to answers_the_earlier_tag_as_current { equal(current()) }
            }
            when the_body_changes_and_the_html_file_keeps_its_identity {
                let second = Second::BodyOfTheSameLength;
                to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
            }
            when the_body_grows {
                let second = Second::LongerBody;
                to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
            }
            when the_status_changes {
                let second = Second::OtherStatus;
                to answers_with_another_tag { equal(replaced(StatusCode::CREATED)) }
            }
            when a_header_field_changes {
                let second = Second::OtherField;
                to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
            }
            // Without a record, nothing stores a status or a header field
            // of the page to change (`parse_static_snapshot` in
            // `src/static_routes.rs`).
            when the_metadata_record_is_removed {
                let record = Record::Removed;
                to answers_the_earlier_tag_as_current { equal(current()) }
                when the_same_pair_is_renamed_into_place {
                    let second = Second::SameRenamedIntoPlace;
                    to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                }
                when the_body_changes_and_the_html_file_keeps_its_identity {
                    let second = Second::BodyOfTheSameLength;
                    to answers_the_earlier_tag_as_current { equal(current()) }
                }
                when the_body_grows {
                    let second = Second::LongerBody;
                    to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                }
            }
            when the_conditional_request_is_head {
                let method = HttpMethod::HEAD;
                to answers_the_earlier_tag_as_current { equal(current()) }
                when the_same_pair_is_renamed_into_place {
                    let second = Second::SameRenamedIntoPlace;
                    to answers_the_earlier_tag_as_current { equal(current()) }
                }
                when the_body_changes_and_the_html_file_keeps_its_identity {
                    let second = Second::BodyOfTheSameLength;
                    to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                }
                when the_body_grows {
                    let second = Second::LongerBody;
                    to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                }
                when the_status_changes {
                    let second = Second::OtherStatus;
                    to answers_with_another_tag { equal(replaced(StatusCode::CREATED)) }
                }
                when a_header_field_changes {
                    let second = Second::OtherField;
                    to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                }
                when the_metadata_record_is_removed {
                    let record = Record::Removed;
                    to answers_the_earlier_tag_as_current { equal(current()) }
                    when the_same_pair_is_renamed_into_place {
                        let second = Second::SameRenamedIntoPlace;
                        to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                    }
                    when the_body_changes_and_the_html_file_keeps_its_identity {
                        let second = Second::BodyOfTheSameLength;
                        to answers_the_earlier_tag_as_current { equal(current()) }
                    }
                    when the_body_grows {
                        let second = Second::LongerBody;
                        to answers_with_another_tag { equal(replaced(StatusCode::OK)) }
                    }
                }
            }
        }
    }
}
