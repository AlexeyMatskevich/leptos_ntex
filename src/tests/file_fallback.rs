// What an HTTP client that asks a route of the adapter that serves stored
// files for a file of the site gets: the representation of the file that
// the path names, by the conditions, the range and the codings of the request.
use super::*;
use lets_expect::lets_expect;
use ntex::{
    http::{
        HeaderMap, Method as HttpMethod, StatusCode,
        body::{BodySize, MessageBody},
        header,
    },
    web::{App as NtexApp, test},
};

/// The values of the lines of one field, in order, each read from its bytes
/// lossily and joined by a line feed, or `None` without a line.
fn joined<'a>(values: impl IntoIterator<Item = &'a [u8]>) -> Option<String> {
    let lines: Vec<String> = values
        .into_iter()
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The lines of the field `name` of `headers`, [`joined`].
fn field(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    joined(headers.get_all(name).map(|value| value.as_bytes()))
}

/// The members of every line of `Vary` of `headers`, in order, each read
/// from its bytes lossily.
fn vary_members(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::VARY)
        .flat_map(|value| {
            String::from_utf8_lossy(value.as_bytes())
                .split(',')
                .map(|member| member.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[derive(Debug)]
struct FileObservation {
    status: StatusCode,
    body: String,
    content_type: Option<String>,
    encoding: Option<String>,
    vary: Vec<String>,
    context: Option<String>,
    cookies: Vec<String>,
    content_range: Option<String>,
    content_disposition: Option<String>,
}

#[derive(Clone)]
struct FileRequest {
    uri: String,
    method: HttpMethod,
    headers: Vec<(&'static str, &'static str)>,
    context: bool,
    /// The status that the context of the file fallback sets, when it sets
    /// one.
    set_status: Option<StatusCode>,
    /// The values of `Content-Type` that the context of the file fallback
    /// appends, in order.
    set_content_type: &'static [&'static [u8]],
    /// Whether the application mounts the package scope of `assets` in
    /// place of the file fallback.
    package: bool,
}

impl Default for FileRequest {
    fn default() -> Self {
        Self {
            uri: "/hello.txt".into(),
            method: HttpMethod::GET,
            headers: Vec::new(),
            context: false,
            set_status: None,
            set_content_type: &[],
            package: false,
        }
    }
}

/// The status of the default services of the applications of
/// [`file_request`] and [`named_file_response`], which the services of the
/// adapter that they mount do not answer with.
const UNTAKEN: StatusCode = StatusCode::MISDIRECTED_REQUEST;

/// The default service of the applications of [`file_request`] and
/// [`named_file_response`] and of their package scope.
async fn untaken() -> ntex::web::HttpResponse {
    ntex::web::HttpResponse::builder(UNTAKEN).build()
}

/// The package scope of `options`, whose default service is [`untaken`].
fn package_scope(
    options: &LeptosOptions,
) -> ntex::web::ScopeServices<(), (), (), ntex::service::Identity, ntex::web::stack::Filter<(), ()>>
{
    crate::site_pkg_dir_service::<(), ()>(options).default_service(ntex::web::to(untaken))
}

async fn file_request(request: FileRequest) -> FileObservation {
    let parent = crate::tests::support::root::TempRoot::new("file_contract");
    let root = parent.join("public");
    std::fs::create_dir_all(root.join("assets/css")).unwrap();
    std::fs::create_dir_all(root.join(".well-known/acme-challenge")).unwrap();
    std::fs::create_dir_all(root.join("subdir")).unwrap();
    std::fs::write(root.join("hello.txt"), "world!").unwrap();
    // `hello.txt` was last modified at `Sun, 06 Nov 1994 08:49:37 GMT`, the
    // date that the requests of the specs below compare it with.
    std::fs::File::open(root.join("hello.txt"))
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(784_111_777)),
        )
        .unwrap();
    std::fs::write(root.join("empty.txt"), "").unwrap();
    // `fraction.txt` was last modified half a second after the date of
    // `hello.txt`, which is also the date of its `Last-Modified`.
    std::fs::write(root.join("fraction.txt"), "world!").unwrap();
    std::fs::File::open(root.join("fraction.txt"))
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(
            std::time::UNIX_EPOCH + std::time::Duration::new(784_111_777, 500_000_000),
        ))
        .unwrap();
    std::fs::write(root.join("assets/css/app.css"), "body{color:red}").unwrap();
    std::fs::write(root.join(".well-known/acme-challenge/token"), "acme-proof").unwrap();
    std::fs::write(root.join(".env"), "SECRET").unwrap();
    std::fs::write(root.join("subdir/.env"), "SECRET").unwrap();
    std::fs::write(root.join("\u{200C}.env"), "SECRET").unwrap();
    std::fs::write(root.join("assets/\u{FEFF}.env"), "SECRET").unwrap();
    std::fs::write(parent.join("secret.txt"), "SECRET").unwrap();
    std::fs::write(root.join("app.js"), "console.log('plain');").unwrap();
    std::fs::write(root.join("app.js.br"), "br-bytes").unwrap();
    std::fs::write(root.join("app.js.gz"), "gzip-bytes").unwrap();
    std::fs::write(root.join("brotli-only.js"), "console.log('brotli only');").unwrap();
    std::fs::write(root.join("brotli-only.js.br"), "brotli-only-br-bytes").unwrap();
    #[cfg(all(test, unix))]
    std::os::unix::fs::symlink(parent.join("secret.txt"), root.join("escape.txt")).unwrap();
    let options = LeptosOptions::builder()
        .output_name("file_contract")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let add_context = request.context;
    let set_status = request.set_status;
    let set_content_type = request.set_content_type;
    let fallback = crate::file_and_error_handler_with_context(
        move || {
            if let Some(status) = set_status {
                use_context::<crate::ResponseOptions>()
                    .unwrap()
                    .set_status(status);
            }
            for content_type in set_content_type {
                use_context::<crate::ResponseOptions>()
                    .unwrap()
                    .append_header(
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_bytes(content_type).unwrap(),
                    );
            }
            if add_context {
                let response_options = use_context::<crate::ResponseOptions>().unwrap();
                response_options.append_header(
                    header::SET_COOKIE,
                    header::HeaderValue::from_static("session=one; HttpOnly"),
                );
                response_options.append_header(
                    header::SET_COOKIE,
                    header::HeaderValue::from_static("csrf=two; SameSite=Lax"),
                );
                use_context::<crate::ResponseOptions>()
                    .unwrap()
                    .insert_header(
                        header::HeaderName::from_static("x-context"),
                        header::HeaderValue::from_static("yes"),
                    );
            }
        },
        |_: LeptosOptions| view! { <h1>"Not Found Shell"</h1> },
    );
    let app = NtexApp::new()
        .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
        .default_service(ntex::web::to(untaken));
    let app = if request.package {
        app.service(package_scope(
            &LeptosOptions::builder()
                .output_name("file_contract_pkg")
                .site_root(root.to_string_lossy().into_owned())
                .site_pkg_dir("assets")
                .build(),
        ))
    } else {
        app.route("/{tail}*", fallback)
    };
    let app = test::init_service(app).await;
    // The package scope fixture has the same bytes, so only the public
    // serving boundary changes in its context.
    if request.package {
        std::fs::write(root.join("assets/app.js"), "console.log('plain');").unwrap();
        std::fs::write(root.join("assets/app.js.br"), "br-bytes").unwrap();
        std::fs::write(root.join("assets/app.js.gz"), "gzip-bytes").unwrap();
    }
    let mut req = test::TestRequest::with_uri(&request.uri).method(request.method);
    for (name, value) in request.headers {
        req = req.header(name, value);
    }
    let response = test::call_service(&app, req.to_request()).await;
    let value = |name| field(response.headers(), name);
    let cookies = response
        .headers()
        .get_all(header::SET_COOKIE)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect();
    let status = response.status();
    let content_type = value(header::CONTENT_TYPE);
    let encoding = value(header::CONTENT_ENCODING);
    let content_range = value(header::CONTENT_RANGE);
    let content_disposition = value(header::CONTENT_DISPOSITION);
    let context = value(header::HeaderName::from_static("x-context"));
    let vary = vary_members(response.headers())
        .into_iter()
        .map(|member| member.to_ascii_lowercase())
        .collect();
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    FileObservation {
        status,
        body,
        content_type,
        encoding,
        vary,
        context,
        cookies,
        content_range,
        content_disposition,
    }
}

fn negotiated_request(encodings: &'static str, package: bool) -> FileRequest {
    FileRequest {
        uri: if package { "/assets/app.js" } else { "/app.js" }.into(),
        headers: vec![("accept-encoding", encodings)],
        package,
        ..Default::default()
    }
}

fn contains_text(expected: &'static str) -> impl Fn(&String) -> lets_expect::AssertionResult {
    move |actual| {
        if actual.contains(expected) {
            Ok(())
        } else {
            Err(lets_expect::AssertionError {
                message: vec![format!(
                    "Expected body to contain {expected:?}, received {actual:?}"
                )],
            })
        }
    }
}

fn excludes_text(expected: &'static str) -> impl Fn(&String) -> lets_expect::AssertionResult {
    move |actual| {
        if !actual.contains(expected) {
            Ok(())
        } else {
            Err(lets_expect::AssertionError {
                message: vec![format!(
                    "Expected body without {expected:?}, received {actual:?}"
                )],
            })
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_fallback_response {
        let request = FileRequest::default();
        to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
        to reports_the_file_mime { have(content_type) equal(Some("text/plain".to_owned())) }
        when the_method_is_head {
            let request = FileRequest { method: HttpMethod::HEAD, ..Default::default() };
            to preserves_get_status_and_mime { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }
        when additional_context_sets_a_header {
            let request = FileRequest { context: true, ..Default::default() };
            to applies_the_header_on_a_file_hit { have(context) equal(Some("yes".to_owned())) }
        }
        when the_target_is_missing {
            let request = FileRequest { uri: "/missing".into(), ..Default::default() };
            to renders_the_404_shell { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell") }
            when the_method_is_head {
                let request = FileRequest { uri: "/missing".into(), method: HttpMethod::HEAD, ..Default::default() };
                to preserves_the_404_mime { have(status) equal(StatusCode::NOT_FOUND), have(content_type) equal(Some("text/html; charset=utf-8".to_owned())) }
            }
            when additional_context_sets_a_header {
                let request = FileRequest { uri: "/missing".into(), context: true, ..Default::default() };
                to applies_the_header_on_the_shell { have(status) equal(StatusCode::NOT_FOUND), have(context) equal(Some("yes".to_owned())) }
            }
        }
        when the_missing_target_is_nested {
            let request = FileRequest { uri: "/deep/missing/page".into(), ..Default::default() };
            to reaches_the_shell { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell") }
        }
        when the_target_is_nested_css {
            let request = FileRequest { uri: "/assets/css/app.css".into(), ..Default::default() };
            to serves_the_nested_file { have(status) equal(StatusCode::OK), have(body) equal("body{color:red}".to_owned()) }
        }
        when a_single_dot_segment_comes_before_the_file {
            let request = FileRequest { uri: "/./hello.txt".into(), ..Default::default() };
            to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
            when the_method_is_head {
                let request = FileRequest { uri: "/./hello.txt".into(), method: HttpMethod::HEAD, ..Default::default() };
                to answers_with_the_head_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when a_letter_of_the_file_name_is_percent_encoded {
            let request = FileRequest { uri: "/hell%6F.txt".into(), ..Default::default() };
            to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
            when the_method_is_head {
                let request = FileRequest { uri: "/hell%6F.txt".into(), method: HttpMethod::HEAD, ..Default::default() };
                to answers_with_the_head_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when the_target_is_a_well_known_resource {
            let request = FileRequest { uri: "/.well-known/acme-challenge/token".into(), ..Default::default() };
            to serves_the_proof { have(status) equal(StatusCode::OK), have(body) equal("acme-proof".to_owned()) }
        }
    }
}

/// The content that the shell of [`shell_setting_a_status_once_loaded`]
/// renders before its `Suspense`.
const BEFORE_SUSPENSE: &str = "Before Suspense";

/// What the shell of [`shell_setting_a_status_once_loaded`] renders once its
/// resource is loaded.
const LOADED_SHELL: &str = "Loaded Shell";

#[derive(Debug)]
struct ShellAnswer {
    status: StatusCode,
    body: String,
}

/// What `file_and_error_handler` at `/{tail}*` answers to `GET /missing` over
/// an empty site root when its shell renders [`BEFORE_SUSPENSE`], then waits
/// under a `Suspense` with a fallback for a resource and sets `status` once
/// the resource is loaded, so a shell streamed in order or out of order would
/// begin its answer before the resource loads. The resource loads once the
/// shell reads it and the other tasks of the run settled.
async fn shell_setting_a_status_once_loaded(status: StatusCode) -> ShellAnswer {
    use std::sync::{Arc, Mutex};
    let root = crate::tests::support::root::TempRoot::new("shell_status");
    let options = LeptosOptions::builder()
        .output_name("shell_status")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let (mut gate, pass) = support::gate::gate();
    let slot = Arc::new(Mutex::new(Some(pass)));
    let shell = move |_: LeptosOptions| {
        let slot = Arc::clone(&slot);
        let data = Resource::new(
            || (),
            move |()| {
                let pass = slot
                    .lock()
                    .unwrap()
                    .take()
                    .expect("the specification hands the resource of the shell one pass");
                pass.through()
            },
        );
        view! {
            <p>{BEFORE_SUSPENSE}</p>
            <Suspense fallback=|| view! { <p>"Waiting Shell"</p> }>
                {move || Suspend::new(async move {
                    data.await;
                    expect_context::<crate::ResponseOptions>().set_status(status);
                    view! { <h1>{LOADED_SHELL}</h1> }
                })}
            </Suspense>
        }
    };
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .default_service(ntex::web::to(untaken))
            .route("/{tail}*", crate::file_and_error_handler(shell)),
    )
    .await;
    let answer = async {
        let response =
            test::call_service(&app, test::TestRequest::with_uri("/missing").to_request()).await;
        let status = response.status();
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        ShellAnswer { status, body }
    };
    let lets_load = async move {
        gate.reached("the shell reads its resource").await;
        support::runtime::settle().await;
        gate.open();
    };
    let (answer, ()) = futures::join!(
        support::runtime::within("the shell answers", answer),
        lets_load
    );
    answer
}

// The status that the shell of the file fallback sets once a resource that it
// waits for is loaded is the status of the answer: the shell is rendered whole
// before it is answered. The status that the context of the fallback sets is
// specified by `the_shell_whose_context_sets_a_status_that_leaves_it_its_content`
// below and by `the_shell_of_the_file_fallback` of `reply_contract`.
lets_expect! {
    expect(support::runtime::run(move || shell_setting_a_status_once_loaded(status))) as the_shell_that_sets_a_status_once_its_resource_is_loaded {
        let status = StatusCode::FOUND;
        to answers_with_that_status { have(status) equal(StatusCode::FOUND), have(body.clone()) contains_text(LOADED_SHELL) }
    }
}

/// What the application of the shell of [`shell_reading_its_options`] does
/// with the status of its answer.
#[derive(Clone, Copy, Debug)]
enum ShellStatus {
    /// It sets no status.
    Unset,
    /// The context callback sets the status, after it read its options.
    SetByTheContext(StatusCode),
    /// The shell sets the status once its resource is loaded, after it read
    /// its options there.
    SetOnceLoaded(StatusCode),
}

/// What [`crate::ResponseOptions::snapshot`] returned: the status as a
/// number and the number of header lines of the parts.
type Read = Option<(Option<u16>, usize)>;

#[derive(Debug, PartialEq)]
struct ShellReads {
    /// What the application read from its options in the context callback,
    /// in the shell before its `Suspense` and once its resource is loaded,
    /// in that order.
    read: Vec<Read>,
    status: u16,
}

/// What the application of `file_and_error_handler_with_context` at
/// `/{tail}*` over an empty site root reads from its options for a request
/// of `method` to `/missing`, and the status of the answer, when it does
/// with the status what `set` says. Its shell waits under a `Suspense` for a
/// resource, which loads once the shell reads it and the other tasks of the
/// run settled; the view of the `Suspense` reads and sets on its first run
/// once the resource is loaded only, since the render may run it again.
async fn shell_reading_its_options(set: ShellStatus, method: HttpMethod) -> ShellReads {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    let root = crate::tests::support::root::TempRoot::new("shell_reads");
    let options = LeptosOptions::builder()
        .output_name("shell_reads")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let reads = Arc::new(Mutex::new(Vec::<Read>::new()));
    let read = |reads: &Mutex<Vec<Read>>| {
        let read = expect_context::<crate::ResponseOptions>()
            .snapshot()
            .map(|parts| {
                (
                    parts.status.map(|status| status.as_u16()),
                    parts.headers.len(),
                )
            });
        reads.lock().unwrap().push(read);
    };
    let (mut gate, pass) = support::gate::gate();
    let slot = Arc::new(Mutex::new(Some(pass)));
    let context = {
        let reads = Arc::clone(&reads);
        move || {
            read(&reads);
            if let ShellStatus::SetByTheContext(status) = set {
                expect_context::<crate::ResponseOptions>().set_status(status);
            }
        }
    };
    let shell = {
        let reads = Arc::clone(&reads);
        move |_: LeptosOptions| {
            read(&reads);
            let slot = Arc::clone(&slot);
            let data = Resource::new(
                || (),
                move |()| {
                    let pass = slot
                        .lock()
                        .unwrap()
                        .take()
                        .expect("the specification hands the resource of the shell one pass");
                    pass.through()
                },
            );
            let reads = Arc::clone(&reads);
            let first_run = Arc::new(AtomicBool::new(true));
            view! {
                <Suspense fallback=|| view! { <p>"Waiting Shell"</p> }>
                    {move || {
                        let reads = Arc::clone(&reads);
                        let first_run = Arc::clone(&first_run);
                        Suspend::new(async move {
                            data.await;
                            if first_run.swap(false, Ordering::SeqCst) {
                                read(&reads);
                                if let ShellStatus::SetOnceLoaded(status) = set {
                                    expect_context::<crate::ResponseOptions>().set_status(status);
                                }
                            }
                            view! { <h1>{LOADED_SHELL}</h1> }
                        })
                    }}
                </Suspense>
            }
        }
    };
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .default_service(ntex::web::to(untaken))
            .route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(context, shell),
            ),
    )
    .await;
    let answer = async {
        let response = test::call_service(
            &app,
            test::TestRequest::with_uri("/missing")
                .method(method)
                .to_request(),
        )
        .await;
        let status = response.status().as_u16();
        test::read_body(response).await;
        status
    };
    let lets_load = async move {
        gate.reached("the shell reads its resource").await;
        support::runtime::settle().await;
        gate.open();
    };
    let (status, ()) = futures::join!(
        support::runtime::within("the shell answers", answer),
        lets_load
    );
    let read = reads.lock().unwrap().clone();
    ShellReads { read, status }
}

// The options that the application of the shell of the file fallback reads
// hold only what it wrote there: the `404` of a shell whose application left
// the status unset or set `200` is the status of the answer alone.
lets_expect! {
    expect(support::runtime::run(move || shell_reading_its_options(set, method))) as the_response_options_that_the_application_of_the_shell_reads {
        let set = ShellStatus::Unset;
        let method = HttpMethod::GET;

        to are_empty_at_each_read_and_the_answer_is_404 {
            equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], status: 404 })
        }

        when the_context_sets_200 {
            let set = ShellStatus::SetByTheContext(StatusCode::OK);
            to are_empty_in_the_context_and_hold_200_after_it_and_the_answer_is_404 {
                equal(ShellReads { read: vec![Some((None, 0)), Some((Some(200), 0)), Some((Some(200), 0))], status: 404 })
            }
        }

        when the_context_sets_a_status_that_leaves_the_shell_its_content {
            let set = ShellStatus::SetByTheContext(StatusCode::ACCEPTED);
            to are_empty_in_the_context_and_hold_that_status_after_it_and_the_answer_has_it {
                equal(ShellReads { read: vec![Some((None, 0)), Some((Some(202), 0)), Some((Some(202), 0))], status: 202 })
            }
        }

        when the_shell_sets_a_status_once_its_resource_is_loaded {
            let set = ShellStatus::SetOnceLoaded(StatusCode::FOUND);
            to are_empty_at_each_read_before_it_and_the_answer_has_that_status {
                equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], status: 302 })
            }
        }

        when the_request_is_head {
            let method = HttpMethod::HEAD;

            to are_empty_at_each_read_and_the_answer_is_404 {
                equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], status: 404 })
            }

            when the_context_sets_200 {
                let set = ShellStatus::SetByTheContext(StatusCode::OK);
                to are_empty_in_the_context_and_hold_200_after_it_and_the_answer_is_404 {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((Some(200), 0)), Some((Some(200), 0))], status: 404 })
                }
            }

            when the_context_sets_a_status_that_leaves_the_shell_its_content {
                let set = ShellStatus::SetByTheContext(StatusCode::ACCEPTED);
                to are_empty_in_the_context_and_hold_that_status_after_it_and_the_answer_has_it {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((Some(202), 0)), Some((Some(202), 0))], status: 202 })
                }
            }

            when the_shell_sets_a_status_once_its_resource_is_loaded {
                let set = ShellStatus::SetOnceLoaded(StatusCode::FOUND);
                to are_empty_at_each_read_before_it_and_the_answer_has_that_status {
                    equal(ShellReads { read: vec![Some((None, 0)), Some((None, 0)), Some((None, 0))], status: 302 })
                }
            }
        }
    }
}

