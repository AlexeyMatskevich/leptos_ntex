//! Static representation metadata at the public HTTP boundary.

mod support;

use leptos_ntex_unofficial as adapter;

use leptos::prelude::*;
use leptos_ntex_unofficial::{NtexRouteListing, ResponseOptions, register_leptos_routes};
use leptos_router::{Method, SsrMode, static_routes::StaticRoute};
use lets_expect::*;
use ntex::{
    SharedCfg,
    http::{Method as HttpMethod, StatusCode, header},
    web::{App, test},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use support::{
    http::{Call, Head},
    root::TempRoot,
    wire::{self, Framing, MemoryPeer, Version},
};

struct SiteRoot(TempRoot);
impl SiteRoot {
    fn new() -> Self {
        Self(TempRoot::new("static_metadata"))
    }
    /// A read-only deployment: files lose write permission and directories,
    /// including the metadata directory, stay traversable but immutable.
    #[cfg(unix)]
    fn make_read_only(&self) {
        fn restrict(dir: &std::path::Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    restrict(&path);
                } else {
                    support::mode::set(&path, 0o444).unwrap();
                }
            }
            support::mode::set(dir, 0o555).unwrap();
        }
        restrict(&self.0);
    }
    /// A new site root with a copy of the directories and regular files of
    /// this one.
    #[cfg(unix)]
    fn copied(&self) -> Self {
        fn copy(from: &std::path::Path, to: &std::path::Path) {
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    std::fs::create_dir(&target).unwrap();
                    copy(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), &target).unwrap();
                }
            }
        }
        let copied = Self::new();
        copy(&self.0, &copied.0);
        copied
    }
}
impl Drop for SiteRoot {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = support::mode::set(&self.0, 0o755);
            let _ = support::mode::set(self.0.join(".leptos-static-metadata"), 0o755);
        }
    }
}

/// The value of the selection [`Media::Plain`].
const PLAIN: &[u8] = b"text/plain; charset=utf-8";

/// The last value of [`Media::RepeatedLastValid`].
const XHTML: &[u8] = b"application/xhtml+xml; charset=utf-8";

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
    /// Repeated values whose last is a valid media type other than the value
    /// of [`Media::Plain`] and the first value, the page default.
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
            Self::RepeatedLastValid => &[b"text/html; charset=utf-8", XHTML],
            Self::RepeatedLastMalformed => &[b"text/plain; charset=us-ascii", MALFORMED],
        };
        values
            .iter()
            .map(|value| header::HeaderValue::from_bytes(value).unwrap())
            .collect()
    }
}

/// What the request that publishes the page asks for. It has no validator:
/// a client gets the validator of the page only from a response that
/// carries the published page.
#[derive(Clone, Copy)]
enum Publishing {
    Get,
    Head,
    Range,
}

/// What the request after the one that publishes the page asks for.
#[derive(Clone, Copy)]
enum Operation {
    Get,
    Head,
    Range,
    Conditional,
}

/// The site root that the request after the one that publishes the page
/// reads.
#[derive(Clone, Copy)]
enum Artifact {
    /// The published root, read by the application that published it.
    Complete,
    /// A copy of the published root without its lock files, read by an
    /// application of its own before any other.
    #[cfg(unix)]
    MissingLock,
    /// [`Artifact::MissingLock`] whose page holds a body that does not match
    /// its metadata.
    #[cfg(unix)]
    MismatchedBody,
    /// The published root, read by the application that published it; a
    /// read-only deployment takes every permission bit from its lock files.
    #[cfg(unix)]
    UnreadableLock,
}

#[derive(Clone, Copy)]
struct RequestCase {
    media: Media,
    publishing: Publishing,
    operation: Operation,
    status: StatusCode,
    artifact: Artifact,
    read_only: bool,
}
impl Default for RequestCase {
    fn default() -> Self {
        Self {
            media: Media::Absent,
            publishing: Publishing::Get,
            operation: Operation::Get,
            status: StatusCode::OK,
            artifact: Artifact::Complete,
            read_only: false,
        }
    }
}