/// Each status from 200 to 999 other than 200, 204, 205 and 304 that the
/// context of `file_and_error_handler_with_context` at `/{tail}*` over an
/// empty site root sets for `GET /missing`, whose answer either does not have
/// that status or does not carry the shell, with the status of that answer
/// and whether it carries the shell. The shell answers `200` with `404`, and
/// `204`, `205` and `304` leave the answer without content, as
/// `the_shell_of_the_file_fallback` and
/// `the_responses_whose_status_leaves_them_without_content` of
/// `reply_contract` specify; an informational status is below the range.
async fn shell_answers_unlike_the_status_set() -> Vec<(u16, u16, bool)> {
    use std::sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    };
    let root = crate::tests::support::root::TempRoot::new("shell_statuses");
    let options = LeptosOptions::builder()
        .output_name("shell_statuses")
        .site_root(root.path().to_string_lossy().into_owned())
        .site_pkg_dir("")
        .build();
    let set = Arc::new(AtomicU16::new(0));
    let read = Arc::clone(&set);
    let fallback = crate::file_and_error_handler_with_context(
        move || {
            let status = StatusCode::from_u16(read.load(Ordering::SeqCst))
                .expect("the specification sets a status from 200 to 999");
            use_context::<crate::ResponseOptions>()
                .unwrap()
                .set_status(status);
        },
        |_: LeptosOptions| view! { <h1>"Not Found Shell"</h1> },
    );
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .default_service(ntex::web::to(untaken))
            .route("/{tail}*", fallback),
    )
    .await;
    let mut unlike = Vec::new();
    for code in (200..=999u16).filter(|code| ![200, 204, 205, 304].contains(code)) {
        set.store(code, Ordering::SeqCst);
        let (status, shell) = support::runtime::within("the shell answers", async {
            let response =
                test::call_service(&app, test::TestRequest::with_uri("/missing").to_request())
                    .await;
            let status = response.status().as_u16();
            let body = test::read_body(response).await;
            (
                status,
                String::from_utf8_lossy(&body).contains("Not Found Shell"),
            )
        })
        .await;
        if status != code || !shell {
            unlike.push((code, status, shell));
        }
    }
    unlike
}

lets_expect! {
    expect(support::runtime::run(shell_answers_unlike_the_status_set)) as the_shell_whose_context_sets_a_status_that_leaves_it_its_content {
        to answers_with_that_status_and_the_shell { equal(Vec::<(u16, u16, bool)>::new()) }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_rejected_file_path_response {
        let uri = "/../secret.txt";
        let request = FileRequest { uri: uri.into(), ..Default::default() };
        to rejects_parent_traversal { have(status) equal(StatusCode::NOT_FOUND), have(content_type) equal(None), have(body) equal(String::new()) }
        when the_method_is_head {
            let request = FileRequest { uri: uri.into(), method: HttpMethod::HEAD, ..Default::default() };
            to rejects_parent_traversal { have(status) equal(StatusCode::NOT_FOUND), have(content_type) equal(None), have(body) equal(String::new()) }
        }
        when parent_is_percent_encoded {
            let uri = "/%2e%2e/secret.txt";
            to rejects_encoded_parent { have(status) equal(StatusCode::NOT_FOUND), have(content_type) equal(None), have(body) equal(String::new()) }
            when the_method_is_head {
                let request = FileRequest { uri: uri.into(), method: HttpMethod::HEAD, ..Default::default() };
                to rejects_encoded_parent { have(status) equal(StatusCode::NOT_FOUND), have(content_type) equal(None), have(body) equal(String::new()) }
            }
        }
        when the_path_has_an_absolute_root_shape {
            let uri = "/etc/passwd";
            to stays_in_the_site_root { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("root:") }
        }
        when the_target_is_a_dotfile {
            let uri = "/.env";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("SECRET") }
        }
        when the_dotfile_is_nested {
            let uri = "/subdir/.env";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("SECRET") }
        }
        when a_code_point_that_hfs_plus_ignores_comes_before_the_dot {
            let uri = "/%E2%80%8C.env";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("SECRET") }
        }
        when the_dotfile_is_in_the_package_directory_behind_a_code_point_that_hfs_plus_ignores {
            let uri = "/assets/%EF%BB%BF.env";
            let request = FileRequest { uri: uri.into(), package: true, ..Default::default() };
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text("SECRET") }
        }
        when the_separator_is_encoded {
            let uri = "/subdir%2F.env";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("SECRET") }
        }
        when the_path_contains_a_nul {
            let uri = "/hello%00hidden.txt";
            to rejects_the_path { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("world!") }
        }
        when the_target_is_the_root_directory {
            let uri = "/";
            to renders_the_shell { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell") }
        }
    }
}

#[cfg(all(test, unix))]
lets_expect! {
    expect(support::runtime::run(move || file_request(FileRequest { uri: "/escape.txt".into(), ..Default::default() }))) as the_external_symlink_response {
        to keeps_the_external_file_private { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("SECRET") }
    }
}

// A request for a file whose precompressed siblings are stored is served the
// one of the stored codings that its Accept-Encoding selects.
lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_negotiated_file_response {
        let encodings = "";
        let package = false;
        let request = negotiated_request(encodings, package);
        to serves_identity { have(status) equal(StatusCode::OK), have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
        to keeps_the_original_mime { have(content_type) equal(Some("text/javascript".to_owned())) }
        to varies_even_when_identity_is_selected { have(vary) equal(vec!["accept-encoding".to_owned()]) }
        when the_request_has_no_accept_encoding {
            let request = {
                let mut unnegotiated = negotiated_request(encodings, package);
                unnegotiated.headers.clear();
                unnegotiated
            };
            to serves_identity { have(status) equal(StatusCode::OK), have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
            to varies_by_accept_encoding { have(vary) equal(vec!["accept-encoding".to_owned()]) }
        }
        when brotli_is_accepted {
            let encodings = "br";
            to serves_brotli_bytes { have(status) equal(StatusCode::OK), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
            to preserves_mime_and_vary { have(content_type) equal(Some("text/javascript".to_owned())), have(vary) equal(vec!["accept-encoding".to_owned()]) }
            when the_service_is_the_package_scope {
                let package = true;
                to serves_the_same_representation { have(status) equal(StatusCode::OK), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
            }
        }
        when only_gzip_is_named {
            let encodings = "gzip;q=0.1";
            to serves_gzip { have(body) equal("gzip-bytes".to_owned()), have(encoding) equal(Some("gzip".to_owned())), have(content_type) equal(Some("text/javascript".to_owned())) }
        }
        when gzip_has_a_higher_weight {
            let encodings = "gzip;q=1,br;q=0.1";
            to prefers_gzip { have(body) equal("gzip-bytes".to_owned()), have(encoding) equal(Some("gzip".to_owned())) }
        }
        when the_wildcard_has_a_higher_weight_than_named_codings {
            let encodings = "*;q=1,br;q=0.1,gzip;q=0.1";
            to serves_brotli_without_an_explicit_identity_preference { have(status) equal(StatusCode::OK), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
        }
        when gzip_inherits_the_wildcard_weight {
            let encodings = "*;q=1,br;q=0.5";
            to prefers_gzip { have(status) equal(StatusCode::OK), have(body) equal("gzip-bytes".to_owned()), have(encoding) equal(Some("gzip".to_owned())) }
        }
        when both_codings_are_refused_despite_the_wildcard {
            let encodings = "br;q=0,gzip;q=0,*;q=1";
            to serves_identity { have(status) equal(StatusCode::OK), have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
        }
        when identity_is_also_refused {
            let encodings = "identity;q=0,*;q=0";
            to reports_no_acceptable_representation { have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal("".to_owned()) }
            when the_service_is_the_package_scope {
                let package = true;
                to reports_the_same_refusal { have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal("".to_owned()) }
            }
        }
        when identity_has_an_explicit_higher_weight {
            let encodings = "identity;q=1,br;q=0.1,gzip;q=0.2";
            to prefers_identity { have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
        }
        when identity_and_brotli_have_one_weight {
            let encodings = "identity;q=0.5, br;q=0.5";
            to serves_brotli { have(status) equal(StatusCode::OK), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
        }
        when identity_has_a_weight_between_those_of_the_codings {
            let encodings = "identity;q=0.5, br;q=0.1, gzip;q=0.9";
            to serves_the_coding_above_identity { have(status) equal(StatusCode::OK), have(body) equal("gzip-bytes".to_owned()), have(encoding) equal(Some("gzip".to_owned())) }
            when the_file_has_no_gzip_sibling {
                let request = {
                    let mut brotli_only = negotiated_request(encodings, package);
                    brotli_only.uri = "/brotli-only.js".into();
                    brotli_only
                };
                to serves_identity_rather_than_the_coding_below_it { have(status) equal(StatusCode::OK), have(body) equal("console.log('brotli only');".to_owned()), have(encoding) be_none }
            }
        }
        when identity_is_named_beside_a_wildcard_that_refuses_the_rest {
            let encodings = "identity;q=0.5, *;q=0";
            to serves_identity { have(status) equal(StatusCode::OK), have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
        }
        when a_wildcard_alone_refuses_every_coding {
            let encodings = "*;q=0";
            to reports_no_acceptable_representation { have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal("".to_owned()) }
        }
        when its_accept_encoding_has_a_character_outside_ascii {
            let encodings = "br, \u{e9}";
            to serves_identity { have(status) equal(StatusCode::OK), have(body) equal("console.log('plain');".to_owned()), have(encoding) be_none }
        }
    }
}

/// The request that accepts `encodings` and carries `condition` for
/// `/app.js`, whose brotli and gzip siblings are stored, to the file
/// fallback, whose context sets `set_status` when it is set, or for
/// `/assets/app.js` to the package scope when `package` is set.
fn conditional_negotiated_request(
    encodings: &'static str,
    condition: Option<(&'static str, &'static str)>,
    method: HttpMethod,
    set_status: Option<StatusCode>,
    package: bool,
) -> FileRequest {
    let mut request = negotiated_request(encodings, package);
    request.headers.extend(condition);
    FileRequest {
        method,
        set_status,
        ..request
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_content_encoding_of_a_precompressed_file {
        let encodings = "br";
        let condition = None;
        let method = HttpMethod::GET;
        let package = false;
        let set_status = None;
        let request = conditional_negotiated_request(encodings, condition, method, set_status, package);
        to is_sent_with_the_representation { have(status) equal(StatusCode::OK), have(encoding) equal(Some("br".to_owned())) }
        when the_method_is_head {
            let method = HttpMethod::HEAD;
            to is_sent_with_the_head_of_the_representation { have(status) equal(StatusCode::OK), have(encoding) equal(Some("br".to_owned())) }
            when the_service_is_the_package_scope {
                let package = true;
                to is_sent_with_its_head_of_the_representation { have(status) equal(StatusCode::OK), have(encoding) equal(Some("br".to_owned())) }
            }
        }
        when a_range_is_served {
            let condition = Some(("range", "bytes=0-1"));
            to is_sent_with_the_part_of_the_representation { have(status) equal(StatusCode::PARTIAL_CONTENT), have(encoding) equal(Some("br".to_owned())) }
            when the_service_is_the_package_scope {
                let package = true;
                to is_sent_with_the_same_part { have(status) equal(StatusCode::PARTIAL_CONTENT), have(encoding) equal(Some("br".to_owned())) }
            }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_not_sent_with_a_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(encoding) be_none }
            when the_service_is_the_package_scope {
                let package = true;
                to is_not_sent_with_its_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(encoding) be_none }
            }
        }
        when the_precondition_fails {
            let condition = Some(("if-match", "\"not-current\""));
            to is_not_sent_with_a_412 { have(status) equal(StatusCode::PRECONDITION_FAILED), have(encoding) be_none }
            when the_service_is_the_package_scope {
                let package = true;
                to is_not_sent_with_its_412 { have(status) equal(StatusCode::PRECONDITION_FAILED), have(encoding) be_none }
            }
        }
        when the_range_is_unsatisfiable {
            let condition = Some(("range", "bytes=999-"));
            to is_not_sent_with_a_416 { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(encoding) be_none }
            when the_service_is_the_package_scope {
                let package = true;
                to is_not_sent_with_its_416 { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(encoding) be_none }
            }
            when gzip_is_selected {
                let encodings = "gzip";
                to is_not_sent_with_the_416_of_gzip { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(encoding) be_none }
            }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to is_not_sent_with_a_416 { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(encoding) be_none }
            when the_service_is_the_package_scope {
                let package = true;
                to is_not_sent_with_its_416 { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(encoding) be_none }
            }
        }
        when the_context_of_the_fallback_sets_a_status_with_content {
            let set_status = Some(StatusCode::IM_A_TEAPOT);
            to is_sent_with_the_bytes_under_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
            when the_method_is_head {
                let method = HttpMethod::HEAD;
                to is_sent_with_the_head_under_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(encoding) equal(Some("br".to_owned())) }
            }
            when the_status_is_a_redirection {
                let set_status = Some(StatusCode::FOUND);
                to is_sent_with_the_bytes_under_the_redirection { have(status) equal(StatusCode::FOUND), have(body) equal("br-bytes".to_owned()), have(encoding) equal(Some("br".to_owned())) }
                when the_request_has_a_condition {
                    let condition = Some(("if-none-match", "*"));
                    to is_not_sent_with_the_redirection_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()), have(encoding) be_none }
                }
            }
        }
        when the_context_of_the_fallback_sets_a_status_without_content {
            let set_status = Some(StatusCode::NOT_MODIFIED);
            to is_not_sent_with_that_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()), have(encoding) be_none }
            when the_request_has_a_condition {
                let condition = Some(("if-none-match", "*"));
                to is_not_sent_with_that_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()), have(encoding) be_none }
            }
            when the_status_is_204 {
                let set_status = Some(StatusCode::NO_CONTENT);
                to is_not_sent_with_that_204 { have(status) equal(StatusCode::NO_CONTENT), have(body) equal(String::new()), have(encoding) be_none }
            }
            when the_status_is_205 {
                let set_status = Some(StatusCode::RESET_CONTENT);
                to is_not_sent_with_that_205 { have(status) equal(StatusCode::RESET_CONTENT), have(body) equal(String::new()), have(encoding) be_none }
            }
        }
    }
}

/// The request for `/hello.txt`, the six bytes `world!` last modified at
/// `Sun, 06 Nov 1994 08:49:37 GMT`, with `method` and `condition`, to the
/// file fallback whose context sets `set_status`.
fn request_after_a_status(
    set_status: StatusCode,
    method: HttpMethod,
    condition: Option<(&'static str, &'static str)>,
) -> FileRequest {
    FileRequest {
        method,
        headers: condition.into_iter().collect(),
        set_status: Some(set_status),
        ..Default::default()
    }
}

/// The request for `/hello.txt`, a file of the media type `text/plain`, of
/// `method` and with the field `condition`, to the file fallback whose
/// context sets `set_status`, when it is given, and appends `values`, in
/// order, as the values of its `Content-Type`.
fn request_after_a_content_type(
    method: HttpMethod,
    condition: Option<(&'static str, &'static str)>,
    set_status: Option<StatusCode>,
    values: &'static [&'static [u8]],
) -> FileRequest {
    FileRequest {
        method,
        headers: condition.into_iter().collect(),
        set_status,
        set_content_type: values,
        ..Default::default()
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_content_type_that_the_context_sets_for_a_found_file {
        let method = HttpMethod::GET;
        let condition = None;
        let set_status = None;
        let values: &'static [&'static [u8]] = &[b"text/x-app"];
        let request = request_after_a_content_type(method, condition, set_status, values);

        to is_the_media_type_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/x-app".to_owned())) }

        when it_sets_none {
            let values: &'static [&'static [u8]] = &[];
            to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }
        when it_is_not_a_media_type {
            let values: &'static [&'static [u8]] = &[b"not a media type"];
            to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }
        when it_has_a_character_outside_ascii {
            let values: &'static [&'static [u8]] = &[b"text/x-app; a=\"\xc3\xa9\""];
            to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }
        when it_is_not_utf8 {
            let values: &'static [&'static [u8]] = &[b"\xff"];
            to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }
        when it_has_repeated_values_whose_last_is_a_media_type {
            let values: &'static [&'static [u8]] = &[b"text/x-other", b"text/x-app"];
            to is_the_last_media_type { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/x-app".to_owned())) }
        }
        when it_has_repeated_values_whose_last_is_not_a_media_type {
            let values: &'static [&'static [u8]] = &[b"text/x-app", b"not a media type"];
            to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
        }

        when the_method_is_head {
            let method = HttpMethod::HEAD;
            to is_the_media_type_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::OK), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when a_range_is_requested {
            let condition = Some(("range", "bytes=1-2"));
            to is_the_media_type_of_the_part { have(status) equal(StatusCode::PARTIAL_CONTENT), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::PARTIAL_CONTENT), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_the_media_type_of_the_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::NOT_MODIFIED), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when the_context_sets_another_success_status {
            let set_status = Some(StatusCode::CREATED);
            to is_the_media_type_of_the_file { have(status) equal(StatusCode::CREATED), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::CREATED), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when the_context_sets_a_redirection_status {
            let set_status = Some(StatusCode::FOUND);
            to is_the_media_type_of_the_file { have(status) equal(StatusCode::FOUND), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::FOUND), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        when the_context_sets_an_error_status {
            let set_status = Some(StatusCode::IM_A_TEAPOT);
            to is_the_media_type_of_the_file { have(status) equal(StatusCode::IM_A_TEAPOT), have(content_type) equal(Some("text/x-app".to_owned())) }
            when it_is_not_a_media_type {
                let values: &'static [&'static [u8]] = &[b"not a media type"];
                to leaves_the_media_type_of_the_name_of_the_file { have(status) equal(StatusCode::IM_A_TEAPOT), have(content_type) equal(Some("text/plain".to_owned())) }
            }
        }
        // A value that is not a media type is not opened under this status:
        // its outcome does not depend on the status, as the statuses above
        // show.
        when the_context_sets_a_server_error_status {
            let set_status = Some(StatusCode::NOT_IMPLEMENTED);
            to is_the_media_type_of_the_file { have(status) equal(StatusCode::NOT_IMPLEMENTED), have(content_type) equal(Some("text/x-app".to_owned())) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as a_found_file_whose_context_set_a_status {
        let set_status = StatusCode::IM_A_TEAPOT;
        let method = HttpMethod::GET;
        let condition = None;
        let request = request_after_a_status(set_status, method, condition);

        to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()), have(content_range) be_none }
        when the_method_is_head {
            let method = HttpMethod::HEAD;
            to answers_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT) }
        }
        when a_range_is_requested {
            let condition = Some(("range", "bytes=1-2"));
            to is_served_whole_without_a_part { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()), have(content_range) be_none }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()), have(content_range) be_none }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()) }
        }
        when a_precondition_fails {
            let condition = Some(("if-match", "\"other\""));
            to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()) }
        }
        when the_copy_of_the_client_is_as_recent_as_the_file {
            let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
            to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()) }
        }
        when the_file_was_modified_after_the_date_of_a_precondition {
            let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
            to is_served_whole_with_that_status { have(status) equal(StatusCode::IM_A_TEAPOT), have(body) equal("world!".to_owned()) }
        }

        when the_status_is_200 {
            let set_status = StatusCode::OK;
            to is_served_whole_with_that_status { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()), have(content_range) be_none }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to is_served_as_the_part { have(status) equal(StatusCode::PARTIAL_CONTENT), have(body) equal("or".to_owned()), have(content_range) equal(Some("bytes 1-2/6".to_owned())) }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_304_without_content { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_412 { have(status) equal(StatusCode::PRECONDITION_FAILED) }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_304_without_content { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_412 { have(status) equal(StatusCode::PRECONDITION_FAILED) }
            }
        }
        when the_status_is_another_success {
            let set_status = StatusCode::CREATED;
            to is_served_whole_with_that_status { have(status) equal(StatusCode::CREATED), have(body) equal("world!".to_owned()) }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to is_served_whole_without_a_part { have(status) equal(StatusCode::CREATED), have(body) equal("world!".to_owned()), have(content_range) be_none }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_304_without_content { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_412 { have(status) equal(StatusCode::PRECONDITION_FAILED) }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_304_without_content { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_412 { have(status) equal(StatusCode::PRECONDITION_FAILED) }
            }
        }
        when the_status_is_a_redirection {
            let set_status = StatusCode::FOUND;
            to is_served_whole_with_that_status { have(status) equal(StatusCode::FOUND), have(body) equal("world!".to_owned()) }
            when a_range_is_requested {
                let condition = Some(("range", "bytes=1-2"));
                to answers_with_that_status_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()), have(content_range) be_none }
            }
            when the_copy_of_the_client_is_current {
                let condition = Some(("if-none-match", "*"));
                to answers_with_that_status_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()) }
            }
            when a_precondition_fails {
                let condition = Some(("if-match", "\"other\""));
                to answers_with_that_status_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()) }
            }
            when the_copy_of_the_client_is_as_recent_as_the_file {
                let condition = Some(("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT"));
                to answers_with_that_status_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()) }
            }
            when the_file_was_modified_after_the_date_of_a_precondition {
                let condition = Some(("if-unmodified-since", "Sun, 06 Nov 1994 08:49:36 GMT"));
                to answers_with_that_status_without_content { have(status) equal(StatusCode::FOUND), have(body) equal(String::new()) }
            }
        }
        when the_status_is_304 {
            let set_status = StatusCode::NOT_MODIFIED;
            to answers_304_without_content { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request)).vary) as the_vary_of_a_response_of_a_negotiated_file {
        let encodings = "br";
        let condition = None;
        let method = HttpMethod::GET;
        let package = false;
        let set_status = None;
        let request = conditional_negotiated_request(encodings, condition, method, set_status, package);
        to names_accept_encoding_on_a_200 { equal(vec!["accept-encoding".to_owned()]) }
        when the_method_is_head {
            let method = HttpMethod::HEAD;
            to names_accept_encoding_on_the_head_of_a_200 { equal(vec!["accept-encoding".to_owned()]) }
        }
        when a_range_is_served {
            let condition = Some(("range", "bytes=0-1"));
            to names_accept_encoding_on_a_206 { equal(vec!["accept-encoding".to_owned()]) }
        }
        when the_copy_of_the_client_is_current {
            let condition = Some(("if-none-match", "*"));
            to names_accept_encoding_on_a_304 { equal(vec!["accept-encoding".to_owned()]) }
            when the_service_is_the_package_scope {
                let package = true;
                to names_accept_encoding_on_its_304 { equal(vec!["accept-encoding".to_owned()]) }
            }
        }
        // The package scope has no context, so the statuses below never reach it.
        when the_context_of_the_fallback_sets_a_status_without_content {
            let set_status = Some(StatusCode::NO_CONTENT);
            to names_accept_encoding_on_a_204 { equal(vec!["accept-encoding".to_owned()]) }
        }
        when the_context_of_the_fallback_sets_a_redirection {
            let set_status = Some(StatusCode::FOUND);
            to names_accept_encoding_on_the_redirection { equal(vec!["accept-encoding".to_owned()]) }
            when the_request_has_a_condition {
                let condition = Some(("if-none-match", "*"));
                to names_accept_encoding_on_the_redirection_without_content { equal(vec!["accept-encoding".to_owned()]) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request)).vary) as the_vary_of_a_refusal_of_a_negotiated_file {
        let encodings = "br";
        let condition = Some(("if-match", "\"not-current\""));
        let package = false;
        let request = conditional_negotiated_request(encodings, condition, HttpMethod::GET, None, package);
        to names_accept_encoding_on_a_412 { equal(vec!["accept-encoding".to_owned()]) }
        when the_range_is_unsatisfiable {
            let condition = Some(("range", "bytes=999-"));
            to names_accept_encoding_on_a_416 { equal(vec!["accept-encoding".to_owned()]) }
        }
        when the_range_has_a_character_outside_ascii {
            let condition = Some(("range", "bytes=1-2\u{a0}"));
            to names_accept_encoding_on_a_416 { equal(vec!["accept-encoding".to_owned()]) }
            when the_service_is_the_package_scope {
                let package = true;
                to names_accept_encoding_on_its_416 { equal(vec!["accept-encoding".to_owned()]) }
            }
        }
        when the_request_accepts_no_coding {
            let encodings = "identity;q=0,*;q=0";
            let condition = None;
            to names_accept_encoding_on_a_406 { equal(vec!["accept-encoding".to_owned()]) }
            when the_service_is_the_package_scope {
                let package = true;
                to names_accept_encoding_on_its_406 { equal(vec!["accept-encoding".to_owned()]) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_file_conditional_response {
        let headers = Vec::new();
        let method = HttpMethod::GET;
        let request = FileRequest { headers, method, ..Default::default() };
        to serves_the_full_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
        when a_partial_range_is_requested {
            let headers = vec![("range", "bytes=1-2")];
            to serves_the_slice { have(status) equal(StatusCode::PARTIAL_CONTENT), have(body) equal("or".to_owned()), have(content_range) equal(Some("bytes 1-2/6".to_owned())) }
            when the_method_is_head {
                let method = HttpMethod::HEAD;
                to ignores_range { have(status) equal(StatusCode::OK), have(content_range) be_none }
            }
            when if_range_does_not_match {
                let headers = vec![("range", "bytes=1-2"), ("if-range", "\"not-current\"")];
                to serves_the_full_representation { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()), have(content_range) be_none }
            }
        }
        when range_has_no_members {
            let headers = vec![("range", "bytes=")];
            to is_not_satisfiable { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(body) equal("".to_owned()) }
        }
        when if_match_fails_and_range_is_unsatisfiable {
            let headers = vec![("if-match", "\"not-current\""), ("range", "bytes=99-100")];
            to evaluates_the_precondition_first { have(status) equal(StatusCode::PRECONDITION_FAILED), have(content_range) be_none }
        }
        when if_none_match_matches_and_range_is_unsatisfiable {
            let headers = vec![("if-none-match", "*"), ("range", "bytes=99-100")];
            to evaluates_the_precondition_first { have(status) equal(StatusCode::NOT_MODIFIED), have(content_range) be_none }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as the_conditions_and_the_range_that_the_adapter_evaluates {
        let uri = "/hello.txt";
        let headers = Vec::new();
        let request = FileRequest { uri: uri.into(), headers, ..Default::default() };
        to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
        when a_repeated_if_modified_since {
            let headers = vec![("if-modified-since", "Mon, 07 Nov 1994 08:49:37 GMT"), ("if-modified-since", "Sat, 05 Nov 1994 08:49:37 GMT")];
            to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
        }
        when a_repeated_if_unmodified_since {
            let headers = vec![("if-unmodified-since", "Sat, 05 Nov 1994 08:49:37 GMT"), ("if-unmodified-since", "Mon, 07 Nov 1994 08:49:37 GMT")];
            to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
        }
        when an_empty_file_with_a_suffix_range {
            let uri = "/empty.txt";
            let headers = vec![("range", "bytes=-5")];
            to serves_the_empty_representation { have(status) equal(StatusCode::OK), have(body) equal(String::new()), have(content_range) be_none }
        }
        when an_empty_file_with_a_range_from_its_first_byte {
            let uri = "/empty.txt";
            let headers = vec![("range", "bytes=0-")];
            to is_not_satisfiable_with_the_length_zero { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(body) equal(String::new()), have(content_range) equal(Some("bytes */0".to_owned())) }
        }
        when a_range_from_past_the_end_of_the_precompressed_file_that_is_selected {
            let uri = "/app.js";
            let headers = vec![("accept-encoding", "br"), ("range", "bytes=9-")];
            to is_not_satisfiable_with_the_length_of_that_file { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(body) equal(String::new()), have(content_range) equal(Some("bytes */8".to_owned())) }
        }
        when a_range_with_a_character_outside_ascii {
            let headers = vec![("range", "bytes=1-2\u{a0}")];
            to is_not_satisfiable { have(status) equal(StatusCode::RANGE_NOT_SATISFIABLE), have(content_range) equal(Some("bytes */6".to_owned())) }
        }
        when the_copy_of_the_client_is_current {
            let headers = vec![("if-none-match", "*")];
            to answers_304_without_a_content_disposition { have(status) equal(StatusCode::NOT_MODIFIED), have(content_disposition) be_none }
        }
        when a_file_modified_within_the_second_of_its_last_modified {
            let uri = "/fraction.txt";
            let headers = vec![("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT")];
            to answers_304 { have(status) equal(StatusCode::NOT_MODIFIED), have(body) equal(String::new()) }
            when the_date_is_a_second_earlier {
                let headers = vec![("if-modified-since", "Sun, 06 Nov 1994 08:49:36 GMT")];
                to serves_the_file { have(status) equal(StatusCode::OK), have(body) equal("world!".to_owned()) }
            }
        }
    }
}

#[cfg(test)]
mod conditional_fields {
    use super::*;
    use crate::file_and_error_handler;
    use lets_expect::lets_expect;
    async fn response(kind: u8) -> (StatusCode, String, bool) {
        let root = crate::tests::support::root::TempRoot::new("http_extra");
        std::fs::create_dir_all(&*root).unwrap();
        std::fs::write(root.join("plain.txt"), "world!").unwrap();
        let opts = LeptosOptions::builder()
            .output_name("http_extra")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let app = ntex::web::test::init_service(
            ntex::web::App::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(opts))
                .route("/{tail}*", file_and_error_handler(|_| "missing")),
        )
        .await;
        let initial = ntex::web::test::call_service(
            &app,
            ntex::web::test::TestRequest::with_uri("/plain.txt").to_request(),
        )
        .await;
        let etag = initial.headers().get(header::ETAG).unwrap().clone();
        let mut req = ntex::web::test::TestRequest::with_uri("/plain.txt");
        if kind == 0 {
            req = req.header(header::RANGE, "pages=0-1");
        } else {
            let name = if kind == 1 {
                header::IF_MATCH
            } else {
                header::IF_NONE_MATCH
            };
            req = req.header(name.clone(), "\"unmatched\"").header(name, etag);
        }
        let response = ntex::web::test::call_service(&app, req.to_request()).await;
        let status = response.status();
        let range = response.headers().contains_key(header::CONTENT_RANGE);
        let body = String::from_utf8(ntex::web::test::read_body(response).await.to_vec()).unwrap();
        (status, body, range)
    }
    fn run(kind: u8) -> (StatusCode, String, bool) {
        crate::tests::support::runtime::run(move || response(kind))
    }
    lets_expect! {
        expect(run(0)) as unknown_range_unit { to ignore_it { equal((StatusCode::OK,"world!".to_owned(),false)) } }
        expect(run(kind)) as repeated_validator {
            let kind = 1;
            to accepts_a_matching_if_match_member_on_the_second_line { equal((StatusCode::OK,"world!".to_owned(),false)) }
            when the_condition_is_if_none_match {
                let kind = 2;
                to recognizes_a_matching_member_on_the_second_line { equal((StatusCode::NOT_MODIFIED,"".to_owned(),false)) }
            }
        }
    }
}

async fn boundary_file_response(pre_epoch: bool) -> (StatusCode, String, bool, bool, bool) {
    let root = crate::tests::support::root::TempRoot::new("file_boundary");
    std::fs::create_dir_all(&*root).unwrap();
    let path = root.join("boundary.txt");
    std::fs::write(&path, "world!").unwrap();
    if pre_epoch {
        let modified = std::time::UNIX_EPOCH - std::time::Duration::from_secs(10);
        std::fs::File::open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("file_boundary")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .route("/{tail}*", crate::file_and_error_handler(|_| "missing")),
    )
    .await;
    let mut request = test::TestRequest::with_uri("/boundary.txt");
    if !pre_epoch {
        request = request.header(ntex::http::header::RANGE, "bytes=0-5");
    }
    let response = test::call_service(&app, request.to_request()).await;
    let status = response.status();
    let range = response
        .headers()
        .contains_key(ntex::http::header::CONTENT_RANGE);
    let etag = response.headers().contains_key(ntex::http::header::ETAG);
    let modified = response
        .headers()
        .contains_key(ntex::http::header::LAST_MODIFIED);
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    (status, body, range, etag, modified)
}
lets_expect::lets_expect! {
    expect(support::runtime::run(move || boundary_file_response(false))) as the_full_cover_file_range {
        to keeps_partial_response_semantics { equal((StatusCode::PARTIAL_CONTENT,"world!".to_owned(),true,true,true)) }
    }
}
#[cfg(all(test, unix))]
lets_expect::lets_expect! {
    expect(support::runtime::run(move || boundary_file_response(true))) as the_pre_epoch_file_timestamp {
        to serves_the_file_without_validators { equal((StatusCode::OK,"world!".to_owned(),false,false,false)) }
    }
}

#[cfg(test)]
mod date_ranges {
    use super::*;

    async fn dated_range(condition: &'static str) -> (StatusCode, String, Option<String>) {
        let root = crate::tests::support::root::TempRoot::new("dated_range");
        std::fs::create_dir_all(&*root).unwrap();
        let path = root.join("dated.txt");
        std::fs::write(&path, "world!").unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(784_111_777);
        std::fs::File::open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let options = LeptosOptions::builder()
            .output_name("dated_range")
            .site_root(root.to_string_lossy().into_owned())
            .build();
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options))
                .route("/{tail}*", crate::file_and_error_handler(|_| "missing")),
        )
        .await;
        let request = test::TestRequest::with_uri("/dated.txt")
            .header(header::RANGE, "bytes=1-2")
            .header(header::IF_RANGE, condition)
            .to_request();
        let response = test::call_service(&app, request).await;
        assert_eq!(
            field(response.headers(), header::LAST_MODIFIED).as_deref(),
            Some("Sun, 06 Nov 1994 08:49:37 GMT")
        );
        let status = response.status();
        let range = field(response.headers(), header::CONTENT_RANGE);
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        (status, body, range)
    }

    lets_expect! {
        expect(support::runtime::run(move || dated_range(condition))) as the_date_conditioned_file_range {
            let condition = "Sun, 06 Nov 1994 08:49:37 GMT";
            to serves_the_requested_bytes { equal((StatusCode::PARTIAL_CONTENT, "or".to_owned(), Some("bytes 1-2/6".to_owned()))) }
            when the_condition_date_is_earlier {
                let condition = "Sun, 06 Nov 1994 08:49:36 GMT";
                to serves_the_complete_representation { equal((StatusCode::OK, "world!".to_owned(), None)) }
            }
            when the_condition_date_is_later {
                let condition = "Sun, 06 Nov 1994 08:49:38 GMT";
                to serves_the_complete_representation { equal((StatusCode::OK, "world!".to_owned(), None)) }
            }
        }
    }
}

lets_expect! {
    expect(support::runtime::run(move || file_request(request))) as file_context_on_negotiation_failure {
        let method = HttpMethod::GET;
        let set_status = None;
        let request = FileRequest { method, context: true, set_status, headers: vec![("accept-encoding", "identity;q=0,*;q=0")], ..Default::default() };
        to preserves_the_context_headers_on_get {
            have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal(String::new()),
            have(context) equal(Some("yes".to_owned())), have(vary) equal(vec!["accept-encoding".to_owned()]),
            have(cookies) equal(vec!["session=one; HttpOnly".to_owned(), "csrf=two; SameSite=Lax".to_owned()])
        }
        when the_method_is_head {
            let method = HttpMethod::HEAD;
            to preserves_the_context_headers_on_head {
                have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal(String::new()),
                have(context) equal(Some("yes".to_owned())), have(vary) equal(vec!["accept-encoding".to_owned()]),
                have(cookies) equal(vec!["session=one; HttpOnly".to_owned(), "csrf=two; SameSite=Lax".to_owned()])
            }
        }
        // HEAD is not opened here: the method reads neither the refusal nor its status.
        when the_context_sets_a_status {
            let set_status = Some(StatusCode::IM_A_TEAPOT);
            to keeps_the_406 { have(status) equal(StatusCode::NOT_ACCEPTABLE), have(body) equal(String::new()), have(vary) equal(vec!["accept-encoding".to_owned()]) }
        }
    }
}

/// What `file_and_error_handler_with_context`, whose context sets
/// `Content-Language: de` and `vary` as its `Vary`, answers to a GET of
/// its file of the six bytes `world!`, last modified at
/// `Sun, 06 Nov 1994 08:49:37 GMT`, with the header fields `headers`: the
/// status, the `Content-Language` and the members of `Vary`.
async fn found_file_with_context_fields(
    vary: &'static str,
    headers: Vec<(&'static str, &'static str)>,
) -> (StatusCode, Option<String>, Vec<String>) {
    let root = crate::tests::support::root::TempRoot::new("found_file_with_context_fields");
    let path = root.join("dated.txt");
    std::fs::write(&path, "world!").unwrap();
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(784_111_777);
    std::fs::File::open(&path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
    let options = LeptosOptions::builder()
        .output_name("found_file_with_context_fields")
        .site_root(root.to_string_lossy().into_owned())
        .build();
    let app = test::init_service(
        NtexApp::new()
            .with_config(ntex::web::WebAppConfig::new().set_value(options))
            .route(
                "/{tail}*",
                crate::file_and_error_handler_with_context(
                    move || {
                        let response_options = use_context::<crate::ResponseOptions>().unwrap();
                        response_options.insert_header(
                            header::CONTENT_LANGUAGE,
                            header::HeaderValue::from_static("de"),
                        );
                        response_options
                            .insert_header(header::VARY, header::HeaderValue::from_static(vary));
                    },
                    |_: LeptosOptions| "missing",
                ),
            ),
    )
    .await;
    let mut request = test::TestRequest::with_uri("/dated.txt");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = test::call_service(&app, request.to_request()).await;
    let language = field(response.headers(), header::CONTENT_LANGUAGE);
    let vary = vary_members(response.headers());
    (response.status(), language, vary)
}

lets_expect! {
    expect(support::runtime::run(move || found_file_with_context_fields(vary, headers))) as the_fields_that_the_context_sets_for_a_found_file {
        let vary = "Accept-Encoding";
        let headers = Vec::new();

        to are_sent_with_the_file {
            equal((StatusCode::OK, Some("de".to_owned()), vec!["Accept-Encoding".to_owned()]))
        }

        when the_context_names_another_field_in_vary {
            let vary = "Origin";
            to are_sent_with_the_file_before_accept_encoding {
                equal((StatusCode::OK, Some("de".to_owned()), vec!["Origin".to_owned(), "Accept-Encoding".to_owned()]))
            }
        }

        when a_range_is_served {
            let headers = vec![("range", "bytes=1-2")];
            to are_sent_with_the_part {
                equal((StatusCode::PARTIAL_CONTENT, Some("de".to_owned()), vec!["Accept-Encoding".to_owned()]))
            }

            when the_if_range_of_the_request_is_the_date_of_the_file {
                let headers = vec![("range", "bytes=1-2"), ("if-range", "Sun, 06 Nov 1994 08:49:37 GMT")];
                to are_sent_with_the_part_without_the_language {
                    equal((StatusCode::PARTIAL_CONTENT, None, vec!["Accept-Encoding".to_owned()]))
                }
            }

            when the_if_range_of_the_request_is_another_date {
                let headers = vec![("range", "bytes=1-2"), ("if-range", "Sun, 06 Nov 1994 08:49:36 GMT")];
                to are_sent_with_the_file {
                    equal((StatusCode::OK, Some("de".to_owned()), vec!["Accept-Encoding".to_owned()]))
                }
            }
        }

        when the_copy_of_the_client_is_current {
            let headers = vec![("if-none-match", "*")];
            to are_sent_with_the_304_without_the_language {
                equal((StatusCode::NOT_MODIFIED, None, vec!["Accept-Encoding".to_owned()]))
            }
        }

        when a_precondition_of_the_request_fails {
            let headers = vec![("if-match", "\"other\"")];
            to name_accept_encoding_once_in_the_412_without_the_language {
                equal((StatusCode::PRECONDITION_FAILED, None, vec!["Accept-Encoding".to_owned()]))
            }
        }

        when the_request_accepts_no_coding_of_the_file {
            let headers = vec![("accept-encoding", "identity;q=0,*;q=0")];
            to name_accept_encoding_once_in_the_406_without_the_language {
                equal((StatusCode::NOT_ACCEPTABLE, None, vec!["Accept-Encoding".to_owned()]))
            }
        }
    }
}

/// The status and the body of the response that [`named_file_response`]
/// returns.
#[derive(Debug, PartialEq)]
struct NamedFileResponse {
    status: StatusCode,
    body: String,
}

/// Serves `uri` from a site root whose files are named by the names that the
/// rule for path components accepts or refuses, and by the names that a
/// wrong reading of a request path would give: the package service of its
/// `assets` directory when `package` is set, else the file fallback of the
/// site root.
async fn named_file_response(uri: &'static str, package: bool) -> NamedFileResponse {
    let root = crate::tests::support::root::TempRoot::new("named_file");
    for (name, content) in [
        ("plain.txt", "FILE plain"),
        (".well-known/x", "FILE well-known at the root"),
        ("a/.well-known/x", "FILE well-known below the root"),
        ("a\u{1b}b.txt", "FILE escape"),
        ("a\u{7f}b.txt", "FILE delete"),
        ("a\u{85}b.txt", "FILE next line"),
        ("%2e%2e/plain.txt", "FILE below the directory named %2e%2e"),
        (
            "caf\u{e9}/plain.txt",
            "FILE below the directory whose name ends in U+00E9",
        ),
        (
            "caf\u{fffd}/plain.txt",
            "FILE below the directory whose name ends in U+FFFD",
        ),
        ("caf%E9/plain.txt", "FILE below the directory named caf%E9"),
        ("assets/plain.txt", "FILE package plain"),
        ("assets/.well-known/x", "FILE package well-known"),
        ("assets/a\u{1b}b.txt", "FILE package escape"),
        (
            "assets/caf\u{e9}/plain.txt",
            "FILE package below the directory whose name ends in U+00E9",
        ),
        (
            "assets/caf\u{fffd}/plain.txt",
            "FILE package below the directory whose name ends in U+FFFD",
        ),
        (
            "assets/caf%E9/plain.txt",
            "FILE package below the directory named caf%E9",
        ),
    ] {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let options = |pkg: &str| {
        LeptosOptions::builder()
            .output_name("named_file")
            .site_root(root.to_string_lossy().into_owned())
            .site_pkg_dir(pkg.to_owned())
            .build()
    };
    let app = NtexApp::new()
        .with_config(ntex::web::WebAppConfig::new().set_value(options("")))
        .default_service(ntex::web::to(untaken));
    let app = if package {
        app.service(package_scope(&options("assets")))
    } else {
        app.route(
            "/{tail}*",
            crate::file_and_error_handler::<_, (), ()>(|_: LeptosOptions| {
                view! { <h1>"Not Found Shell"</h1> }
            }),
        )
    };
    let app = test::init_service(app).await;
    let response = test::call_service(&app, test::TestRequest::with_uri(uri).to_request()).await;
    let status = response.status();
    let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    NamedFileResponse { status, body }
}

// A GET request for a file of the site or of the package directory is served
// the file that its path names, and no other file.
lets_expect! {
    expect(support::runtime::run(move || named_file_response(uri, package))) as the_named_file_request {
        let uri = "/plain.txt";
        let package = false;
        let content = "FILE plain";
        to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
        when the_well_known_directory_is_the_first_segment {
            let uri = "/.well-known/x";
            let content = "FILE well-known at the root";
            to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
        }
        when a_segment_is_percent_encoded_twice {
            let uri = "/%252e%252e/plain.txt";
            let content = "FILE below the directory named %2e%2e";
            to serves_the_file_whose_directory_has_the_name_decoded_once { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
        }
        when the_well_known_directory_is_below_the_first_segment {
            let uri = "/a/.well-known/x";
            let content = "FILE well-known below the root";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
        }
        when the_name_holds_a_c0_control_character {
            let uri = "/a%1Bb.txt";
            let content = "FILE escape";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
        }
        when the_name_holds_the_delete_character {
            let uri = "/a%7Fb.txt";
            let content = "FILE delete";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
        }
        when the_name_holds_a_c1_control_character {
            let uri = "/a%C2%85b.txt";
            let content = "FILE next line";
            to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
        }
        when an_escape_of_the_path_is_not_utf8 {
            let uri = "/caf%E9/plain.txt";
            to renders_the_shell_without_a_file { have(status) equal(StatusCode::NOT_FOUND), have(body.clone()) contains_text("Not Found Shell"), have(body) excludes_text("FILE ") }
        }
        when an_escape_of_the_path_is_utf8_beyond_ascii {
            let uri = "/caf%C3%A9/plain.txt";
            let content = "FILE below the directory whose name ends in U+00E9";
            to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
        }
        when the_request_reaches_the_package_service {
            let package = true;
            let uri = "/assets/plain.txt";
            let content = "FILE package plain";
            to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
            when a_single_dot_segment_comes_before_the_file {
                let uri = "/assets/./plain.txt";
                to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
            }
            when the_well_known_directory_is_the_first_segment_of_the_package_directory {
                let uri = "/assets/.well-known/x";
                let content = "FILE package well-known";
                to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
            }
            when the_name_holds_a_c0_control_character {
                let uri = "/assets/a%1Bb.txt";
                let content = "FILE package escape";
                to hides_the_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text(content) }
            }
            when an_escape_of_the_path_is_not_utf8 {
                let uri = "/assets/caf%E9/plain.txt";
                to serves_no_file { have(status) equal(StatusCode::NOT_FOUND), have(body) excludes_text("FILE ") }
            }
            when an_escape_of_the_path_is_utf8_beyond_ascii {
                let uri = "/assets/caf%C3%A9/plain.txt";
                let content = "FILE package below the directory whose name ends in U+00E9";
                to serves_the_file { equal(NamedFileResponse { status: StatusCode::OK, body: content.to_owned() }) }
            }
        }
    }
}

/// What an application whose fallback is the route of
/// `file_and_error_handler` or of `file_and_error_handler_with_context`,
/// mounted with `App::route` at `/{tail}*`, answers by the method of a
/// request, by what lies at its path and by its body.
///
/// The application of `answers` registers, in this order, the
/// pages of `pages` with `LeptosRoutes`, the route of
/// `render_app_async` for `GET` at `/rendered`, and the fallback. Its site
/// holds `hello.txt`, `user/card.txt`, `docs/guide.txt` and `shop/note.txt`, and its payload limit of server
/// functions is `LIMIT`; it registers its `LeptosOptions` but where a
/// context says otherwise. Each answer is asked of the four mounts
/// of `MOUNTS`.
mod methods {
    use super::*;
    use crate::tests::support::{
        http::{Call, Taken},
        wire::{self, Framing, MemoryPeer, Version},
    };
    use crate::{LeptosRoutes, NtexRouteListing};
    use leptos_router::{Method as Listed, SsrMode, static_routes::StaticRoute};
    use ntex::web::{HttpResponse, Route};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    /// The payload limit of server functions of the application, in bytes.
    const LIMIT: usize = 64;

    /// The status of the route that the application registers for the
    /// methods outside `GET` and `HEAD`.
    const OWN: u16 = 299;

    /// The text of the shell of the fallback.
    const SHELL: &str = "Not Found Shell";

    /// The text of the pages of [`pages`].
    const PAGE: &str = "Page Of The Application";

    /// The `Content-Type` of the files of the site, whose names end in
    /// `.txt`.
    const TEXT_TYPE: &str = "text/plain";

    /// The `Content-Type` of a page and of the shell.
    const HTML_TYPE: &str = "text/html; charset=utf-8";

    /// The methods outside `GET` and `HEAD` that no page of [`pages`] lists
    /// but the page `/shop/{tail}*`, which lists `PUT`.
    const UNLISTED: [&str; 5] = ["PUT", "DELETE", "PATCH", "OPTIONS", "PURGE"];

    /// The public name of the fallback.
    #[derive(Clone, Copy, Debug)]
    enum Fallback {
        FileAndErrorHandler,
        FileAndErrorHandlerWithContext,
    }

    /// The receiver of the registration of the pages.
    #[derive(Clone, Copy, Debug)]
    enum Registration {
        App,
        ServiceConfig,
    }

    /// The mounts that each answer is asked of.
    const MOUNTS: [(Fallback, Registration); 4] = [
        (Fallback::FileAndErrorHandler, Registration::App),
        (Fallback::FileAndErrorHandler, Registration::ServiceConfig),
        (Fallback::FileAndErrorHandlerWithContext, Registration::App),
        (
            Fallback::FileAndErrorHandlerWithContext,
            Registration::ServiceConfig,
        ),
    ];

    /// The pages of the application, by their template and their methods,
    /// in the order of their registration.
    fn pages() -> Vec<NtexRouteListing> {
        [
            ("/page", SsrMode::Async, vec![Listed::Get]),
            ("/user/{id}", SsrMode::Async, vec![Listed::Post]),
            (
                "/docs/{tail}*",
                SsrMode::Async,
                vec![Listed::Get, Listed::Post],
            ),
            ("/team/{name}", SsrMode::Async, vec![Listed::Post]),
            (
                "/team/lead",
                SsrMode::Async,
                vec![Listed::Get, Listed::Post],
            ),
            ("/shop/{id}", SsrMode::Async, vec![Listed::Post]),
            ("/shop/{tail}*", SsrMode::Async, vec![Listed::Put]),
        ]
        .into_iter()
        .chain(
            modes()
                .into_iter()
                .map(|mode| (mode_template(&mode), mode, vec![Listed::Get])),
        )
        .map(|(path, mode, methods)| {
            NtexRouteListing::new(path.to_owned(), mode, methods, Vec::new())
        })
        .collect()
    }

    /// A value of each mode of `SsrMode`.
    fn modes() -> Vec<SsrMode> {
        vec![
            SsrMode::OutOfOrder,
            SsrMode::PartiallyBlocked,
            SsrMode::InOrder,
            SsrMode::Async,
            SsrMode::Static(StaticRoute::new()),
        ]
    }

    /// The template of the page of `mode` for `GET`. The match has no
    /// catch-all arm: a mode that `SsrMode` gains fails to compile here, and
    /// [`modes`] is then to be reviewed for it.
    fn mode_template(mode: &SsrMode) -> &'static str {
        match mode {
            SsrMode::OutOfOrder => "/mode/out-of-order",
            SsrMode::PartiallyBlocked => "/mode/partially-blocked",
            SsrMode::InOrder => "/mode/in-order",
            SsrMode::Async => "/mode/async",
            SsrMode::Static(_) => "/mode/static",
        }
    }

    fn page() -> impl IntoView {
        PAGE
    }

    /// What lies at the path of a request.
    #[derive(Clone, Copy, Debug)]
    enum Target {
        /// `/missing`: no file, no page and no route of the application.
        Nothing,
        /// `/hello.txt`: a file of the site.
        AFile,
        /// `/page`: the template `/page` of a page for `GET`.
        APage,
        /// `/user/7`: the template `/user/{id}` of a page for `POST`.
        AParameterTemplate,
        /// `/docs/a/b`: the template `/docs/{tail}*` of a page for `GET`
        /// and `POST`.
        ATailTemplate,
        /// `/team/lead`: the templates `/team/{name}`, of a page for `POST`,
        /// and `/team/lead`, of a page for `GET` and `POST`.
        TwoTemplates,
        /// `/shop/cart`: the templates `/shop/{id}`, of a page for `POST`,
        /// and `/shop/{tail}*`, of a page for `PUT`.
        TwoTemplatesWithoutGet,
        /// `/user/card.txt`: a file of the site, at the template
        /// `/user/{id}` of a page for `POST`.
        AFileAtATemplate,
        /// `/docs/guide.txt`: a file of the site, at the template
        /// `/docs/{tail}*` of a page for `GET` and `POST`.
        AFileAtATemplateOfGet,
        /// `/shop/note.txt`: a file of the site, at the templates
        /// `/shop/{id}`, of a page for `POST`, and `/shop/{tail}*`, of a page
        /// for `PUT`.
        AFileAtTwoTemplatesWithoutGet,
        /// The template of the page for `GET` of each mode of [`modes`],
        /// each at its own path.
        APageOfEachMode,
        /// `/hello.txt`, asked by a request that refuses each coding of the
        /// file.
        AFileWhoseCodingsTheRequestRefuses,
        /// `/rendered`: the route of `render_app_async` for `GET` that the
        /// application registers with `App::route`.
        AnApplicationRoute,
        /// `/pkg/app.js`: a file of the package directory of the scope of
        /// `site_pkg_dir_service`, which the application of
        /// [`two_posts_on_one_connection`] registers.
        AFileOfThePackageDirectory,
        /// `/pkg`: the path of the package directory of that scope without
        /// a trailing `/`.
        ThePackageDirectory,
        /// `/go.html`: the file of the page `/go`, which [`answers`]
        /// publishes.
        APublishedPage,
        /// `/user/go.html`: the file of the page `/user/go`, which
        /// [`answers`] publishes, at the template `/user/{id}` of a page for
        /// `POST`.
        APublishedPageAtATemplate,
    }

    impl Target {
        /// The header lines of the requests.
        fn headers(self) -> Vec<(&'static str, &'static str)> {
            match self {
                Self::AFileWhoseCodingsTheRequestRefuses => {
                    vec![("accept-encoding", "identity;q=0, *;q=0")]
                }
                _ => Vec::new(),
            }
        }

        /// The paths of the requests.
        fn paths(self) -> Vec<&'static str> {
            let path = match self {
                Self::Nothing => "/missing",
                Self::AFile | Self::AFileWhoseCodingsTheRequestRefuses => "/hello.txt",
                Self::APage => "/page",
                Self::AParameterTemplate => "/user/7",
                Self::ATailTemplate => "/docs/a/b",
                Self::TwoTemplates => "/team/lead",
                Self::TwoTemplatesWithoutGet => "/shop/cart",
                Self::AFileAtATemplate => "/user/card.txt",
                Self::AFileAtATemplateOfGet => "/docs/guide.txt",
                Self::AFileAtTwoTemplatesWithoutGet => "/shop/note.txt",
                Self::APageOfEachMode => return modes().iter().map(mode_template).collect(),
                Self::AnApplicationRoute => "/rendered",
                Self::AFileOfThePackageDirectory => "/pkg/app.js",
                Self::ThePackageDirectory => "/pkg",
                Self::APublishedPage => "/go.html",
                Self::APublishedPageAtATemplate => "/user/go.html",
            };
            vec![path]
        }

        /// The methods outside `GET` and `HEAD` of the requests to the path:
        /// those of [`UNLISTED`] that no page at the path lists, and `POST`
        /// where no page at the path lists it.
        fn methods(self) -> Vec<&'static str> {
            let listed: &[&str] = match self {
                Self::TwoTemplatesWithoutGet | Self::AFileAtTwoTemplatesWithoutGet => &["PUT"],
                _ => &[],
            };
            let post = match self {
                Self::Nothing
                | Self::AFile
                | Self::APage
                | Self::APageOfEachMode
                | Self::AFileWhoseCodingsTheRequestRefuses
                | Self::AnApplicationRoute
                | Self::AFileOfThePackageDirectory
                | Self::ThePackageDirectory
                | Self::APublishedPage => Some("POST"),
                Self::AParameterTemplate
                | Self::ATailTemplate
                | Self::TwoTemplates
                | Self::AFileAtATemplate
                | Self::AFileAtATemplateOfGet
                | Self::TwoTemplatesWithoutGet
                | Self::AFileAtTwoTemplatesWithoutGet
                | Self::APublishedPageAtATemplate => None,
            };
            post.into_iter()
                .chain(
                    UNLISTED
                        .into_iter()
                        .filter(|method| !listed.contains(method)),
                )
                .collect()
        }
    }

    /// The body of a request.
    #[derive(Clone, Copy, Debug)]
    enum RequestBody {
        None,
        /// Two chunks of 16 bytes: within [`LIMIT`].
        WithinTheLimit,
        /// Eight chunks of 16 bytes: beyond [`LIMIT`].
        BeyondTheLimit,
        /// Two chunks of 16 bytes, in a request with a `Connection` field
        /// whose value is `upgrade`, for which the test request builder of
        /// ntex sets the upgrade flag of the head that `RequestHead::upgrade`
        /// reads.
        WithinTheLimitWithTheUpgradeFlag,
    }

    /// Whether the application registers its `LeptosOptions`.
    #[derive(Clone, Copy, Debug)]
    enum State {
        WithLeptosOptions,
        WithoutLeptosOptions,
    }

    /// Where the route of the application for the methods of
    /// [`Target::methods`] lies against the path of the request.
    #[derive(Clone, Copy, Debug)]
    enum Place {
        TheSamePath,
        /// `/{tail}*`.
        ATail,
    }

    /// When the application registers its route for the methods of
    /// [`Target::methods`].
    #[derive(Clone, Copy, Debug)]
    enum Order {
        BeforeThePages,
        AfterThePages,
        AfterTheFallback,
    }

    /// The content of an answer.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Content {
        Empty,
        /// A body that holds [`SHELL`].
        Shell,
        /// A body that holds [`PAGE`].
        Page,
        Text(String),
    }

    /// What a client receives; what the application took of the body of the
    /// request by the time it answered and while its answer was read, `None`
    /// for a request without a body;
    /// and whether the shell or the `additional_context` of the fallback ran.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Answer {
        status: u16,
        allow: Option<String>,
        content_type: Option<String>,
        content: Content,
        taken: Option<Taken>,
        application_code_ran: bool,
    }

    /// The fallback of `fallback`, whose shell and `additional_context` set
    /// `ran`.
    fn fallback_route(fallback: Fallback, ran: Arc<AtomicBool>) -> Route<()> {
        let shell = {
            let ran = ran.clone();
            move |_: LeptosOptions| {
                ran.store(true, Ordering::SeqCst);
                view! { <h1>"Not Found Shell"</h1> }
            }
        };
        match fallback {
            Fallback::FileAndErrorHandler => crate::file_and_error_handler(shell),
            Fallback::FileAndErrorHandlerWithContext => crate::file_and_error_handler_with_context(
                move || ran.store(true, Ordering::SeqCst),
                shell,
            ),
        }
    }

    /// The guard of the route of the application: it takes a request of one
    /// of its methods.
    struct OwnMethods(Vec<HttpMethod>);

    impl ntex::web::guard::Guard for OwnMethods {
        fn check(&self, request: &ntex::http::RequestHead) -> bool {
            self.0.contains(&request.method)
        }
    }

    /// The route of the application for `methods`, answered with [`OWN`].
    fn own_route(methods: &[&'static str]) -> Route<()> {
        let methods = methods
            .iter()
            .map(|method| HttpMethod::from_bytes(method.as_bytes()).unwrap())
            .collect();
        ntex::web::route()
            .guard(OwnMethods(methods))
            .to(|| async { HttpResponse::builder(StatusCode::from_u16(OWN).unwrap()).build() })
    }

    /// The answers to `requests`, each a method and a body, to each path of
    /// `target` with its header lines, named by the method and the path, from
    /// the application of `mount` whose state is `state`, which registers its
    /// route for the methods of [`Target::methods`] of `target` as `own` says,
    /// [`Place::TheSamePath`] being the first path of `target`.
    async fn answers(
        mount: (Fallback, Registration),
        state: State,
        own: Option<(Place, Order)>,
        target: Target,
        requests: &[(&'static str, RequestBody)],
    ) -> Vec<(String, Answer)> {
        let parent = crate::tests::support::root::TempRoot::new("fallback_methods");
        std::fs::create_dir_all(parent.join("user")).unwrap();
        std::fs::create_dir_all(parent.join("docs")).unwrap();
        std::fs::create_dir_all(parent.join("shop")).unwrap();
        std::fs::write(parent.join("hello.txt"), "world!").unwrap();
        std::fs::write(parent.join("user/card.txt"), "card").unwrap();
        std::fs::write(parent.join("docs/guide.txt"), "guide").unwrap();
        std::fs::write(parent.join("shop/note.txt"), "note").unwrap();
        let options = LeptosOptions::builder()
            .output_name("fallback_methods")
            .site_root(parent.to_string_lossy().into_owned())
            .build();
        let published = match target {
            Target::APublishedPage => Some("/go"),
            Target::APublishedPageAtATemplate => Some("/user/go"),
            _ => None,
        };
        if let Some(page) = published {
            let response = crate::ResponseOptions::default();
            response.set_status(StatusCode::FOUND);
            crate::static_routes::publication_fixture::publish(
                &options,
                Some(response),
                page,
                "Published Page".to_owned(),
            )
            .await
            .expect("the page of the target is published");
        }
        let paths = target.paths();
        let own = own.map(|(place, order)| {
            let pattern = match place {
                Place::TheSamePath => paths[0],
                Place::ATail => "/{tail}*",
            };
            (pattern, order)
        });
        let (fallback, registration) = mount;
        let ran = Arc::new(AtomicBool::new(false));
        let mut config = ntex::web::WebAppConfig::new()
            .set_value(crate::LeptosServerFnConfig::new().with_payload_limit(LIMIT));
        if let State::WithLeptosOptions = state {
            config = config.set_value(options);
        }
        let app = NtexApp::new().with_config(config);
        // `LeptosRoutes` on an `App` takes no route registered before it, so
        // a route before the pages goes through the `ServiceConfig`.
        let mut app = match (registration, own) {
            (Registration::App, Some((_, Order::BeforeThePages)))
            | (Registration::ServiceConfig, _) => app.configure(|cfg| {
                if let Some((pattern, Order::BeforeThePages)) = own {
                    cfg.route(pattern, own_route(&target.methods()));
                }
                cfg.leptos_routes(pages(), page);
            }),
            (Registration::App, _) => app.leptos_routes(pages(), page),
        };
        if let Some((pattern, Order::AfterThePages)) = own {
            app = app.route(pattern, own_route(&target.methods()));
        }
        app = app
            .route("/rendered", crate::render_app_async(page, Listed::Get))
            .route("/{tail}*", fallback_route(fallback, ran.clone()));
        if let Some((pattern, Order::AfterTheFallback)) = own {
            app = app.route(pattern, own_route(&target.methods()));
        }
        let app = test::init_service(app).await;
        let mut answers = Vec::new();
        for path in paths {
            for &(method, body) in requests {
                let mut request = test::TestRequest::with_uri(path)
                    .method(HttpMethod::from_bytes(method.as_bytes()).unwrap());
                for (name, value) in target.headers() {
                    request = request.header(name, value);
                }
                let flagged = matches!(body, RequestBody::WithinTheLimitWithTheUpgradeFlag);
                if flagged {
                    request = request.header(header::CONNECTION, "upgrade");
                }
                let request = request.to_request();
                assert_eq!(
                    request.head().upgrade(),
                    flagged,
                    "a request of the fallback specifications has the upgrade flag exactly for RequestBody::WithinTheLimitWithTheUpgradeFlag"
                );
                let chunks = match body {
                    RequestBody::None => None,
                    RequestBody::WithinTheLimit | RequestBody::WithinTheLimitWithTheUpgradeFlag => {
                        Some(2)
                    }
                    RequestBody::BeyondTheLimit => Some(8),
                };
                ran.store(false, Ordering::SeqCst);
                let (answer, taken) = match chunks {
                    Some(chunks) => {
                        let (answer, taken) =
                            support::http::answered_to_a_body(&app, request, chunks).await;
                        (answer, Some(taken))
                    }
                    None => (support::http::answer(&app, request).await, None),
                };
                let allow = joined(answer.head.values("allow"));
                let content_type = joined(answer.head.values("content-type"));
                let status = answer.head.status;
                let body = String::from_utf8(answer.body).unwrap();
                let content = if body.is_empty() {
                    Content::Empty
                } else if body.contains(SHELL) {
                    Content::Shell
                } else if body.contains(PAGE) {
                    Content::Page
                } else {
                    Content::Text(body)
                };
                answers.push((
                    format!("{method} {path}"),
                    Answer {
                        status,
                        allow,
                        content_type,
                        content,
                        taken,
                        application_code_ran: ran.load(Ordering::SeqCst),
                    },
                ));
            }
        }
        answers
    }

    /// Each answer of [`answers`] on each mount of [`MOUNTS`], named also by
    /// its mount.
    async fn on_each_mount(
        state: State,
        own: Option<(Place, Order)>,
        target: Target,
        requests: Vec<(&'static str, RequestBody)>,
    ) -> Vec<(String, Answer)> {
        let mut all = Vec::new();
        for mount in MOUNTS {
            for (name, answer) in answers(mount, state, own, target, &requests).await {
                all.push((format!("{name} on {mount:?}"), answer));
            }
        }
        all
    }

    /// The answers to a request of each method of [`Target::methods`] with
    /// `body` to each path of `target`, from the application whose state is
    /// `state`.
    async fn other_method_answers(
        target: Target,
        body: RequestBody,
        state: State,
    ) -> Vec<(String, Answer)> {
        let requests = target
            .methods()
            .into_iter()
            .map(|method| (method, body))
            .collect();
        on_each_mount(state, None, target, requests).await
    }

    /// The statuses of the answers to a request of each method of
    /// [`Target::methods`] with a body within [`LIMIT`] to the path of
    /// `target`, from the application that registers its route for those
    /// methods at `place` as `order` says.
    async fn own_route_answers(target: Target, place: Place, order: Order) -> Vec<(String, u16)> {
        let requests = target
            .methods()
            .into_iter()
            .map(|method| (method, RequestBody::WithinTheLimit))
            .collect();
        on_each_mount(
            State::WithLeptosOptions,
            Some((place, order)),
            target,
            requests,
        )
        .await
        .into_iter()
        .map(|(name, answer)| (name, answer.status))
        .collect()
    }

    /// The answers to a request of `method` with `body` to the path of
    /// `target`.
    async fn get_or_head_answers(
        target: Target,
        method: &'static str,
        body: RequestBody,
    ) -> Vec<(String, Answer)> {
        on_each_mount(State::WithLeptosOptions, None, target, vec![(method, body)]).await
    }

    /// An answer without a `Content-Type` and with an empty body, after
    /// which neither the shell nor the `additional_context` of the fallback
    /// ran.
    fn answer(status: u16, allow: Option<&str>, taken: Option<Taken>) -> Answer {
        Answer {
            status,
            allow: allow.map(str::to_owned),
            content_type: None,
            content: Content::Empty,
            taken,
            application_code_ran: false,
        }
    }

    /// That the status, `Allow`, `Content-Type` and content of each named
    /// answer of a subject equal `status`, `allow`, `content_type` and
    /// `content`, naming those that differ.
    fn each_response(
        status: u16,
        allow: Option<&str>,
        content_type: &str,
        content: Content,
    ) -> impl Fn(&Vec<(String, Answer)>) -> lets_expect::AssertionResult {
        let expected = (
            status,
            allow.map(str::to_owned),
            Some(content_type.to_owned()),
            content,
        );
        move |all| {
            let seen = all
                .iter()
                .map(|(name, answer)| {
                    let response = (
                        answer.status,
                        answer.allow.clone(),
                        answer.content_type.clone(),
                        answer.content.clone(),
                    );
                    (name.clone(), response)
                })
                .collect();
            each_equal(expected.clone())(&seen)
        }
    }

    /// That each named value of a subject equals `expected`, naming those
    /// that differ.
    fn each_equal<T: PartialEq + std::fmt::Debug>(
        expected: T,
    ) -> impl Fn(&Vec<(String, T)>) -> lets_expect::AssertionResult {
        move |all| {
            let failures = all
                .iter()
                .filter(|(_, value)| *value != expected)
                .map(|(name, value)| format!("{name}: {value:?}, expected {expected:?}"))
                .collect::<Vec<_>>();
            if all.is_empty() {
                Err(lets_expect::AssertionError::new(vec![
                    "no answers".to_owned(),
                ]))
            } else if failures.is_empty() {
                Ok(())
            } else {
                Err(lets_expect::AssertionError::new(failures))
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || other_method_answers(target, body, state))) as the_answer_of_the_fallback_to_a_method_other_than_get_or_head {
            let target = Target::Nothing;
            let body = RequestBody::WithinTheLimit;
            let state = State::WithLeptosOptions;
            to is_an_empty_404_after_the_body_is_read { each_equal(answer(404, None, Some(Taken::whole(2)))) }
            when the_request_has_no_body {
                let body = RequestBody::None;
                to is_an_empty_404 { each_equal(answer(404, None, None)) }
            }
            when the_body_exceeds_the_payload_limit {
                let body = RequestBody::BeyondTheLimit;
                to is_an_empty_404_that_leaves_the_rest_of_the_body { each_equal(answer(404, None, Some(Taken::left_after(5)))) }
            }
            when the_request_carries_the_connection {
                let body = RequestBody::WithinTheLimitWithTheUpgradeFlag;
                to is_an_empty_404_without_reading_the_body { each_equal(answer(404, None, Some(Taken::NOTHING))) }
            }
            when the_application_state_has_no_leptos_options {
                let state = State::WithoutLeptosOptions;
                to is_an_empty_500_after_the_body_is_read { each_equal(answer(500, None, Some(Taken::whole(2)))) }
                when the_path_is_a_file {
                    let target = Target::AFile;
                    to is_an_empty_500_after_the_body_is_read { each_equal(answer(500, None, Some(Taken::whole(2)))) }
                }
            }
            when the_path_is_a_file {
                let target = Target::AFile;
                to is_a_405_that_allows_get_and_head_after_the_body_is_read { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::whole(2)))) }
                when the_request_has_no_body {
                    let body = RequestBody::None;
                    to is_a_405_that_allows_get_and_head { each_equal(answer(405, Some("GET, HEAD"), None)) }
                }
                when the_body_exceeds_the_payload_limit {
                    let body = RequestBody::BeyondTheLimit;
                    to is_a_405_that_leaves_the_rest_of_the_body { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::left_after(5)))) }
                }
                when the_request_carries_the_connection {
                    let body = RequestBody::WithinTheLimitWithTheUpgradeFlag;
                    to is_a_405_that_allows_get_and_head_without_reading_the_body { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::NOTHING))) }
                }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to is_a_405_that_allows_the_methods_of_the_page_after_the_body_is_read { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::whole(2)))) }
                when the_request_has_no_body {
                    let body = RequestBody::None;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("GET, HEAD"), None)) }
                }
                when the_body_exceeds_the_payload_limit {
                    let body = RequestBody::BeyondTheLimit;
                    to is_a_405_that_leaves_the_rest_of_the_body { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::left_after(5)))) }
                }
            }
            when the_path_matches_a_template_with_a_parameter {
                let target = Target::AParameterTemplate;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("POST"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_a_template_with_a_tail_match {
                let target = Target::ATailTemplate;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("GET, HEAD, POST"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_the_templates_of_two_pages {
                let target = Target::TwoTemplates;
                to is_a_405_that_allows_the_methods_of_both_each_once { each_equal(answer(405, Some("POST, GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_matches_the_templates_of_two_pages_that_do_not_list_get {
                let target = Target::TwoTemplatesWithoutGet;
                to is_a_405_that_allows_the_methods_of_both { each_equal(answer(405, Some("POST, PUT"), Some(Taken::whole(2)))) }
            }
            when the_path_is_a_file_whose_codings_the_request_refuses {
                let target = Target::AFileWhoseCodingsTheRequestRefuses;
                to is_a_405_that_allows_get_and_head { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_is_a_file_at_the_template_of_a_page {
                let target = Target::AFileAtATemplate;
                to is_a_405_that_allows_get_and_head_and_then_the_methods_of_the_page { each_equal(answer(405, Some("GET, HEAD, POST"), Some(Taken::whole(2)))) }
                when the_page_lists_get {
                    let target = Target::AFileAtATemplateOfGet;
                    to is_a_405_that_allows_each_method_once { each_equal(answer(405, Some("GET, HEAD, POST"), Some(Taken::whole(2)))) }
                }
                when the_file_is_at_the_templates_of_two_pages {
                    let target = Target::AFileAtTwoTemplatesWithoutGet;
                    to is_a_405_that_allows_get_and_head_and_then_the_methods_of_both { each_equal(answer(405, Some("GET, HEAD, POST, PUT"), Some(Taken::whole(2)))) }
                }
            }
            when the_path_matches_the_template_of_a_page_of_each_mode {
                let target = Target::APageOfEachMode;
                to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("GET, HEAD"), Some(Taken::whole(2)))) }
            }
            when the_path_is_that_of_a_route_that_the_application_registers_with_render_app_async {
                let target = Target::AnApplicationRoute;
                to is_an_empty_404_after_the_body_is_read { each_equal(answer(404, None, Some(Taken::whole(2)))) }
            }
            when the_path_is_the_file_of_a_published_page {
                let target = Target::APublishedPage;
                to is_an_empty_404_after_the_body_is_read { each_equal(answer(404, None, Some(Taken::whole(2)))) }
                when the_file_is_at_the_template_of_a_page {
                    let target = Target::APublishedPageAtATemplate;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("POST"), Some(Taken::whole(2)))) }
                }
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || own_route_answers(target, place, order))) as the_answer_to_a_method_other_than_get_or_head_for_which_the_application_registers_a_route {
            let target = Target::Nothing;
            let place = Place::TheSamePath;
            let order = Order::BeforeThePages;
            to comes_from_the_route_of_the_application { each_equal(OWN) }
            when the_route_is_registered_after_the_pages {
                let order = Order::AfterThePages;
                to comes_from_the_route_of_the_application { each_equal(OWN) }
            }
            when the_route_is_registered_after_the_fallback {
                let order = Order::AfterTheFallback;
                to comes_from_the_fallback { each_equal(404) }
            }
            when the_route_is_at_a_tail_match {
                let place = Place::ATail;
                to comes_from_the_route_of_the_application { each_equal(OWN) }
                when the_route_is_registered_after_the_pages {
                    let order = Order::AfterThePages;
                    to comes_from_the_route_of_the_application { each_equal(OWN) }
                }
                when the_route_is_registered_after_the_fallback {
                    let order = Order::AfterTheFallback;
                    to comes_from_the_fallback { each_equal(404) }
                }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to comes_from_the_route_of_the_application { each_equal(OWN) }
                when the_route_is_registered_after_the_pages {
                    let order = Order::AfterThePages;
                    to comes_from_the_route_of_the_application { each_equal(OWN) }
                }
                when the_route_is_registered_after_the_fallback {
                    // The router of ntex keeps the resources of one pattern
                    // together, in the place of the first of them: it tries
                    // this route with the page `/page`, before the fallback
                    // (`Tree::insert_path` of ntex-router 2.3.0).
                    let order = Order::AfterTheFallback;
                    to comes_from_the_route_of_the_application_which_ntex_tries_with_the_page { each_equal(OWN) }
                }
                when the_route_is_at_a_tail_match {
                    let place = Place::ATail;
                    to comes_from_the_route_of_the_application { each_equal(OWN) }
                    when the_route_is_registered_after_the_pages {
                        let order = Order::AfterThePages;
                        to comes_from_the_route_of_the_application { each_equal(OWN) }
                    }
                    when the_route_is_registered_after_the_fallback {
                        let order = Order::AfterTheFallback;
                        to comes_from_the_fallback { each_equal(405) }
                    }
                }
            }
        }
    }

    lets_expect! {
        expect(support::runtime::run(move || get_or_head_answers(target, method, body))) as the_answer_to_get_or_head {
            let target = Target::AFile;
            let method = "GET";
            let body = RequestBody::None;
            to serves_the_file { each_response(200, None, TEXT_TYPE, Content::Text("world!".to_owned())) }
            when the_method_is_head {
                let method = "HEAD";
                to answers_as_for_get { each_response(200, None, TEXT_TYPE, Content::Text("world!".to_owned())) }
            }
            when the_request_has_a_body {
                let body = RequestBody::WithinTheLimit;
                to serves_the_file { each_response(200, None, TEXT_TYPE, Content::Text("world!".to_owned())) }
            }
            when the_file_is_at_the_template_of_a_page_that_does_not_list_get {
                let target = Target::AFileAtATemplate;
                to serves_the_file { each_response(200, None, TEXT_TYPE, Content::Text("card".to_owned())) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(200, None, TEXT_TYPE, Content::Text("card".to_owned())) }
                }
            }
            when the_file_is_at_the_templates_of_two_pages_that_do_not_list_get {
                let target = Target::AFileAtTwoTemplatesWithoutGet;
                to serves_the_file { each_response(200, None, TEXT_TYPE, Content::Text("note".to_owned())) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(200, None, TEXT_TYPE, Content::Text("note".to_owned())) }
                }
            }
            when the_file_is_at_the_template_of_a_page_that_lists_get {
                let target = Target::AFileAtATemplateOfGet;
                to comes_from_the_page { each_response(200, None, HTML_TYPE, Content::Page) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(200, None, HTML_TYPE, Content::Page) }
                }
            }
            when the_path_has_no_file {
                let target = Target::Nothing;
                to renders_the_shell_with_404 { each_response(404, None, HTML_TYPE, Content::Shell) }
                when the_method_is_head {
                    let method = "HEAD";
                    to answers_as_for_get { each_response(404, None, HTML_TYPE, Content::Shell) }
                }
                when the_request_has_a_body {
                    let body = RequestBody::WithinTheLimit;
                    to renders_the_shell_with_404 { each_response(404, None, HTML_TYPE, Content::Shell) }
                }
                when the_path_matches_the_template_of_a_page_that_does_not_list_get {
                    let target = Target::AParameterTemplate;
                    to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("POST"), None)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405_that_allows_the_methods_of_the_page { each_equal(answer(405, Some("POST"), None)) }
                    }
                }
                when the_path_matches_the_templates_of_two_pages_that_do_not_list_get {
                    let target = Target::TwoTemplatesWithoutGet;
                    to is_a_405_that_allows_the_methods_of_both { each_equal(answer(405, Some("POST, PUT"), None)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405_that_allows_the_methods_of_both { each_equal(answer(405, Some("POST, PUT"), None)) }
                    }
                }
                when the_path_matches_the_template_of_a_page_that_lists_get {
                    let target = Target::APage;
                    to comes_from_the_page { each_response(200, None, HTML_TYPE, Content::Page) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to answers_as_for_get { each_response(200, None, HTML_TYPE, Content::Page) }
                    }
                }
            }
        }
    }

    /// The payload limit of server functions of the application of
    /// [`two_posts_on_one_connection`], in bytes.
    const WIRE_LIMIT: usize = 2 * 1024 * 1024;

    /// The statuses of the answers to two `POST` requests with a body of
    /// 1 MiB to the path of `target`, the second sent after the answer to the
    /// first, over one HTTP/1.1 connection to the application of the wiring
    /// of the README, which mounts `site_pkg_dir_service` for the directory
    /// `pkg` and `file_and_error_handler`, whose site holds `hello.txt` and
    /// `pkg/app.js`, with a payload
    /// limit of server functions of [`WIRE_LIMIT`]; `Err` of the message of a
    /// run that failed, such as the one of a connection that the server ended
    /// before the second answer.
    fn two_posts_on_one_connection(target: Target) -> Result<Vec<u16>, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::tests::support::runtime::run(move || async move {
                let parent = crate::tests::support::root::TempRoot::new("fallback_methods_wire");
                std::fs::write(parent.join("hello.txt"), "world!").unwrap();
                std::fs::create_dir(parent.join("pkg")).unwrap();
                std::fs::write(parent.join("pkg/app.js"), "console.log(1);").unwrap();
                let options = LeptosOptions::builder()
                    .output_name("fallback_methods_wire")
                    .site_root(parent.to_string_lossy().into_owned())
                    .site_pkg_dir("pkg")
                    .build();
                let mut peer = MemoryPeer::serve(
                    NtexApp::new()
                        .with_config(
                            ntex::web::WebAppConfig::new()
                                .set_value(options.clone())
                                .set_value(
                                    crate::LeptosServerFnConfig::new()
                                        .with_payload_limit(WIRE_LIMIT),
                                ),
                        )
                        .configure(|cfg| {
                            cfg.service(crate::site_pkg_dir_service::<(), ()>(&options));
                            crate::register_leptos_routes(cfg, pages(), page);
                        })
                        .route(
                            "/{tail}*",
                            crate::file_and_error_handler::<_, (), ()>(
                                |_: LeptosOptions| view! { <h1>"Not Found Shell"</h1> },
                            ),
                        ),
                )
                .await;
                let [path] = target.paths()[..] else {
                    panic!("the wire table asks one path of each target");
                };
                let call = Call::post(path).body([vec![b'a'; 1024 * 1024]]);
                let mut statuses = Vec::new();
                for _ in 0..2 {
                    peer.send(&wire::request(
                        &call,
                        Version::Http11,
                        Framing::ContentLength,
                    ));
                    statuses.push(peer.response(&call).await.head.status);
                }
                drop(parent);
                statuses
            })
        }))
        .map_err(|payload| {
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| {
                    payload
                        .downcast_ref::<&str>()
                        .map(|text| (*text).to_owned())
                })
                .unwrap_or_else(|| "the run failed with a payload that is not text".to_owned())
        })
    }

    lets_expect! {
        expect(two_posts_on_one_connection(target)) as the_answers_to_two_posts_with_a_body_on_one_connection {
            let target = Target::Nothing;
            to are_both_404 { equal(Ok(vec![404, 404])) }
            when the_path_is_a_file {
                let target = Target::AFile;
                to are_both_405 { equal(Ok(vec![405, 405])) }
            }
            when the_path_matches_the_template_of_a_page {
                let target = Target::APage;
                to are_both_405 { equal(Ok(vec![405, 405])) }
            }
            when the_path_is_a_file_of_the_package_directory {
                let target = Target::AFileOfThePackageDirectory;
                to are_both_405 { equal(Ok(vec![405, 405])) }
            }
            when the_path_is_the_package_directory_without_a_trailing_slash {
                let target = Target::ThePackageDirectory;
                to are_both_405 { equal(Ok(vec![405, 405])) }
            }
        }
    }
}