/// A response as the client reads it on the wire.
#[derive(Debug)]
struct ResponseData {
    status: StatusCode,
    /// The bytes of each `Content-Type` line, in order.
    media_type: Vec<Vec<u8>>,
    repeated: Vec<String>,
    /// The body; for a response to HEAD, every byte that followed its head
    /// until the server closed the connection.
    body: Vec<u8>,
}
#[derive(Debug)]
struct Observation {
    first: ResponseData,
    second: ResponseData,
    disk_body: Option<Vec<u8>>,
    second_renders: usize,
}

fn run_case(case: RequestCase) -> Observation {
    support::runtime::run(move || observe(case))
}

/// Sends `call` with `Connection: close` over a new connection of `connect`
/// and reads the response: up to the end of the connection for HEAD, up to
/// the end that its framing defines otherwise.
async fn exchange(connect: &impl Fn() -> MemoryPeer, call: Call) -> (Head, Vec<u8>) {
    let call = call
        .header("host", "example.test")
        .header("connection", "close");
    let mut peer = connect();
    peer.send(&wire::request(
        &call,
        Version::Http11,
        Framing::ContentLength,
    ));
    if call.method == "HEAD" {
        let ended = peer.read_to_end().await;
        let head = ended
            .head
            .expect("the server answers the HEAD request before it closes the connection");
        (head, ended.after_head)
    } else {
        let response = peer.response(&call).await;
        let body = match response.body {
            wire::Body::Complete(body) => body,
            wire::Body::Forbidden => Vec::new(),
        };
        (response.head, body)
    }
}

fn response_data(head: &Head, body: Vec<u8>) -> ResponseData {
    ResponseData {
        status: StatusCode::from_u16(head.status).unwrap(),
        media_type: head
            .values("content-type")
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect(),
        repeated: head.lines("x-static-value"),
        body,
    }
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
    let connect_to = |site_root: &std::path::Path| {
        let routes = vec![NtexRouteListing::new(
            "/page".to_owned(),
            SsrMode::Static(StaticRoute::new()),
            [Method::Get],
            vec![],
        )];
        let options = LeptosOptions::builder()
            .output_name("static_metadata")
            .site_root(site_root.to_string_lossy().into_owned())
            .build();
        let app_fn = app_fn.clone();
        MemoryPeer::connector(
            SharedCfg::default(),
            App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .configure(|cfg| register_leptos_routes(cfg, routes, app_fn)),
        )
    };
    let connect = connect_to(&root.0);
    let publishing = match case.publishing {
        Publishing::Get => Call::get("/page"),
        Publishing::Head => Call::head("/page"),
        Publishing::Range => Call::get("/page").header("range", "bytes=0-8"),
    };
    let (head, body) = exchange(&connect, publishing).await;
    let validator = head.values("etag").first().map(|value| value.to_vec());
    let first = response_data(&head, body);
    let file = root.0.join("page.html");
    let disk_body = std::fs::read(&file).ok();
    #[cfg(unix)]
    let lock_files = std::fs::read_dir(&root.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "lock"))
        .collect::<Vec<_>>();
    let copied = match case.artifact {
        Artifact::Complete => None,
        #[cfg(unix)]
        Artifact::MissingLock | Artifact::MismatchedBody => {
            let copied = root.copied();
            for lock in &lock_files {
                std::fs::remove_file(copied.0.join(lock.file_name().unwrap())).unwrap();
            }
            if matches!(case.artifact, Artifact::MismatchedBody) {
                std::fs::write(copied.0.join("page.html"), b"mismatched-body").unwrap();
            }
            Some(copied)
        }
        #[cfg(unix)]
        Artifact::UnreadableLock => None,
    };
    #[cfg(unix)]
    if case.read_only {
        copied.as_ref().unwrap_or(&root).make_read_only();
        if matches!(case.artifact, Artifact::UnreadableLock) {
            for lock in &lock_files {
                support::mode::set(lock, 0o000).unwrap();
            }
        }
    }
    #[cfg(not(unix))]
    let _ = case.read_only;
    let request = match case.operation {
        Operation::Get => Call::get("/page"),
        Operation::Head => Call::head("/page"),
        Operation::Range => Call::get("/page").header("range", "bytes=0-8"),
        Operation::Conditional => Call::get("/page").header(
            "if-none-match",
            validator.expect("the response that publishes the page has an ETag"),
        ),
    };
    let connect = match &copied {
        Some(copied) => connect_to(&copied.0),
        None => connect,
    };
    let before = renders.load(Ordering::Relaxed);
    let (head, body) = exchange(&connect, request).await;
    let second = response_data(&head, body);
    Observation {
        first,
        second,
        disk_body,
        second_renders: renders.load(Ordering::Relaxed) - before,
    }
}