/// Where the application registers `site_pkg_dir_service` for the directory
/// `pkg`.
#[derive(Clone, Copy, Debug)]
enum Mount {
    /// With `App::service`.
    TheApp,
    /// Inside `scope("/app")`.
    AScope,
    /// Inside `scope("/pkg")`, a scope with the name of the directory.
    AScopeWithTheNameOfTheDirectory,
    /// Inside `scope("/{tail}")`, a scope whose path is a parameter with the
    /// name of the tail match of the route of the package scope, asked with
    /// the value `app.js`, the name of a file of the directory.
    AScopeOfAParameterNamedTail,
    /// Inside `scope("/v1")`, inside `scope("/app")`.
    TwoScopes,
}

/// How the path of a request spells the segment of the directory `pkg`.
#[derive(Clone, Copy, Debug)]
enum Spelling {
    /// `pkg`.
    AsNamed,
    /// `%70kg`, which percent-encodes its first letter.
    PercentEncoded,
}

/// What follows the segment of the directory in the paths that
/// [`package_mount_answers`] asks for, in the order of its answers: paths of
/// one and of three segments, the directory itself with and without a
/// trailing `/`, and paths of one and of two segments whose last segment
/// `%2561pp.js` is `%61pp.js` decoded once and `app.js` decoded twice, where
/// the directory holds a file for each of the four names.
const BELOW_THE_PACKAGE_DIRECTORY: [&str; 6] = [
    "/app.js",
    "/snippets/dep/inline0.js",
    "/",
    "",
    "/%2561pp.js",
    "/snippets/%2561pp.js",
];

/// The files of the directory `pkg` of [`package_mount_answers`]. The body
/// of each is `FILE pkg/` and its name, so their lengths differ from each
/// other.
const PACKAGE_FILES: [&str; 6] = [
    "app.js",
    "snippets/dep/inline0.js",
    "pkg/app.js",
    "%61pp.js",
    "snippets/%61pp.js",
    "snippets/app.js",
];

/// The methods other than `GET` and `HEAD` of the requests of
/// [`package_mount_answers`], in the order of its answers.
const OTHER_METHODS: [&str; 6] = ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "PURGE"];

/// The answers of [`package_mount_answers`].
#[derive(Debug)]
struct MountAnswers {
    /// For each path below the directory, the method, the status, the size
    /// of the body that the response reports and the body of the answer to
    /// `GET` and to `HEAD`.
    files: Vec<(&'static str, &'static str, u16, BodySize, String)>,
    /// For each path below the directory, each method of [`OTHER_METHODS`],
    /// the status and the `Allow` field of the answer.
    other_methods: Vec<(&'static str, &'static str, u16, Option<String>)>,
}

/// The answers to requests of `GET`, `HEAD` and each method of
/// [`OTHER_METHODS`] for each path of [`BELOW_THE_PACKAGE_DIRECTORY`] below
/// the directory `pkg`, spelled as `spelling` says, from an application
/// whose default service answers `418` and which registers
/// `site_pkg_dir_service` for that directory where `mount` says. The
/// directory holds the files of [`PACKAGE_FILES`].
async fn package_mount_answers(mount: Mount, spelling: Spelling) -> MountAnswers {
    let root = crate::tests::support::root::TempRoot::new("package_mount");
    for file in PACKAGE_FILES {
        let path = root.join("pkg").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("FILE pkg/{file}")).unwrap();
    }
    let options = LeptosOptions::builder()
        .output_name("package_mount")
        .site_root(root.to_string_lossy().into_owned())
        .site_pkg_dir("pkg")
        .build();
    let package = crate::site_pkg_dir_service::<(), ()>(&options);
    let app = NtexApp::new().default_service(ntex::web::to(|| async {
        ntex::web::HttpResponse::builder(StatusCode::IM_A_TEAPOT).build()
    }));
    // The part of the path of a request before the segment of the directory.
    let prefix = match mount {
        Mount::TheApp => "",
        Mount::AScope => "/app",
        Mount::AScopeWithTheNameOfTheDirectory => "/pkg",
        Mount::AScopeOfAParameterNamedTail => "/app.js",
        Mount::TwoScopes => "/app/v1",
    };
    let app = match mount {
        Mount::TheApp => app.service(package),
        Mount::AScope => app.service(ntex::web::scope("/app").service(package)),
        Mount::AScopeWithTheNameOfTheDirectory => {
            app.service(ntex::web::scope("/pkg").service(package))
        }
        Mount::AScopeOfAParameterNamedTail => {
            app.service(ntex::web::scope("/{tail}").service(package))
        }
        Mount::TwoScopes => {
            app.service(ntex::web::scope("/app").service(ntex::web::scope("/v1").service(package)))
        }
    };
    let directory = match spelling {
        Spelling::AsNamed => "pkg",
        Spelling::PercentEncoded => "%70kg",
    };
    let app = test::init_service(app).await;
    let mut answers = MountAnswers {
        files: Vec::new(),
        other_methods: Vec::new(),
    };
    for below in BELOW_THE_PACKAGE_DIRECTORY {
        for method in ["GET", "HEAD"].into_iter().chain(OTHER_METHODS) {
            let request = test::TestRequest::with_uri(&format!("{prefix}/{directory}{below}"))
                .method(HttpMethod::from_bytes(method.as_bytes()).unwrap())
                .to_request();
            let response = test::call_service(&app, request).await;
            let status = response.status().as_u16();
            let size = response.body().size();
            let allow = field(response.headers(), header::ALLOW);
            let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
            if OTHER_METHODS.contains(&method) {
                answers.other_methods.push((below, method, status, allow));
            } else {
                answers.files.push((below, method, status, size, body));
            }
        }
    }
    drop(root);
    answers
}