/// The value `text/html; charset=utf-8`. The section "Header fields" of the
/// rustdoc of `ResponseOptions` gives the responses of a static route that
/// carry it.
const PAGE_DEFAULT: &[u8] = b"text/html; charset=utf-8";

/// The text that each render of the page writes, beside its number.
const PAGE_TEXT: &str = "Привет";

/// The failures of a response with the status `status` and one
/// `Content-Type` line with the bytes `media_type`.
fn status_and_media_type(
    actual: &ResponseData,
    status: u16,
    media_type: &'static [u8],
) -> Vec<String> {
    let mut errors = Vec::new();
    if actual.status.as_u16() != status {
        errors.push(format!(
            "expected the status {status}, got {}",
            actual.status
        ));
    }
    if actual.media_type != [media_type] {
        errors.push(format!(
            "expected one Content-Type line {:?}, got {:?}",
            String::from_utf8_lossy(media_type),
            lines(&actual.media_type)
        ));
    }
    errors
}

fn lines(values: &[Vec<u8>]) -> Vec<String> {
    values
        .iter()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .collect()
}

fn verdict(errors: Vec<String>) -> AssertionResult {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(AssertionError::new(errors))
    }
}

/// The response has the status `status` and one `Content-Type` line with
/// the bytes `media_type`, and its body is the page of the render that
/// writes `revision`.
fn be_the_page(
    status: u16,
    media_type: &'static [u8],
    revision: &'static str,
) -> impl Fn(&ResponseData) -> AssertionResult {
    move |actual| {
        let mut errors = status_and_media_type(actual, status, media_type);
        let body = String::from_utf8_lossy(&actual.body);
        if !body.contains(revision) || !body.contains(PAGE_TEXT) {
            errors.push(format!(
                "expected a body with {revision:?} and {PAGE_TEXT:?}, got {body:?}"
            ));
        }
        verdict(errors)
    }
}

/// The response has the status `status` and one `Content-Type` line with
/// the bytes `media_type`, and the connection carried no byte after its
/// head.
fn describe_the_page_without_content(
    status: u16,
    media_type: &'static [u8],
) -> impl Fn(&ResponseData) -> AssertionResult {
    move |actual| {
        let mut errors = status_and_media_type(actual, status, media_type);
        if !actual.body.is_empty() {
            errors.push(format!(
                "expected no byte after the head, got {:?}",
                String::from_utf8_lossy(&actual.body)
            ));
        }
        verdict(errors)
    }
}

/// The response has one `Content-Type` line with the bytes `media_type`.
fn name_the_media_type(media_type: &'static [u8]) -> impl Fn(&ResponseData) -> AssertionResult {
    move |actual| {
        verdict(if actual.media_type == [media_type] {
            Vec::new()
        } else {
            vec![format!(
                "expected one Content-Type line {:?}, got {:?}",
                String::from_utf8_lossy(media_type),
                lines(&actual.media_type)
            )]
        })
    }
}

/// The response is a 304 with an empty body, and each of its `Content-Type`
/// lines, if it has any, has the bytes `media_type`.
fn be_not_modified_as(media_type: &'static [u8]) -> impl Fn(&ResponseData) -> AssertionResult {
    move |actual| {
        let mut errors = Vec::new();
        if actual.status != StatusCode::NOT_MODIFIED {
            errors.push(format!("expected the status 304, got {}", actual.status));
        }
        if !actual.body.is_empty() {
            errors.push(format!("expected an empty body, got {:?}", actual.body));
        }
        if actual.media_type.iter().any(|value| value != media_type) {
            errors.push(format!(
                "expected each Content-Type line to be {:?}, got {:?}",
                String::from_utf8_lossy(media_type),
                lines(&actual.media_type)
            ));
        }
        verdict(errors)
    }
}