/// The answers to `GET` and `HEAD` of [`package_mount_answers`] that serve
/// the file of the directory that each path below it names, with the size
/// and the body of that file for both methods, and answer the path of the
/// directory itself, with and without a trailing `/`, with the `404` of the
/// package scope.
fn the_files_below_the_package_directory()
-> Vec<(&'static str, &'static str, u16, BodySize, String)> {
    let mut answers = Vec::new();
    for (below, body) in [
        ("/app.js", "FILE pkg/app.js"),
        (
            "/snippets/dep/inline0.js",
            "FILE pkg/snippets/dep/inline0.js",
        ),
        ("/", ""),
        ("", ""),
        ("/%2561pp.js", "FILE pkg/%61pp.js"),
        ("/snippets/%2561pp.js", "FILE pkg/snippets/%61pp.js"),
    ] {
        if body.is_empty() {
            answers.push((below, "GET", 404, BodySize::Empty, String::new()));
            answers.push((below, "HEAD", 404, BodySize::Empty, String::new()));
        } else {
            let size = BodySize::Sized(body.len() as u64);
            answers.push((below, "GET", 200, size, body.to_owned()));
            answers.push((below, "HEAD", 200, size, body.to_owned()));
        }
    }
    answers
}

/// The answers to each method of [`OTHER_METHODS`] of
/// [`package_mount_answers`]: for each path below the directory, a `405`
/// that allows `GET` and `HEAD`.
fn a_405_below_the_package_directory() -> Vec<(&'static str, &'static str, u16, Option<String>)> {
    let mut answers = Vec::new();
    for below in [
        "/app.js",
        "/snippets/dep/inline0.js",
        "/",
        "",
        "/%2561pp.js",
        "/snippets/%2561pp.js",
    ] {
        for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "PURGE"] {
            answers.push((below, method, 405, Some("GET, HEAD".to_owned())));
        }
    }
    answers
}

lets_expect! {
    expect(support::runtime::run(move || package_mount_answers(mount, spelling))) as the_package_scope_mount {
        let mount = Mount::TheApp;
        let spelling = Spelling::AsNamed;
        to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
        to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
        when the_path_percent_encodes_the_segment_of_the_directory {
            let spelling = Spelling::PercentEncoded;
            to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
            to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
        }
        when the_scope_is_inside_a_scope {
            let mount = Mount::AScope;
            to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
            to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            when the_path_percent_encodes_the_segment_of_the_directory {
                let spelling = Spelling::PercentEncoded;
                to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
                to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            }
        }
        when the_scope_is_inside_a_scope_with_the_name_of_the_directory {
            let mount = Mount::AScopeWithTheNameOfTheDirectory;
            to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
            to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            when the_path_percent_encodes_the_segment_of_the_directory {
                let spelling = Spelling::PercentEncoded;
                to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
                to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            }
        }
        when the_scope_is_inside_a_scope_of_a_parameter_named_tail {
            let mount = Mount::AScopeOfAParameterNamedTail;
            to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
            to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            when the_path_percent_encodes_the_segment_of_the_directory {
                let spelling = Spelling::PercentEncoded;
                to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
                to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            }
        }
        when the_scope_is_inside_two_scopes {
            let mount = Mount::TwoScopes;
            to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
            to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            when the_path_percent_encodes_the_segment_of_the_directory {
                let spelling = Spelling::PercentEncoded;
                to serves_the_files_that_the_paths_below_the_directory_name { have(files) equal(the_files_below_the_package_directory()) }
                to answers_another_method_with_a_405_that_allows_get_and_head { have(other_methods) equal(a_405_below_the_package_directory()) }
            }
        }
    }
}

/// What the routes of `file_and_error_handler_with_context` and
/// `site_pkg_dir_service` answer for what the lookup of the file at the path of a request meets.
#[cfg(all(test, unix))]
mod lookup {
    use super::*;
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, Observed, arm_blocking, watch};
    use crate::{LeptosRoutes, NtexRouteListing};
    use leptos_router::{Method as Listed, SsrMode};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The route whose lookup a row drives.
    #[derive(Clone, Copy, Debug)]
    enum Route {
        /// `file_and_error_handler_with_context` at `/{tail}*`, which serves
        /// the directory `site`.
        Fallback,
        /// `site_pkg_dir_service`, which serves the directory `site/pkg` at
        /// `/pkg`.
        Package,
    }

    /// What `app.js.br` is next to `app.js` and `app.js.gz`.
    #[derive(Clone, Copy, Debug)]
    enum Sibling {
        /// Nothing.
        Absent,
        /// A directory.
        Directory,
        /// A regular file without read permission.
        WithoutReadPermission,
        /// A symlink to `go.html`, the file of the published page `go`.
        LinkToAPage,
        /// A symlink to `pipe`, a FIFO without a writer.
        LinkToAFifo,
    }

    /// What `hello.txt.gz` is next to `hello.txt` in a row of
    /// [`Storage::GzipSibling`].
    #[derive(Clone, Copy, Debug)]
    enum Gz {
        /// A symlink to `plain.txt`, a regular file.
        LinkToARegularFile,
        /// A hard link to `go.html`, the file of the published page `go`.
        HardLinkToAPage,
        /// A symlink to `go.html`, the file of the published page `go`.
        LinkToAPage,
        /// A symlink to `sub/go.html`, the file of the published page
        /// `sub/go`.
        LinkToAPageInAnotherDirectory,
        /// A symlink to `link/go.html`, where `link` is a symlink to `sub`,
        /// and `sub/go.html` is the file of the published page `sub/go`.
        LinkToAPageThroughALinkedDirectory,
        /// As [`Gz::LinkToAPageInAnotherDirectory`], and the metadata
        /// directory `sub/.leptos-static-metadata` has no permissions.
        LinkToAPageWhoseMetadataDirectoryHasNoPermissions,
        /// A symlink to `own.html`, a regular file without a metadata record,
        /// and the page `other` is published; after the lookup opened
        /// `own.html`, at `BlockingStep::AssetChosen`, the metadata record of
        /// `other` and then its HTML are renamed to the names of `own.html`,
        /// in the order in which a publisher renames them.
        LinkToAFileAtWhoseNameAPageIsPublishedAfterItsOpen,
    }

    /// The `Accept-Encoding` of the request of a row of
    /// [`Storage::GzipSibling`].
    #[derive(Clone, Copy, Debug)]
    enum Accepting {
        /// `gzip`.
        Gzip,
        /// `gzip, identity;q=0`.
        GzipWithoutIdentity,
        /// `br, gzip`, and `hello.txt.br` is a symlink to `go.html`, the file
        /// of the published page `go`.
        BrAndGzip,
    }

    /// The pages that the application of [`Route::Fallback`] registers with
    /// `leptos_routes` before the fallback.
    #[derive(Clone, Copy, Debug)]
    enum Page {
        /// None.
        None,
        /// A page for `POST` at the template `/{name}`, which matches each
        /// path of one segment.
        ForPostAtEachName,
    }

    /// The text of the page of [`Page::ForPostAtEachName`].
    fn page_view() -> impl IntoView {
        "Page Of The Application"
    }

    /// What the lookup meets in the served directory, which holds the
    /// regular files `hello.txt`, `app.js` and `app.js.gz` and the directory
    /// `folder` unless a value says otherwise.
    #[derive(Clone, Copy, Debug)]
    enum Storage {
        /// The request names `hello.txt`.
        ReadableFile,
        /// The request names `missing.txt`.
        NoEntry,
        /// The request names `hello.txt/below`.
        BelowARegularFile,
        /// The request names a name of 256 bytes.
        OverlongName,
        /// The request names `folder`.
        Directory,
        /// The request names `link.js`, a symlink to `pipe`, a FIFO without a
        /// writer.
        LinkToAFifo,
        /// The request names `hello.txt`, and the served directory does not
        /// exist.
        NoServedDirectory,
        /// The request names `locked/hello.txt`, where `locked` is a
        /// directory without permissions.
        InADirectoryWithoutPermissions,
        /// The request names `hello.txt`, which has no permissions.
        FileWithoutPermissions,
        /// The request names `hello.txt`, and the parent of the served
        /// directory has no permissions.
        ServedDirectoryInADirectoryWithoutPermissions,
        /// The request names `hello.txt`, and the blocking task of its
        /// lookup panics at `BlockingStep::AssetOpening`.
        BlockingTaskPanics,
        /// The request names `hello.txt` with `Accept-Encoding:
        /// identity;q=0`.
        RefusedCoding,
        /// The request names `app.js` with `Accept-Encoding: br, gzip`, and
        /// `app.js.br` is as the value says.
        Br(Sibling),
        /// The request names `hello.txt` with the `Accept-Encoding` that the
        /// second value says, and `hello.txt.gz` is as the first value says.
        GzipSibling(Gz, Accepting),
        /// The request names `go.html`, the file of the published page `go`,
        /// as the value says.
        PublishedPage(Naming),
        /// The request names `x/index.html`, the file of the published page
        /// `x/`.
        PublishedIndexPage,
        /// The request names `go.html` of the published page `go` with
        /// `Accept-Encoding: br, gzip`, and `go.html.gz` is a regular file.
        PublishedPageWithAGzipSibling,
        /// The request names `go.html` of the published page `go` with
        /// `Accept-Encoding: identity;q=0`.
        PublishedPageInARefusedCoding,
        /// The request names `go.html` of the published page `go`, and the
        /// metadata directory `.leptos-static-metadata` has no permissions.
        PublishedPageInAMetadataDirectoryWithoutPermissions,
        /// The request names `own.html`, and a directory is at the name
        /// `.leptos-static-metadata/own.html`.
        DirectoryAtTheNameOfTheRecord,
        /// [`Storage::DirectoryAtTheNameOfTheRecord`], and that directory has
        /// no permissions.
        DirectoryWithoutPermissionsAtTheNameOfTheRecord,
        /// The request names `own.html`, and a symlink to the missing entry
        /// `missing` is at the name `.leptos-static-metadata/own.html`.
        DanglingLinkAtTheNameOfTheRecord,
        /// The request names the file that the value says, and a regular
        /// file is at the name `.leptos-static-metadata`.
        FileAtTheNameOfTheMetadataDirectory(Requested),
        /// The request names `own.html`, which has no metadata record, and
        /// the page `go` is published.
        HtmlWithoutARecordNextToAPage,
        /// The request names `own.html`, which has no metadata record, and
        /// the page `other` is published; after the lookup opened `own.html`,
        /// at `BlockingStep::AssetChosen`, the metadata record of `other` and
        /// then its HTML are renamed to the names of `own.html`, in the order
        /// in which a publisher renames them.
        PagePublishedAfterTheOpen,
    }

    /// How the request of [`Storage::PublishedPage`] names `go.html`.
    #[derive(Clone, Copy, Debug)]
    enum Naming {
        /// `go.html`.
        ItsName,
        /// `g%6F.html`.
        AnotherSpelling,
        /// `alias`, a symlink to `go.html`.
        ALink,
        /// `here/go.html`, where `here` is a symlink to `.`.
        ALinkedDirectory,
    }

    /// The file that the request of
    /// [`Storage::FileAtTheNameOfTheMetadataDirectory`] names.
    #[derive(Clone, Copy, Debug)]
    enum Requested {
        /// `own.html`.
        AnHtmlFile,
        /// `hello.txt`.
        ATextFile,
    }

    /// The status with which the pages of [`pages_of`] are published; they
    /// are published with `Location: /elsewhere`.
    const PAGE_STATUS: StatusCode = StatusCode::FOUND;

    /// The paths of the pages that the row of `storage` publishes below the
    /// served directory, without their leading `/`, before its request.
    fn pages_of(storage: Storage) -> &'static [&'static str] {
        match storage {
            Storage::PublishedPage(_)
            | Storage::PublishedPageWithAGzipSibling
            | Storage::PublishedPageInARefusedCoding
            | Storage::PublishedPageInAMetadataDirectoryWithoutPermissions
            | Storage::HtmlWithoutARecordNextToAPage => &["go"],
            Storage::PublishedIndexPage => &["x/"],
            Storage::PagePublishedAfterTheOpen => &["other"],
            Storage::Br(Sibling::LinkToAPage) => &["go"],
            Storage::GzipSibling(gz, _) => match gz {
                Gz::LinkToARegularFile => &[],
                Gz::HardLinkToAPage | Gz::LinkToAPage => &["go"],
                Gz::LinkToAPageInAnotherDirectory
                | Gz::LinkToAPageThroughALinkedDirectory
                | Gz::LinkToAPageWhoseMetadataDirectoryHasNoPermissions => &["sub/go"],
                Gz::LinkToAFileAtWhoseNameAPageIsPublishedAfterItsOpen => &["other"],
            },
            Storage::ReadableFile
            | Storage::NoEntry
            | Storage::BelowARegularFile
            | Storage::OverlongName
            | Storage::Directory
            | Storage::LinkToAFifo
            | Storage::NoServedDirectory
            | Storage::InADirectoryWithoutPermissions
            | Storage::FileWithoutPermissions
            | Storage::ServedDirectoryInADirectoryWithoutPermissions
            | Storage::BlockingTaskPanics
            | Storage::RefusedCoding
            | Storage::Br(
                Sibling::Absent
                | Sibling::Directory
                | Sibling::WithoutReadPermission
                | Sibling::LinkToAFifo,
            )
            | Storage::DirectoryAtTheNameOfTheRecord
            | Storage::DirectoryWithoutPermissionsAtTheNameOfTheRecord
            | Storage::DanglingLinkAtTheNameOfTheRecord
            | Storage::FileAtTheNameOfTheMetadataDirectory(_) => &[],
        }
    }

    /// What the answer of a route shows of its lookup: its status and
    /// `Content-Encoding`, the runs of the context and the renders of the
    /// shell of the route, and the reports of the route with the path of the
    /// served directory written `<dir>`.
    #[derive(Debug, PartialEq)]
    struct Answer {
        status: u16,
        content_encoding: Option<String>,
        context_runs: usize,
        shell_renders: usize,
        reports: Vec<String>,
    }

    /// Gives the mode `0o700` back to its directory or file when dropped.
    struct RestoreMode(PathBuf);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    /// Takes every permission from `path`; the guard gives them back.
    fn without_permissions(path: &Path) -> RestoreMode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o0)).unwrap();
        RestoreMode(path.to_path_buf())
    }

    /// The answer of `route`, whose application registers `page`, to a
    /// request of `method` for what `storage` says.
    async fn answer(route: Route, page: Page, storage: Storage, method: &'static str) -> Answer {
        let parent = crate::tests::support::root::TempRoot::new("asset_lookup");
        let site = parent.join("site");
        let served = match route {
            Route::Fallback => site.clone(),
            Route::Package => site.join("pkg"),
        };
        std::fs::create_dir_all(served.parent().unwrap()).unwrap();
        if !matches!(storage, Storage::NoServedDirectory) {
            std::fs::create_dir_all(served.join("folder")).unwrap();
            std::fs::write(served.join("hello.txt"), "world!").unwrap();
            std::fs::write(served.join("app.js"), "plain").unwrap();
            std::fs::write(served.join("app.js.gz"), "gzip-bytes").unwrap();
        }
        let options = LeptosOptions::builder()
            .output_name("asset_lookup")
            .site_root(site.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let prefix = match route {
            Route::Fallback => "",
            Route::Package => "/pkg",
        };
        for page in pages_of(storage) {
            let response = crate::ResponseOptions::default();
            response.set_status(PAGE_STATUS);
            response.insert_header(
                header::LOCATION,
                header::HeaderValue::from_static("/elsewhere"),
            );
            crate::static_routes::publication_fixture::publish(
                &options,
                Some(response),
                &format!("{prefix}/{page}"),
                "Published Page".to_owned(),
            )
            .await
            .expect("the page of the row is published");
        }
        let metadata = served.join(".leptos-static-metadata");
        let overlong = "n".repeat(256);
        let mut restore = Vec::new();
        let mut _armed = None;
        let mut accept_encoding = None;
        let below = match storage {
            Storage::ReadableFile | Storage::NoServedDirectory => "hello.txt",
            Storage::NoEntry => "missing.txt",
            Storage::BelowARegularFile => "hello.txt/below",
            Storage::OverlongName => &overlong,
            Storage::Directory => "folder",
            Storage::LinkToAFifo => {
                crate::tests::support::fifo::fifo(&served.join("pipe"), 0o600);
                std::os::unix::fs::symlink("pipe", served.join("link.js")).unwrap();
                "link.js"
            }
            Storage::InADirectoryWithoutPermissions => {
                std::fs::create_dir(served.join("locked")).unwrap();
                std::fs::write(served.join("locked/hello.txt"), "world!").unwrap();
                restore.push(without_permissions(&served.join("locked")));
                "locked/hello.txt"
            }
            Storage::FileWithoutPermissions => {
                restore.push(without_permissions(&served.join("hello.txt")));
                "hello.txt"
            }
            Storage::ServedDirectoryInADirectoryWithoutPermissions => {
                restore.push(without_permissions(served.parent().unwrap()));
                "hello.txt"
            }
            Storage::BlockingTaskPanics => {
                _armed = Some(arm_blocking(
                    BlockingStep::AssetOpening,
                    Key::path(&served.canonicalize().unwrap()),
                    // `resume_unwind` does not invoke the panic hook.
                    BlockingAction::Run(Box::new(|| {
                        std::panic::resume_unwind(Box::new("the lookup panics"))
                    })),
                ));
                "hello.txt"
            }
            Storage::RefusedCoding => {
                accept_encoding = Some("identity;q=0");
                "hello.txt"
            }
            Storage::Br(sibling) => {
                accept_encoding = Some("br, gzip");
                match sibling {
                    Sibling::Absent => {}
                    Sibling::Directory => std::fs::create_dir(served.join("app.js.br")).unwrap(),
                    Sibling::WithoutReadPermission => {
                        std::fs::write(served.join("app.js.br"), "br-bytes").unwrap();
                        restore.push(without_permissions(&served.join("app.js.br")));
                    }
                    Sibling::LinkToAPage => {
                        std::os::unix::fs::symlink("go.html", served.join("app.js.br")).unwrap();
                    }
                    Sibling::LinkToAFifo => {
                        crate::tests::support::fifo::fifo(&served.join("pipe"), 0o600);
                        std::os::unix::fs::symlink("pipe", served.join("app.js.br")).unwrap();
                    }
                }
                "app.js"
            }
            Storage::GzipSibling(gz, accepting) => {
                let sibling = served.join("hello.txt.gz");
                match gz {
                    Gz::LinkToARegularFile => {
                        std::fs::write(served.join("plain.txt"), "gzip-bytes").unwrap();
                        std::os::unix::fs::symlink("plain.txt", &sibling).unwrap();
                    }
                    Gz::HardLinkToAPage => {
                        std::fs::hard_link(served.join("go.html"), &sibling).unwrap();
                    }
                    Gz::LinkToAPage => std::os::unix::fs::symlink("go.html", &sibling).unwrap(),
                    Gz::LinkToAPageInAnotherDirectory => {
                        std::os::unix::fs::symlink("sub/go.html", &sibling).unwrap();
                    }
                    Gz::LinkToAPageThroughALinkedDirectory => {
                        std::os::unix::fs::symlink("sub", served.join("link")).unwrap();
                        std::os::unix::fs::symlink("link/go.html", &sibling).unwrap();
                    }
                    Gz::LinkToAPageWhoseMetadataDirectoryHasNoPermissions => {
                        std::os::unix::fs::symlink("sub/go.html", &sibling).unwrap();
                        restore.push(without_permissions(
                            &served.join("sub").join(".leptos-static-metadata"),
                        ));
                    }
                    Gz::LinkToAFileAtWhoseNameAPageIsPublishedAfterItsOpen => {
                        std::fs::write(served.join("own.html"), "own").unwrap();
                        std::os::unix::fs::symlink("own.html", &sibling).unwrap();
                        let (served, metadata) = (served.clone(), metadata.clone());
                        _armed = Some(arm_blocking(
                            BlockingStep::AssetChosen,
                            Key::path(&served.canonicalize().unwrap().join("own.html")),
                            BlockingAction::Run(Box::new(move || {
                                std::fs::rename(
                                    metadata.join("other.html"),
                                    metadata.join("own.html"),
                                )?;
                                std::fs::rename(served.join("other.html"), served.join("own.html"))
                            })),
                        ));
                    }
                }
                accept_encoding = Some(match accepting {
                    Accepting::Gzip => "gzip",
                    Accepting::GzipWithoutIdentity => "gzip, identity;q=0",
                    Accepting::BrAndGzip => {
                        std::os::unix::fs::symlink("go.html", served.join("hello.txt.br")).unwrap();
                        "br, gzip"
                    }
                });
                "hello.txt"
            }
            Storage::PublishedPage(naming) => match naming {
                Naming::ItsName => "go.html",
                Naming::AnotherSpelling => "g%6F.html",
                Naming::ALink => {
                    std::os::unix::fs::symlink("go.html", served.join("alias")).unwrap();
                    "alias"
                }
                Naming::ALinkedDirectory => {
                    std::os::unix::fs::symlink(".", served.join("here")).unwrap();
                    "here/go.html"
                }
            },
            Storage::PublishedIndexPage => "x/index.html",
            Storage::PublishedPageWithAGzipSibling => {
                std::fs::write(served.join("go.html.gz"), "gzip-bytes").unwrap();
                accept_encoding = Some("br, gzip");
                "go.html"
            }
            Storage::PublishedPageInARefusedCoding => {
                accept_encoding = Some("identity;q=0");
                "go.html"
            }
            Storage::PublishedPageInAMetadataDirectoryWithoutPermissions => {
                restore.push(without_permissions(&metadata));
                "go.html"
            }
            Storage::DirectoryAtTheNameOfTheRecord => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                std::fs::create_dir_all(metadata.join("own.html")).unwrap();
                "own.html"
            }
            Storage::DirectoryWithoutPermissionsAtTheNameOfTheRecord => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                std::fs::create_dir_all(metadata.join("own.html")).unwrap();
                restore.push(without_permissions(&metadata.join("own.html")));
                "own.html"
            }
            Storage::DanglingLinkAtTheNameOfTheRecord => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                std::fs::create_dir(&metadata).unwrap();
                std::os::unix::fs::symlink("missing", metadata.join("own.html")).unwrap();
                "own.html"
            }
            Storage::FileAtTheNameOfTheMetadataDirectory(requested) => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                std::fs::write(&metadata, "not a directory").unwrap();
                match requested {
                    Requested::AnHtmlFile => "own.html",
                    Requested::ATextFile => "hello.txt",
                }
            }
            Storage::HtmlWithoutARecordNextToAPage => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                "own.html"
            }
            Storage::PagePublishedAfterTheOpen => {
                std::fs::write(served.join("own.html"), "own").unwrap();
                let (served, metadata) = (served.clone(), metadata.clone());
                _armed = Some(arm_blocking(
                    BlockingStep::AssetChosen,
                    Key::path(&served.canonicalize().unwrap().join("own.html")),
                    BlockingAction::Run(Box::new(move || {
                        std::fs::rename(metadata.join("other.html"), metadata.join("own.html"))?;
                        std::fs::rename(served.join("other.html"), served.join("own.html"))
                    })),
                ));
                "own.html"
            }
        };
        let renders = Arc::new(AtomicUsize::new(0));
        let runs = Arc::new(AtomicUsize::new(0));
        let context = {
            let runs = runs.clone();
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
            }
        };
        let shell = {
            let renders = renders.clone();
            move |_: LeptosOptions| {
                renders.fetch_add(1, Ordering::SeqCst);
                view! { <h1>"Not Found Shell"</h1> }
            }
        };
        let app =
            NtexApp::new().with_config(ntex::web::WebAppConfig::new().set_value(options.clone()));
        let app = match page {
            Page::None => app.configure(|_| {}),
            Page::ForPostAtEachName => {
                assert!(
                    matches!(route, Route::Fallback),
                    "the rows register a page only with the fallback, whose answer reads the pages that passed the request"
                );
                let listing = NtexRouteListing::new(
                    "/{name}".to_owned(),
                    SsrMode::Async,
                    vec![Listed::Post],
                    Vec::new(),
                );
                app.leptos_routes(vec![listing], page_view)
            }
        };
        let (app, uri) = match route {
            Route::Fallback => (
                app.route(
                    "/{tail}*",
                    crate::file_and_error_handler_with_context::<_, (), ()>(context, shell),
                ),
                format!("/{below}"),
            ),
            Route::Package => (
                app.service(crate::site_pkg_dir_service::<(), ()>(&options)),
                format!("/pkg/{below}"),
            ),
        };
        let app = test::init_service(app).await;
        let reports = watch(Observed::FileUnserved, Key::path(&served));
        let mut request = test::TestRequest::with_uri(&uri)
            .method(HttpMethod::from_bytes(method.as_bytes()).unwrap());
        if let Some(value) = accept_encoding {
            request = request.header(header::ACCEPT_ENCODING, value);
        }
        let response = test::call_service(&app, request.to_request()).await;
        let status = response.status().as_u16();
        let content_encoding = field(response.headers(), header::CONTENT_ENCODING);
        drop(test::read_body(response).await);
        let dir = served.display().to_string();
        let reports = reports
            .notes()
            .iter()
            .map(|line| line.replace(&dir, "<dir>"))
            .collect();
        drop(restore);
        Answer {
            status,
            content_encoding,
            context_runs: runs.load(Ordering::SeqCst),
            shell_renders: renders.load(Ordering::SeqCst),
            reports,
        }
    }

    /// An answer of `status` without `Content-Encoding`, without a run of
    /// the context, without the shell and without a report.
    fn bare(status: u16) -> Answer {
        Answer {
            status,
            content_encoding: None,
            context_runs: 0,
            shell_renders: 0,
            reports: Vec::new(),
        }
    }

    /// `answer`, after one run of the context.
    fn in_context(answer: Answer) -> Answer {
        Answer {
            context_runs: 1,
            ..answer
        }
    }

    /// The answer with the file stored in `gzip`.
    fn gzip() -> Answer {
        Answer {
            content_encoding: Some("gzip".to_owned()),
            ..bare(200)
        }
    }

    /// The `404` of the shell, rendered once, after one run of the context.
    fn shell() -> Answer {
        Answer {
            shell_renders: 1,
            ..in_context(bare(404))
        }
    }

    /// A `500` with one report that the request for `path` could not be
    /// served from the served directory because of `error`.
    fn unserved(path: &str, error: &str) -> Answer {
        Answer {
            reports: vec![format!(
                "file {path} could not be served from <dir>: {error}"
            )],
            ..bare(500)
        }
    }

    const DENIED: &str = "Permission denied (os error 13)";
    const INCOMPLETE: &str =
        "file lookup did not complete: its blocking task panicked or its thread pool stopped";

    lets_expect! {
        expect(support::runtime::run(move || answer(route, page, storage, method))) as the_asset_lookup_outcome {
            let route = Route::Fallback;
            let page = Page::None;
            let storage = Storage::ReadableFile;
            let method = "GET";
            to serves_the_file { equal(in_context(bare(200))) }
            when the_method_is_head {
                let method = "HEAD";
                to serves_the_file { equal(in_context(bare(200))) }
            }
            when the_method_is_post {
                let method = "POST";
                to is_a_405 { equal(bare(405)) }
            }
            when nothing_is_at_the_name {
                let storage = Storage::NoEntry;
                to renders_the_shell { equal(shell()) }
                when the_method_is_head {
                    let method = "HEAD";
                    to renders_the_shell { equal(shell()) }
                }
                when the_method_is_post {
                    let method = "POST";
                    to is_a_404_without_the_shell { equal(bare(404)) }
                }
            }
            when the_name_is_below_a_regular_file {
                let storage = Storage::BelowARegularFile;
                to renders_the_shell { equal(shell()) }
            }
            when the_name_is_longer_than_the_file_system_holds {
                let storage = Storage::OverlongName;
                to renders_the_shell_without_a_report { equal(shell()) }
            }
            when the_name_is_a_directory {
                let storage = Storage::Directory;
                to renders_the_shell { equal(shell()) }
            }
            when the_name_is_a_symlink_to_a_fifo {
                let storage = Storage::LinkToAFifo;
                to renders_the_shell { equal(shell()) }
            }
            when the_served_directory_does_not_exist {
                let storage = Storage::NoServedDirectory;
                to renders_the_shell { equal(shell()) }
            }
            when the_name_is_in_a_directory_without_permissions {
                let storage = Storage::InADirectoryWithoutPermissions;
                to is_a_reported_500 { equal(unserved("/locked/hello.txt", DENIED)) }
            }
            when the_file_has_no_permissions {
                let storage = Storage::FileWithoutPermissions;
                to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                when the_method_is_head {
                    let method = "HEAD";
                    to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                }
                when the_method_is_post {
                    let method = "POST";
                    to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                }
            }
            when the_served_directory_is_in_a_directory_without_permissions {
                let storage = Storage::ServedDirectoryInADirectoryWithoutPermissions;
                to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
            }
            when the_blocking_task_of_the_lookup_panics {
                let storage = Storage::BlockingTaskPanics;
                to is_a_reported_500 { equal(unserved("/hello.txt", INCOMPLETE)) }
                when the_method_is_head {
                    let method = "HEAD";
                    to is_a_reported_500 { equal(unserved("/hello.txt", INCOMPLETE)) }
                }
                when the_method_is_post {
                    let method = "POST";
                    to is_a_reported_500 { equal(unserved("/hello.txt", INCOMPLETE)) }
                }
            }
            when the_request_refuses_each_stored_coding {
                let storage = Storage::RefusedCoding;
                to is_a_406 { equal(in_context(bare(406))) }
            }
            when the_request_accepts_br_and_gzip {
                let storage = Storage::Br(Sibling::Absent);
                to serves_the_gzip_sibling { equal(in_context(gzip())) }
                when the_br_sibling_is_a_directory {
                    let storage = Storage::Br(Sibling::Directory);
                    to serves_the_gzip_sibling { equal(in_context(gzip())) }
                }
                when the_br_sibling_has_no_permissions {
                    let storage = Storage::Br(Sibling::WithoutReadPermission);
                    to is_a_reported_500 { equal(unserved("/app.js", DENIED)) }
                }
                when the_br_sibling_is_a_symlink_to_the_file_of_a_published_page {
                    let storage = Storage::Br(Sibling::LinkToAPage);
                    to serves_the_gzip_sibling { equal(in_context(gzip())) }
                }
                when the_br_sibling_is_a_symlink_to_a_fifo {
                    let storage = Storage::Br(Sibling::LinkToAFifo);
                    to serves_the_gzip_sibling { equal(in_context(gzip())) }
                }
            }
            when the_request_accepts_gzip {
                let storage = Storage::GzipSibling(Gz::LinkToARegularFile, Accepting::Gzip);
                to serves_the_gzip_sibling { equal(in_context(gzip())) }
                when the_gzip_sibling_is_a_hard_link_to_the_file_of_a_published_page {
                    let storage = Storage::GzipSibling(Gz::HardLinkToAPage, Accepting::Gzip);
                    to serves_the_gzip_sibling { equal(in_context(gzip())) }
                }
                when the_gzip_sibling_is_a_symlink_to_the_file_of_a_published_page {
                    let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::Gzip);
                    to serves_the_file { equal(in_context(bare(200))) }
                    when the_file_of_the_page_is_in_another_directory {
                        let storage = Storage::GzipSibling(Gz::LinkToAPageInAnotherDirectory, Accepting::Gzip);
                        to serves_the_file { equal(in_context(bare(200))) }
                    }
                    when the_symlink_goes_through_a_symlink_to_the_directory_of_the_page {
                        let storage = Storage::GzipSibling(Gz::LinkToAPageThroughALinkedDirectory, Accepting::Gzip);
                        to serves_the_file { equal(in_context(bare(200))) }
                    }
                    when the_metadata_directory_of_the_page_has_no_permissions {
                        let storage = Storage::GzipSibling(
                            Gz::LinkToAPageWhoseMetadataDirectoryHasNoPermissions,
                            Accepting::Gzip,
                        );
                        to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                    }
                    when the_request_refuses_identity {
                        let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::GzipWithoutIdentity);
                        to is_a_406 { equal(in_context(bare(406))) }
                    }
                    when the_request_accepts_br_and_the_br_sibling_is_a_symlink_to_that_file {
                        let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::BrAndGzip);
                        to serves_the_file { equal(in_context(bare(200))) }
                    }
                }
                when a_page_is_published_at_the_target_of_the_gzip_sibling_after_its_open {
                    let storage = Storage::GzipSibling(
                        Gz::LinkToAFileAtWhoseNameAPageIsPublishedAfterItsOpen,
                        Accepting::Gzip,
                    );
                    to serves_the_file { equal(in_context(bare(200))) }
                }
            }
            when the_name_is_the_file_of_a_published_page {
                let storage = Storage::PublishedPage(Naming::ItsName);
                to renders_the_shell { equal(shell()) }
                when the_method_is_head {
                    let method = "HEAD";
                    to renders_the_shell { equal(shell()) }
                }
                when the_method_is_post {
                    let method = "POST";
                    to is_a_404_without_the_shell { equal(bare(404)) }
                }
                when the_name_is_in_another_spelling {
                    let storage = Storage::PublishedPage(Naming::AnotherSpelling);
                    to is_a_404_without_the_shell { equal(bare(404)) }
                }
                when the_name_is_a_link_to_that_file {
                    let storage = Storage::PublishedPage(Naming::ALink);
                    to renders_the_shell { equal(shell()) }
                }
                when the_name_is_below_a_link_to_its_directory {
                    let storage = Storage::PublishedPage(Naming::ALinkedDirectory);
                    to renders_the_shell { equal(shell()) }
                }
                when the_page_is_that_of_a_path_ending_in_a_slash {
                    let storage = Storage::PublishedIndexPage;
                    to renders_the_shell { equal(shell()) }
                }
                when the_request_accepts_br_and_gzip_and_a_gzip_sibling_is_stored {
                    let storage = Storage::PublishedPageWithAGzipSibling;
                    to renders_the_shell { equal(shell()) }
                }
                when the_request_refuses_each_stored_coding {
                    let storage = Storage::PublishedPageInARefusedCoding;
                    to renders_the_shell { equal(shell()) }
                }
                when the_metadata_directory_has_no_permissions {
                    let storage = Storage::PublishedPageInAMetadataDirectoryWithoutPermissions;
                    to is_a_reported_500 { equal(unserved("/go.html", DENIED)) }
                    when the_method_is_post {
                        let method = "POST";
                        to is_a_reported_500 { equal(unserved("/go.html", DENIED)) }
                    }
                }
            }
            when a_directory_is_at_the_name_of_the_metadata_record {
                let storage = Storage::DirectoryAtTheNameOfTheRecord;
                to renders_the_shell { equal(shell()) }
                when the_directory_has_no_permissions {
                    let storage = Storage::DirectoryWithoutPermissionsAtTheNameOfTheRecord;
                    to renders_the_shell { equal(shell()) }
                }
            }
            when a_dangling_link_is_at_the_name_of_the_metadata_record {
                let storage = Storage::DanglingLinkAtTheNameOfTheRecord;
                to renders_the_shell { equal(shell()) }
            }
            when a_regular_file_is_at_the_name_of_the_metadata_directory {
                let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::AnHtmlFile);
                to renders_the_shell { equal(shell()) }
                when the_name_is_that_of_a_text_file {
                    let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::ATextFile);
                    to renders_the_shell { equal(shell()) }
                }
            }
            when the_name_is_an_html_file_without_a_record_next_to_a_published_page {
                let storage = Storage::HtmlWithoutARecordNextToAPage;
                to serves_the_file { equal(in_context(bare(200))) }
            }
            when a_page_is_published_at_the_name_after_its_file_is_opened {
                let storage = Storage::PagePublishedAfterTheOpen;
                to renders_the_shell { equal(shell()) }
            }
            when the_path_matches_the_template_of_a_page_that_does_not_list_the_method {
                let page = Page::ForPostAtEachName;
                to serves_the_file { equal(in_context(bare(200))) }
                when the_method_is_delete {
                    let method = "DELETE";
                    to is_a_405 { equal(bare(405)) }
                }
                when nothing_is_at_the_name {
                    let storage = Storage::NoEntry;
                    to is_a_405_without_the_shell { equal(bare(405)) }
                }
                when the_file_has_no_permissions {
                    let storage = Storage::FileWithoutPermissions;
                    to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                    }
                    when the_method_is_delete {
                        let method = "DELETE";
                        to is_a_reported_500 { equal(unserved("/hello.txt", DENIED)) }
                    }
                }
                when the_blocking_task_of_the_lookup_panics {
                    let storage = Storage::BlockingTaskPanics;
                    to is_a_reported_500 { equal(unserved("/hello.txt", INCOMPLETE)) }
                    when the_method_is_delete {
                        let method = "DELETE";
                        to is_a_reported_500 { equal(unserved("/hello.txt", INCOMPLETE)) }
                    }
                }
                when the_br_sibling_has_no_permissions {
                    let storage = Storage::Br(Sibling::WithoutReadPermission);
                    to is_a_reported_500 { equal(unserved("/app.js", DENIED)) }
                }
                when the_request_refuses_each_stored_coding {
                    let storage = Storage::RefusedCoding;
                    to is_a_406 { equal(in_context(bare(406))) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_406 { equal(in_context(bare(406))) }
                    }
                    when the_method_is_delete {
                        let method = "DELETE";
                        to is_a_405 { equal(bare(405)) }
                    }
                }
                when the_name_is_the_file_of_a_published_page {
                    let storage = Storage::PublishedPage(Naming::ItsName);
                    to is_a_405 { equal(bare(405)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_405 { equal(bare(405)) }
                    }
                }
            }
            when the_route_is_the_package_service {
                let route = Route::Package;
                to serves_the_file { equal(bare(200)) }
                when the_method_is_head {
                    let method = "HEAD";
                    to serves_the_file { equal(bare(200)) }
                }
                when nothing_is_at_the_name {
                    let storage = Storage::NoEntry;
                    to is_a_404 { equal(bare(404)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_404 { equal(bare(404)) }
                    }
                }
                when the_name_is_below_a_regular_file {
                    let storage = Storage::BelowARegularFile;
                    to is_a_404 { equal(bare(404)) }
                }
                when the_name_is_longer_than_the_file_system_holds {
                    let storage = Storage::OverlongName;
                    to is_a_404_without_a_report { equal(bare(404)) }
                }
                when the_name_is_a_directory {
                    let storage = Storage::Directory;
                    to is_a_404 { equal(bare(404)) }
                }
                when the_served_directory_does_not_exist {
                    let storage = Storage::NoServedDirectory;
                    to is_a_404 { equal(bare(404)) }
                }
                when the_name_is_in_a_directory_without_permissions {
                    let storage = Storage::InADirectoryWithoutPermissions;
                    to is_a_reported_500 { equal(unserved("/pkg/locked/hello.txt", DENIED)) }
                }
                when the_file_has_no_permissions {
                    let storage = Storage::FileWithoutPermissions;
                    to is_a_reported_500 { equal(unserved("/pkg/hello.txt", DENIED)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_reported_500 { equal(unserved("/pkg/hello.txt", DENIED)) }
                    }
                }
                when the_served_directory_is_in_a_directory_without_permissions {
                    let storage = Storage::ServedDirectoryInADirectoryWithoutPermissions;
                    to is_a_reported_500 { equal(unserved("/pkg/hello.txt", DENIED)) }
                }
                when the_blocking_task_of_the_lookup_panics {
                    let storage = Storage::BlockingTaskPanics;
                    to is_a_reported_500 { equal(unserved("/pkg/hello.txt", INCOMPLETE)) }
                }
                when the_request_refuses_each_stored_coding {
                    let storage = Storage::RefusedCoding;
                    to is_a_406 { equal(bare(406)) }
                }
                when the_request_accepts_br_and_gzip {
                    let storage = Storage::Br(Sibling::Absent);
                    to serves_the_gzip_sibling { equal(gzip()) }
                    when the_br_sibling_is_a_directory {
                        let storage = Storage::Br(Sibling::Directory);
                        to serves_the_gzip_sibling { equal(gzip()) }
                    }
                    when the_br_sibling_has_no_permissions {
                        let storage = Storage::Br(Sibling::WithoutReadPermission);
                        to is_a_reported_500 { equal(unserved("/pkg/app.js", DENIED)) }
                    }
                    when the_br_sibling_is_a_symlink_to_the_file_of_a_published_page {
                        let storage = Storage::Br(Sibling::LinkToAPage);
                        to serves_the_gzip_sibling { equal(gzip()) }
                    }
                }
                when the_request_accepts_gzip {
                    let storage = Storage::GzipSibling(Gz::LinkToARegularFile, Accepting::Gzip);
                    to serves_the_gzip_sibling { equal(gzip()) }
                    when the_gzip_sibling_is_a_symlink_to_the_file_of_a_published_page {
                        let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::Gzip);
                        to serves_the_file { equal(bare(200)) }
                        when the_file_of_the_page_is_in_another_directory {
                            let storage = Storage::GzipSibling(Gz::LinkToAPageInAnotherDirectory, Accepting::Gzip);
                            to serves_the_file { equal(bare(200)) }
                        }
                        when the_symlink_goes_through_a_symlink_to_the_directory_of_the_page {
                            let storage = Storage::GzipSibling(Gz::LinkToAPageThroughALinkedDirectory, Accepting::Gzip);
                            to serves_the_file { equal(bare(200)) }
                        }
                        when the_request_refuses_identity {
                            let storage = Storage::GzipSibling(Gz::LinkToAPage, Accepting::GzipWithoutIdentity);
                            to is_a_406 { equal(bare(406)) }
                        }
                    }
                }
                when the_name_is_the_file_of_a_published_page {
                    let storage = Storage::PublishedPage(Naming::ItsName);
                    to is_a_404 { equal(bare(404)) }
                    when the_method_is_head {
                        let method = "HEAD";
                        to is_a_404 { equal(bare(404)) }
                    }
                    when the_request_accepts_br_and_gzip_and_a_gzip_sibling_is_stored {
                        let storage = Storage::PublishedPageWithAGzipSibling;
                        to is_a_404 { equal(bare(404)) }
                    }
                    when the_request_refuses_each_stored_coding {
                        let storage = Storage::PublishedPageInARefusedCoding;
                        to is_a_404 { equal(bare(404)) }
                    }
                    when the_metadata_directory_has_no_permissions {
                        let storage = Storage::PublishedPageInAMetadataDirectoryWithoutPermissions;
                        to is_a_reported_500 { equal(unserved("/pkg/go.html", DENIED)) }
                    }
                }
                when a_regular_file_is_at_the_name_of_the_metadata_directory {
                    let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::AnHtmlFile);
                    to is_a_404 { equal(bare(404)) }
                    when the_name_is_that_of_a_text_file {
                        let storage = Storage::FileAtTheNameOfTheMetadataDirectory(Requested::ATextFile);
                        to is_a_404 { equal(bare(404)) }
                    }
                }
                when the_name_is_an_html_file_without_a_record_next_to_a_published_page {
                    let storage = Storage::HtmlWithoutARecordNextToAPage;
                    to serves_the_file { equal(bare(200)) }
                }
            }
        }
    }
}