/// The second response is a 206 with one `Content-Type` line with the bytes
/// `media_type`, and its body is the first nine bytes of the body of the
/// first response.
fn select_the_first_nine_bytes(
    media_type: &'static [u8],
) -> impl Fn(&Observation) -> AssertionResult {
    move |actual| {
        let mut errors = status_and_media_type(&actual.second, 206, media_type);
        if actual.first.body.get(..9) != Some(actual.second.body.as_slice()) {
            errors.push(format!(
                "expected the first nine bytes of {:?}, got {:?}",
                String::from_utf8_lossy(&actual.first.body),
                String::from_utf8_lossy(&actual.second.body)
            ));
        }
        verdict(errors)
    }
}

lets_expect! {
    // For the HTTP client of a page of a static route: each response that
    // carries the page, a part of it or its description names its media
    // type by the section "Header fields" of the rustdoc of
    // `ResponseOptions`.
    expect(run_case(case)) as the_static_response_media_type {
        let media = Media::Absent;
        let publishing = Publishing::Get;
        let operation = Operation::Get;
        let status = StatusCode::OK;
        let case = RequestCase { media, publishing, operation, status, ..Default::default() };
        to uses_the_page_default {
            have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
            have(second) be_the_page(200, PAGE_DEFAULT, "revision:1")
        }
        when the_media_type_is_another_valid_type {
            let media = Media::Plain;
            to preserves_the_selected_media_type {
                have(first) be_the_page(200, PLAIN, "revision:1"),
                have(second) be_the_page(200, PLAIN, "revision:1")
            }
        }
        when the_media_type_is_malformed {
            let media = Media::Malformed;
            to ignores_the_selection_for_the_page_default {
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(200, PAGE_DEFAULT, "revision:1")
            }
        }
        when the_media_type_is_not_utf8 {
            let media = Media::NonUtf8;
            to ignores_the_selection_for_the_page_default {
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(200, PAGE_DEFAULT, "revision:1")
            }
        }
        when the_media_type_has_repeated_values {
            let media = Media::RepeatedLastValid;
            to uses_the_last_selected_media_type {
                have(first) be_the_page(200, XHTML, "revision:1"),
                have(second) be_the_page(200, XHTML, "revision:1")
            }
        }
        when the_last_repeated_media_type_is_malformed {
            let media = Media::RepeatedLastMalformed;
            to ignores_the_selection_for_the_page_default {
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(200, PAGE_DEFAULT, "revision:1")
            }
        }
        when the_request_is_head {
            let operation = Operation::Head;
            to uses_the_page_default_for_the_representation_metadata {
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                have(second) describe_the_page_without_content(200, PAGE_DEFAULT)
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type {
                    have(first) be_the_page(200, PLAIN, "revision:1"),
                    have(second) describe_the_page_without_content(200, PLAIN)
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(200, PAGE_DEFAULT)
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(200, PAGE_DEFAULT)
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type {
                    have(first) be_the_page(200, XHTML, "revision:1"),
                    have(second) describe_the_page_without_content(200, XHTML)
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(200, PAGE_DEFAULT)
                }
            }
        }
        when the_request_selects_a_byte_range {
            let operation = Operation::Range;
            to uses_the_page_default_for_the_selected_bytes {
                select_the_first_nine_bytes(PAGE_DEFAULT),
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1")
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type {
                    select_the_first_nine_bytes(PLAIN),
                    have(first) be_the_page(200, PLAIN, "revision:1")
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default {
                    select_the_first_nine_bytes(PAGE_DEFAULT),
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default {
                    select_the_first_nine_bytes(PAGE_DEFAULT),
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type {
                    select_the_first_nine_bytes(XHTML),
                    have(first) be_the_page(200, XHTML, "revision:1")
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default {
                    select_the_first_nine_bytes(PAGE_DEFAULT),
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1")
                }
            }
        }
        when the_request_validator_matches {
            let operation = Operation::Conditional;
            to uses_the_page_default_for_the_validated_representation {
                have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                have(second) be_not_modified_as(PAGE_DEFAULT)
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type {
                    have(first) be_the_page(200, PLAIN, "revision:1"),
                    have(second) be_not_modified_as(PLAIN)
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) be_not_modified_as(PAGE_DEFAULT)
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) be_not_modified_as(PAGE_DEFAULT)
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type {
                    have(first) be_the_page(200, XHTML, "revision:1"),
                    have(second) be_not_modified_as(XHTML)
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(200, PAGE_DEFAULT, "revision:1"),
                    have(second) be_not_modified_as(PAGE_DEFAULT)
                }
            }
        }
        when the_request_that_publishes_the_page_is_head {
            let publishing = Publishing::Head;
            let media = Media::Plain;
            to gives_the_selected_media_type_without_content {
                have(first) describe_the_page_without_content(200, PLAIN)
            }
        }
        // Whether the request that renders the page reads its Range is not
        // stated; the media type is.
        when the_request_that_publishes_the_page_selects_a_byte_range {
            let publishing = Publishing::Range;
            let media = Media::Plain;
            to gives_the_selected_media_type { have(first) name_the_media_type(PLAIN) }
        }
        when the_render_set_another_success_status {
            let status = StatusCode::CREATED;
            to uses_the_page_default {
                have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(201, PAGE_DEFAULT, "revision:1")
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type {
                    have(first) be_the_page(201, PLAIN, "revision:1"),
                    have(second) be_the_page(201, PLAIN, "revision:1")
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(201, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(201, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type {
                    have(first) be_the_page(201, XHTML, "revision:1"),
                    have(second) be_the_page(201, XHTML, "revision:1")
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(201, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_request_is_head {
                let operation = Operation::Head;
                to uses_the_page_default_for_the_representation_metadata {
                    have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(201, PAGE_DEFAULT)
                }
            }
            when the_request_validator_matches {
                let operation = Operation::Conditional;
                to uses_the_page_default_for_the_validated_representation {
                    have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                    have(second) be_not_modified_as(PAGE_DEFAULT)
                }
                when the_media_type_is_another_valid_type {
                    let media = Media::Plain;
                    to preserves_the_selected_media_type {
                        have(first) be_the_page(201, PLAIN, "revision:1"),
                        have(second) be_not_modified_as(PLAIN)
                    }
                }
                when the_media_type_is_malformed {
                    let media = Media::Malformed;
                    to ignores_the_selection_for_the_page_default {
                        have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                        have(second) be_not_modified_as(PAGE_DEFAULT)
                    }
                }
                when the_media_type_is_not_utf8 {
                    let media = Media::NonUtf8;
                    to ignores_the_selection_for_the_page_default {
                        have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                        have(second) be_not_modified_as(PAGE_DEFAULT)
                    }
                }
                when the_media_type_has_repeated_values {
                    let media = Media::RepeatedLastValid;
                    to uses_the_last_selected_media_type {
                        have(first) be_the_page(201, XHTML, "revision:1"),
                        have(second) be_not_modified_as(XHTML)
                    }
                }
                when the_last_repeated_media_type_is_malformed {
                    let media = Media::RepeatedLastMalformed;
                    to ignores_the_selection_for_the_page_default {
                        have(first) be_the_page(201, PAGE_DEFAULT, "revision:1"),
                        have(second) be_not_modified_as(PAGE_DEFAULT)
                    }
                }
            }
            // A Range is read only from the status 200.
        }
        when the_render_set_a_redirection_status {
            let status = StatusCode::FOUND;
            to uses_the_page_default {
                have(first) be_the_page(302, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(302, PAGE_DEFAULT, "revision:1")
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_selected_media_type {
                    have(first) be_the_page(302, PLAIN, "revision:1"),
                    have(second) be_the_page(302, PLAIN, "revision:1")
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(302, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(302, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(302, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(302, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to uses_the_last_selected_media_type {
                    have(first) be_the_page(302, XHTML, "revision:1"),
                    have(second) be_the_page(302, XHTML, "revision:1")
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to ignores_the_selection_for_the_page_default {
                    have(first) be_the_page(302, PAGE_DEFAULT, "revision:1"),
                    have(second) be_the_page(302, PAGE_DEFAULT, "revision:1")
                }
            }
            when the_request_is_head {
                let operation = Operation::Head;
                to uses_the_page_default_for_the_representation_metadata {
                    have(first) be_the_page(302, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(302, PAGE_DEFAULT)
                }
            }
            // A Range or a validator gets a 3xx without content, which has
            // no media type.
        }
        when the_render_is_an_inline_error {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            to uses_the_page_default_for_the_error_page {
                have(first) be_the_page(422, PAGE_DEFAULT, "revision:1"),
                have(second) be_the_page(422, PAGE_DEFAULT, "revision:2")
            }
            when the_media_type_is_another_valid_type {
                let media = Media::Plain;
                to preserves_the_application_media_type {
                    have(first) be_the_page(422, PLAIN, "revision:1"),
                    have(second) be_the_page(422, PLAIN, "revision:2")
                }
            }
            when the_media_type_is_malformed {
                let media = Media::Malformed;
                to sends_the_application_value_as_it_is {
                    have(first) be_the_page(422, MALFORMED, "revision:1"),
                    have(second) be_the_page(422, MALFORMED, "revision:2")
                }
            }
            when the_media_type_is_not_utf8 {
                let media = Media::NonUtf8;
                to sends_the_application_value_as_it_is {
                    have(first) be_the_page(422, NOT_UTF8, "revision:1"),
                    have(second) be_the_page(422, NOT_UTF8, "revision:2")
                }
            }
            when the_media_type_has_repeated_values {
                let media = Media::RepeatedLastValid;
                to sends_the_last_application_value {
                    have(first) be_the_page(422, XHTML, "revision:1"),
                    have(second) be_the_page(422, XHTML, "revision:2")
                }
            }
            when the_last_repeated_media_type_is_malformed {
                let media = Media::RepeatedLastMalformed;
                to sends_the_last_application_value {
                    have(first) be_the_page(422, MALFORMED, "revision:1"),
                    have(second) be_the_page(422, MALFORMED, "revision:2")
                }
            }
            when the_request_is_head {
                let operation = Operation::Head;
                to uses_the_page_default_for_the_error_page {
                    have(first) be_the_page(422, PAGE_DEFAULT, "revision:1"),
                    have(second) describe_the_page_without_content(422, PAGE_DEFAULT)
                }
            }
            // A render with an error status is not published, so there is
            // no stored page whose Range or validator a request could read.
        }
        // The statuses 204, 205 and 304 and 1xx give no content to name
        // (src/entry/reply_specs.rs); a stored page without its metadata
        // takes the media type of its name (src/tests/static_routes.rs).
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
            // The read of the request that published the page keeps the lock
            // file open, and its descriptor keeps the access of its open.
            when the_existing_lock_is_made_unreadable_after_a_read_of_the_page {
                let artifact = Artifact::UnreadableLock;
                to serves_the_persisted_representation_under_the_kept_lock_file { serve_snapshot }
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
    ) -> ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError> {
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
                .with_config(ntex::web::WebAppConfig::new().set_value(options(root)))
                .configure(|cfg| register_leptos_routes(cfg, routes, app_fn)),
        )
        .await
    }

    /// The status and the `ETag` of the answer of `app` to `request` for
    /// `/page`.
    async fn answer(
        app: &ntex::Pipeline<ntex::http::Request, ntex::http::Response, ntex::web::WebError>,
        request: test::TestRequest,
    ) -> (StatusCode, Tag) {
        let response = test::call_service(app, request.uri("/page").to_request()).await;
        let status = response.status();
        let tag = Tag {
            carried: response.headers().get(header::ETAG).cloned(),
            field: support::http::field(response.headers(), header::ETAG),
        };
        let _ = test::read_body(response).await;
        (status, tag)
    }

    /// The `ETag` of an answer: the value that a next request carries, and
    /// the field as `support::http::field` reads it.
    struct Tag {
        carried: Option<header::HeaderValue>,
        field: Option<String>,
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
        crate::support::runtime::run(move || revalidate(method, record, second))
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
        // the pair at the old one; `verified::Memo::lookup` in
        // `src/static_routes.rs` gives which reads take the parts and the tag
        // that it remembers without reading the record.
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
                &earlier.carried,
            ),
        )
        .await;
        let (ranged, _) = answer(
            &app,
            carrying(
                test::TestRequest::default().header(header::RANGE, "bytes=0-3"),
                header::IF_RANGE,
                &earlier.carried,
            ),
        )
        .await;
        let (repeated, _) = answer(
            &app,
            carrying(
                test::TestRequest::default(),
                header::IF_NONE_MATCH,
                &tag.carried,
            ),
        )
        .await;
        Revalidation {
            conditional,
            same_tag: tag.field.is_some() && tag.field == earlier.field,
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