/// What `file_and_error_handler` and `site_pkg_dir_service` answer for a
/// file whose entry, or the directory of the entry, a value of `Taken` takes
/// after a lookup or after the open of the file.
#[cfg(all(test, unix))]
mod taken_after_the_lookup {
    use super::*;
    use crate::checkpoint::{BlockingAction, BlockingStep, Key, arm_blocking};
    use crate::tests::support::taken::Taken;
    use std::io;

    /// The status, `Content-Type` and `Content-Encoding` of an answer, and
    /// its body when the status is 200: the body of the shell holds a nonce.
    type Answer = (u16, Option<String>, Option<String>, Option<String>);

    /// The route that answers a request of [`answer`].
    #[derive(Clone, Copy)]
    enum Route {
        /// `file_and_error_handler` at `/{tail}*`, for `/folder/file.txt` of
        /// the site root `site`.
        TheFileFallback,
        /// `site_pkg_dir_service` of the directory `pkg` of the site root
        /// `site`, for `/pkg/folder/file.txt`.
        ThePackageDirectory,
    }

    /// The entry of `folder` that a value of `Taken` takes in [`answer`].
    #[derive(Clone, Copy)]
    enum Named {
        /// `file.txt`, of a request without `Accept-Encoding`.
        TheFile,
        /// `file.txt.br`, of a request with `Accept-Encoding: br`.
        ItsBrSibling,
        /// `file.txt`, of a request with `Accept-Encoding: br`, after the
        /// step of `folder/file.txt.br`, a symlink to `../kept/file.txt.br`
        /// ("KEPT-FILE-BR") in a directory `kept` that no value takes.
        TheFileOfABrSiblingLinkedIntoAKeptDirectory,
    }

    /// After which step of the lookup of the name that [`Named`] says a value
    /// of `Taken` takes it in [`answer`].
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Step {
        /// The locate of the name.
        TheLocate,
        /// The open of the file at the name.
        TheOpen,
    }

    /// When [`answer`] makes its change.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Timing {
        /// After the step of the request.
        DuringTheRequest(Step),
        /// Before the request.
        BeforeTheRequest,
        /// Not at all.
        Never,
    }

    /// The answer of `route` to a `GET` of `file.txt` below the directory
    /// that it serves, the site root `site` or `site/pkg` below a new
    /// temporary root `parent`, when `taken` takes the name that `named`
    /// says as `timing` says. [`Taken::prepare`] lays the served directory
    /// out before the request.
    ///
    /// The served directory holds the directories `folder` and `other`, each
    /// with `file.txt`, `target.css`, `file.txt.br` and `target.css.br`, which
    /// hold `<DIR>-FILE`, `<DIR>-TARGET`, `<DIR>-FILE-BR` and
    /// `<DIR>-TARGET-BR` with `<DIR>` `FOLDER` or `OTHER`, but for the
    /// `folder/file.txt.br` that `named` names a symlink, and, with
    /// `recorded`, `folder` holds a metadata record of `file.txt`; `outside`,
    /// next to `site`, holds `file.txt` ("OUTSIDE") and `file.txt.br`
    /// ("OUTSIDE-BR").
    async fn answer(
        route: Route,
        taken: Taken,
        named: Named,
        recorded: bool,
        timing: Timing,
    ) -> Answer {
        let parent = crate::tests::support::root::TempRoot::new("taken_file");
        let site = parent.join("site");
        let (served, uri) = match route {
            Route::TheFileFallback => (site.clone(), "/folder/file.txt"),
            Route::ThePackageDirectory => (site.join("pkg"), "/pkg/folder/file.txt"),
        };
        let (entry, target, accept) = match named {
            Named::TheFile => ("file.txt", "target.css", None),
            Named::ItsBrSibling => ("file.txt.br", "target.css.br", Some("br")),
            Named::TheFileOfABrSiblingLinkedIntoAKeptDirectory => {
                ("file.txt", "target.css", Some("br"))
            }
        };
        for (dir, name) in [("folder", "FOLDER"), ("other", "OTHER")] {
            let dir = served.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("file.txt"), format!("{name}-FILE")).unwrap();
            std::fs::write(dir.join("target.css"), format!("{name}-TARGET")).unwrap();
            std::fs::write(dir.join("file.txt.br"), format!("{name}-FILE-BR")).unwrap();
            std::fs::write(dir.join("target.css.br"), format!("{name}-TARGET-BR")).unwrap();
        }
        // The step of the sibling is keyed by the path of its target.
        let stepped = if let Named::TheFileOfABrSiblingLinkedIntoAKeptDirectory = named {
            let kept = served.join("kept");
            std::fs::create_dir(&kept).unwrap();
            std::fs::write(kept.join("file.txt.br"), "KEPT-FILE-BR").unwrap();
            let sibling = served.join("folder/file.txt.br");
            std::fs::remove_file(&sibling).unwrap();
            std::os::unix::fs::symlink("../kept/file.txt.br", sibling).unwrap();
            "kept/file.txt.br".to_owned()
        } else {
            format!("folder/{entry}")
        };
        if recorded {
            let metadata = served.join("folder/.leptos-static-metadata");
            std::fs::create_dir(&metadata).unwrap();
            std::fs::write(metadata.join("file.txt"), "{}").unwrap();
        }
        let outside = parent.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("file.txt"), "OUTSIDE").unwrap();
        std::fs::write(outside.join("file.txt.br"), "OUTSIDE-BR").unwrap();
        taken
            .prepare(&served)
            .expect("the served directory is laid out");
        let (changed, changes) = std::sync::mpsc::channel();
        let change = {
            let served = served.clone();
            move || {
                taken.take(&served, &outside, entry, target)?;
                changed.send(()).map_err(io::Error::other)
            }
        };
        let key = Key::path(&served.canonicalize().unwrap().join(stepped));
        let _armed = match timing {
            Timing::DuringTheRequest(step) => Some(arm_blocking(
                match step {
                    Step::TheLocate => BlockingStep::EntryLocated,
                    Step::TheOpen => BlockingStep::AssetChosen,
                },
                key,
                BlockingAction::Run(Box::new(change)),
            )),
            Timing::BeforeTheRequest => {
                change().expect("the site changes before the request");
                None
            }
            Timing::Never => None,
        };
        let options = LeptosOptions::builder()
            .output_name("taken_file")
            .site_root(site.to_string_lossy().into_owned())
            .site_pkg_dir("pkg")
            .build();
        let app = test::init_service(
            NtexApp::new()
                .with_config(ntex::web::WebAppConfig::new().set_value(options.clone()))
                .configure(|cfg| {
                    cfg.service(crate::site_pkg_dir_service::<(), ()>(&options));
                })
                .route(
                    "/{tail}*",
                    crate::file_and_error_handler(|_: LeptosOptions| {
                        view! { <h1>"Not Found Shell"</h1> }
                    }),
                ),
        )
        .await;
        let mut request = test::TestRequest::with_uri(uri);
        if let Some(accept) = accept {
            request = request.header(header::ACCEPT_ENCODING, accept);
        }
        let response = test::call_service(&app, request.to_request()).await;
        let status = response.status().as_u16();
        let content_type = field(response.headers(), header::CONTENT_TYPE);
        let encoding = field(response.headers(), header::CONTENT_ENCODING);
        let body = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        if timing != Timing::Never {
            changes.try_recv().expect("the site changes");
        }
        taken
            .restore(&served)
            .expect("the served directory is restored");
        (
            status,
            content_type,
            encoding,
            (status == 200).then_some(body),
        )
    }

    /// The values of `Taken` for which [`answer`] of `route` after `step` of
    /// the name that `named` says, with `recorded`, is not [`answer`]
    /// before the request, nor, after [`Step::TheOpen`] of a value that
    /// does not remove the directory of the name, [`answer`] without the
    /// change.
    async fn unlike_a_later_request(
        route: Route,
        named: Named,
        step: Step,
        recorded: bool,
    ) -> Vec<Taken> {
        let mut unlike = Vec::new();
        for taken in Taken::ALL {
            let answered = |timing| answer(route, taken, named, recorded, timing);
            let during = answered(Timing::DuringTheRequest(step)).await;
            let earlier = step == Step::TheOpen
                && !taken.removes_its_directory()
                && during == answered(Timing::Never).await;
            if during != answered(Timing::BeforeTheRequest).await && !earlier {
                unlike.push(taken);
            }
        }
        unlike
    }

    lets_expect! {
        expect(support::runtime::run(move || unlike_a_later_request(route, named, Step::TheLocate, false))) as a_file_whose_entry_or_its_directory_is_taken_after_its_lookup {
            let route = Route::TheFileFallback;
            let named = Named::TheFile;
            to is_answered_as_a_request_after_the_change { equal(Vec::<Taken>::new()) }
            when it_is_the_br_sibling_that_the_request_accepts {
                let named = Named::ItsBrSibling;
                to is_answered_as_a_request_after_the_change { equal(Vec::<Taken>::new()) }
            }
            when the_package_directory_serves_it {
                let route = Route::ThePackageDirectory;
                to is_answered_as_a_request_after_the_change { equal(Vec::<Taken>::new()) }
            }
        }
        // A file without a metadata record is left out after its open: there
        // a read that ends with the file opened before the change answers as
        // a request before the change, so no answer tells a pairing that
        // takes a removed directory for one without the record.
        expect(support::runtime::run(move || unlike_a_later_request(route, named, Step::TheOpen, true))) as a_file_with_a_metadata_record_whose_entry_or_its_directory_is_taken_after_its_open {
            let route = Route::TheFileFallback;
            let named = Named::TheFile;
            to is_answered_as_a_request_after_the_change_or_with_its_directory_kept_as_one_without_it { equal(Vec::<Taken>::new()) }
            when it_is_the_br_sibling_that_the_request_accepts {
                let named = Named::ItsBrSibling;
                to is_answered_as_a_request_after_the_change_or_with_its_directory_kept_as_one_without_it { equal(Vec::<Taken>::new()) }
            }
            when it_is_the_file_whose_br_sibling_the_request_accepts_from_another_directory {
                let named = Named::TheFileOfABrSiblingLinkedIntoAKeptDirectory;
                to is_answered_as_a_request_after_the_change_or_with_its_directory_kept_as_one_without_it { equal(Vec::<Taken>::new()) }
            }
            when the_package_directory_serves_it {
                let route = Route::ThePackageDirectory;
                to is_answered_as_a_request_after_the_change_or_with_its_directory_kept_as_one_without_it { equal(Vec::<Taken>::new()) }
            }
        }
    }
}
